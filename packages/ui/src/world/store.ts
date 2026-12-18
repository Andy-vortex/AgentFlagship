// The small world's zustand store: snapshot, catalog, ledger pages, events and the write actions.
// Its own store, next to useOfficeStore: the office store only forwards world events here
// (world/events.ts). Money is never computed here: balances come from the kernel only.
import { create } from 'zustand';
import type {
  ApparelSlot,
  LedgerEntry,
  LedgerQuery,
  OwnedItem,
  PurchaseRequest,
  PurchaseResponse,
  UpdateMemberProfileRequest,
  WorldCatalogItem,
  WorldMemberProfile,
  WorldServerEvent,
} from '@agent-office/shared';
import { getWorldAdapter, newRequestId, worldErrorCode, type WorldAdapter, type WorldApiError } from './api.ts';
import {
  applyLedgerAppended,
  applyMember,
  applySnapshot,
  applyWorldProfile,
  initialWorldData,
  ledgerFeedKey,
  ledgerFeedQuery,
  newestHeldLedgerId,
  mergeFirstPage,
  mergeOlderPage,
  receiveWorldEvent,
  cleanText,
  textProblem,
  type LedgerFeed,
  type WorldData,
} from './model.ts';

export type PurchasePayer = PurchaseRequest['payer'];

/** Result of a profile write. On failure the optimistic change has been rolled back. */
export type ProfileWriteOutcome<D> =
  | { ok: true }
  | { ok: false; error: WorldApiError; conflict: boolean; draft: D };

export type EquipOutcome = { ok: true; member: WorldMemberProfile } | { ok: false; error: WorldApiError };

export type PurchaseOutcome =
  | { ok: true; response: PurchaseResponse; duplicate: boolean }
  | {
      ok: false;
      error: WorldApiError;
      requestId: string;
      /** Network failure: calling purchase() again for the same item and payer reuses requestId. */
      retryable: boolean;
    };

/** One purchase the user started and has not finished: in flight, or failed at the network. */
export interface PurchaseIntent {
  itemId: string;
  payer: PurchasePayer;
  requestId: string;
  inFlight: boolean;
}

export type LedgerAnnouncement = {
  /** Entries seen for the first time. Salary entries drive the payroll toast and coins. */
  entries: LedgerEntry[];
  acquired: OwnedItem[];
  source: 'event' | 'purchase';
};

export interface WorldStoreState extends WorldData {
  /** Keyed by purchaseIntentKey(itemId, payer). */
  purchases: Record<string, PurchaseIntent>;

  /** Fetch GET /api/world (deduplicated while one is in flight). Resolves when it settles. */
  load(): Promise<void>;
  /** Tell the store about the office WebSocket; after a reconnect it fetches the snapshot again. */
  connectionChanged(status: 'connecting' | 'connected' | 'disconnected'): void;
  loadCatalog(force?: boolean): Promise<void>;
  /** First page of a ledger view (agentId or account=treasury or neither); merges into what is held. */
  loadLedger(query?: LedgerQuery): Promise<void>;
  /** The next older page of a view already loaded; no-op when there is none. */
  loadMoreLedger(query?: LedgerQuery): Promise<void>;

  renameWorld(displayName: string): Promise<ProfileWriteOutcome<string>>;
  updateMemberProfile(agentId: string, patch: Omit<UpdateMemberProfileRequest, 'revision'>): Promise<ProfileWriteOutcome<Omit<UpdateMemberProfileRequest, 'revision'>>>;
  equip(agentId: string, slot: ApparelSlot, ownedId: string): Promise<EquipOutcome>;
  unequip(agentId: string, slot: ApparelSlot): Promise<EquipOutcome>;
  purchase(itemId: string, payer: PurchasePayer): Promise<PurchaseOutcome>;

  /** Entry point for the three world events (world/events.ts calls it). */
  receiveEvent(event: WorldServerEvent): void;
  /** Back to the initial state (tests; switching kernels). */
  reset(): void;
}

export function purchaseIntentKey(itemId: string, payer: PurchasePayer): string {
  return (payer.kind === 'member' ? 'member:' + payer.agentId : 'treasury') + '|' + itemId;
}

// ---- announcements ----------------------------------------------------------------

const announceListeners = new Set<(a: LedgerAnnouncement) => void>();
const announced = new Set<number>();
const ANNOUNCED_LIMIT = 2000;

/** Live ledger news, each entry once (duplicates and replays are filtered). Returns unsubscribe. */
export function subscribeLedgerAppended(listener: (a: LedgerAnnouncement) => void): () => void {
  announceListeners.add(listener);
  return () => { announceListeners.delete(listener); };
}

function announce(entries: readonly LedgerEntry[], acquired: readonly OwnedItem[], source: LedgerAnnouncement['source']) {
  const fresh = entries.filter((e) => !announced.has(e.id));
  if (!fresh.length) return;
  for (const e of fresh) announced.add(e.id);
  while (announced.size > ANNOUNCED_LIMIT) announced.delete(announced.values().next().value as number);
  const freshOwned = acquired.filter((o) => fresh.some((e) => e.id === o.ledgerId));
  for (const listener of [...announceListeners]) listener({ entries: fresh, acquired: freshOwned, source });
}

// ---- looks for the 3D office ---------------------------------------------------------------

/**
 * Every member profile and the catalog items, now (when the world is loaded) and whenever either
 * changes. The 3D office's look registry hooks in with one line:
 * `subscribeWorldLooks(setWorldLooks)` (office3d/hooks/useMemberProfile.ts, block B7).
 */
export function subscribeWorldLooks(
  listener: (profiles: WorldMemberProfile[], catalog: WorldCatalogItem[] | undefined) => void,
): () => void {
  const emit = (s: WorldStoreState) => listener(Object.values(s.members), s.catalog?.items);
  if (useWorldStore.getState().status === 'ready') emit(useWorldStore.getState());
  return useWorldStore.subscribe((s, previous) => {
    if (s.members !== previous.members || s.catalog !== previous.catalog) emit(s);
  });
}

// ---- store ------------------------------------------------------------------------------

let snapshotInFlight: Promise<void> | null = null;
let catalogInFlight: Promise<void> | null = null;
const purchaseInFlight = new Map<string, Promise<PurchaseOutcome>>();
let lastConnection: 'connecting' | 'connected' | 'disconnected' | null = null;
let everConnected = false;
let adapterUnsubscribe: (() => void) | null = null;
let subscribedAdapter: WorldAdapter | null = null;

function adapter(): WorldAdapter {
  const a = getWorldAdapter();
  // The fake kernel delivers its own events; the real one's come over the office WebSocket.
  if (a !== subscribedAdapter) {
    adapterUnsubscribe?.();
    adapterUnsubscribe = a.subscribe ? a.subscribe((event) => useWorldStore.getState().receiveEvent(event)) : null;
    subscribedAdapter = a;
  }
  return a;
}

/** A text the kernel would refuse: answered here with the kernel's code, no request sent. */
function refusedLocally(code: 'INVALID_WORLD_PROFILE' | 'INVALID_MEMBER_PROFILE', problem: string | null): WorldApiError {
  return { kind: 'world', status: 400, code, message: problem ?? '内容不符合要求' };
}

const UNAVAILABLE: WorldApiError = { kind: 'unavailable', status: 404, message: '小世界功能在当前内核上不可用' };

export const useWorldStore = create<WorldStoreState>((set, get) => ({
  ...initialWorldData(),
  purchases: {},

  load() {
    if (snapshotInFlight) return snapshotInFlight;
    const api = adapter();
    // A refresh keeps 'ready' (data stays on screen) and 'unavailable' (nothing flashes) meanwhile.
    set((s) => ({ syncing: true, status: s.status === 'ready' || s.status === 'unavailable' ? s.status : 'loading' }));
    const run = (async () => {
      const result = await api.getWorld();
      if (result.ok) {
        set((s) => applySnapshot(s, result.value));
        const catalog = get().catalog;
        if (catalog && catalog.version !== result.value.catalogVersion) void get().loadCatalog(true);
        return;
      }
      const error = result.error;
      if (error.kind === 'unavailable') {
        // An old kernel: hide the world, say nothing. Not an error for the rest of the app.
        set({ ...initialWorldData(), status: 'unavailable', error, catalog: get().catalog, catalogStatus: get().catalogStatus });
        return;
      }
      // Keep stale data on screen when a refresh fails; the first load becomes 'error'.
      set((s) => ({ syncing: false, pending: [], error, status: s.status === 'ready' ? 'ready' : 'error' }));
    })();
    snapshotInFlight = run.finally(() => { snapshotInFlight = null; });
    return snapshotInFlight;
  },

  connectionChanged(status) {
    const previous = lastConnection;
    lastConnection = status;
    if (status !== 'connected') return;
    const reconnect = everConnected && previous !== 'connected';
    everConnected = true;
    if (!reconnect) return;
    // A reconnect: events may have been missed. Fetch the snapshot again; when its ledgerHead is
    // past every entry held here, the ledger views on screen are behind and their first pages are
    // fetched again (balances and lists only; nothing is announced again).
    if (get().status === 'idle') return;
    const heldBefore = newestHeldLedgerId(get());
    void get().load().then(() => {
      const s = get();
      if (s.status !== 'ready' || s.ledgerHead === null || s.ledgerHead <= heldBefore) return;
      for (const feed of Object.values(s.ledgers)) {
        if (feed.status === 'ready') void get().loadLedger(feed.query);
      }
    });
  },

  loadCatalog(force = false) {
    if (catalogInFlight) return catalogInFlight;
    if (!force && get().catalogStatus === 'ready') return Promise.resolve();
    if (get().status === 'unavailable') return Promise.resolve();
    const api = adapter();
    set({ catalogStatus: get().catalog ? 'ready' : 'loading' });
    const run = (async () => {
      const result = await api.getCatalog();
      if (result.ok) set({ catalog: result.value, catalogStatus: 'ready', catalogError: null });
      else set((s) => ({ catalogStatus: s.catalog ? 'ready' : 'error', catalogError: result.error }));
    })();
    catalogInFlight = run.finally(() => { catalogInFlight = null; });
    return catalogInFlight;
  },

  async loadLedger(query = {}) {
    if (get().status === 'unavailable') return;
    const key = ledgerFeedKey(query);
    const feedQuery = ledgerFeedQuery(query);
    const limit = query.limit;
    set((s) => {
      const feed = s.ledgers[key];
      return {
        ledgers: {
          ...s.ledgers,
          [key]: feed ? { ...feed, status: feed.status === 'ready' ? 'ready' : 'loading' }
            : { query: feedQuery, entries: [], nextBefore: null, status: 'loading', error: null },
        },
      };
    });
    const result = await adapter().getLedger({ ...feedQuery, ...(limit !== undefined ? { limit } : {}) });
    set((s) => {
      const feed = s.ledgers[key];
      const next = result.ok
        ? mergeFirstPage(feed, feedQuery, result.value)
        : { ...(feed ?? { query: feedQuery, entries: [], nextBefore: null }), status: feed?.status === 'ready' ? 'ready' as const : 'error' as const, error: result.error, errorAt: 'first' as const };
      return { ledgers: { ...s.ledgers, [key]: next } };
    });
  },

  async loadMoreLedger(query = {}) {
    const key = ledgerFeedKey(query);
    const feed = get().ledgers[key];
    if (!feed || feed.status !== 'ready' || feed.nextBefore === null) return;
    const before = feed.nextBefore;
    set((s) => ({ ledgers: { ...s.ledgers, [key]: { ...feed, status: 'loading' } } }));
    const result = await adapter().getLedger({ ...feed.query, before, ...(query.limit !== undefined ? { limit: query.limit } : {}) });
    set((s) => {
      const current = s.ledgers[key] ?? feed;
      const next = result.ok
        // An older page does not mend a failed refresh of the first page: that error stays until the first page loads.
        ? current.errorAt === 'first' ? { ...mergeOlderPage(current, result.value), error: current.error, errorAt: 'first' as const } : withoutErrorAt(mergeOlderPage(current, result.value))
        : { ...current, status: 'ready' as const, error: result.error, errorAt: 'older' as const };
      return { ledgers: { ...s.ledgers, [key]: next } };
    });
  },

  async renameWorld(displayName) {
    const s = get();
    if (s.status === 'unavailable') return { ok: false, error: UNAVAILABLE, conflict: false, draft: displayName };
    // Same rule as the kernel (trimmed, 1..24): refuse here without a request, as the kernel would.
    const name = cleanText(displayName, 'worldDisplayName');
    if (name === null) {
      return { ok: false, error: refusedLocally('INVALID_WORLD_PROFILE', textProblem(displayName, 'worldDisplayName')), conflict: false, draft: displayName };
    }
    const before = s.world;
    const optimistic = before ? { ...before, displayName: name } : null;
    if (optimistic) set({ world: optimistic });
    const result = await adapter().updateWorldProfile({ displayName: name, ...(before ? { revision: before.revision } : {}) });
    if (result.ok) {
      set((st) => applyWorldProfile(st.world === optimistic ? { ...st, world: before } : st, result.value.world));
      return { ok: true };
    }
    // Roll back only our own optimistic copy; a newer copy from an event stays.
    if (optimistic && get().world === optimistic) set({ world: before });
    const conflict = worldErrorCode(result.error) === 'REVISION_CONFLICT';
    if (conflict) await get().load();
    return { ok: false, error: result.error, conflict, draft: displayName };
  },

  async updateMemberProfile(agentId, patch) {
    const s = get();
    if (s.status === 'unavailable') return { ok: false, error: UNAVAILABLE, conflict: false, draft: patch };
    // Text fields go out trimmed and are checked with the kernel's rule first (no request if refused).
    const clean: Omit<UpdateMemberProfileRequest, 'revision'> = { ...patch };
    const fields = [['displayName', 'memberDisplayName'], ['toneText', 'toneText'], ['catchphrase', 'catchphrase']] as const;
    for (const [key, rule] of fields) {
      const value = patch[key];
      if (value === undefined || value === null) continue;
      const text = cleanText(value, rule);
      if (text === null) {
        return { ok: false, error: refusedLocally('INVALID_MEMBER_PROFILE', textProblem(value, rule)), conflict: false, draft: patch };
      }
      clean[key] = text;
    }
    const before = s.members[agentId] ?? null;
    let optimistic: WorldMemberProfile | null = null;
    if (before) {
      optimistic = { ...before };
      if (clean.displayName !== undefined) optimistic.displayName = clean.displayName;
      if (clean.characterKey !== undefined) optimistic.characterKey = clean.characterKey;
      if (clean.tonePreset !== undefined) optimistic.tonePreset = clean.tonePreset;
      if (clean.toneText !== undefined) optimistic.toneText = clean.toneText;
      if (clean.catchphrase !== undefined) optimistic.catchphrase = clean.catchphrase;
      set((st) => ({ members: { ...st.members, [agentId]: optimistic as WorldMemberProfile } }));
    }
    const body: UpdateMemberProfileRequest = { ...clean, ...(before ? { revision: before.revision } : {}) };
    const result = await adapter().updateMemberProfile(agentId, body);
    const restore = () => {
      if (optimistic && get().members[agentId] === optimistic) {
        set((st) => ({ members: { ...st.members, [agentId]: before as WorldMemberProfile } }));
      }
    };
    if (result.ok) {
      restore();
      set((st) => applyMember(st, result.value.member));
      return { ok: true };
    }
    restore();
    const conflict = worldErrorCode(result.error) === 'REVISION_CONFLICT';
    if (conflict) await get().load();
    return { ok: false, error: result.error, conflict, draft: patch };
  },

  async equip(agentId, slot, ownedId) {
    if (get().status === 'unavailable') return { ok: false, error: UNAVAILABLE };
    const before = get().members[agentId] ?? null;
    const owned = get().inventory.find((o) => o.id === ownedId);
    const item = owned ? get().catalog?.items.find((i) => i.id === owned.itemId) : undefined;
    let optimistic: WorldMemberProfile | null = null;
    // Optimistic only when everything to draw it is known; the kernel still checks ownership and slot.
    if (before && owned && item && owned.owner === `member:${agentId}` && item.slot === slot) {
      optimistic = { ...before, equipment: { ...before.equipment, [slot]: { ownedId, itemId: owned.itemId, assetKey: item.assetKey } } };
      set((st) => ({ members: { ...st.members, [agentId]: optimistic as WorldMemberProfile } }));
    }
    return settleEquip(agentId, before, optimistic, await adapter().equip(agentId, slot, ownedId));
  },

  async unequip(agentId, slot) {
    if (get().status === 'unavailable') return { ok: false, error: UNAVAILABLE };
    const before = get().members[agentId] ?? null;
    let optimistic: WorldMemberProfile | null = null;
    if (before && before.equipment[slot]) {
      const equipment = { ...before.equipment };
      delete equipment[slot];
      optimistic = { ...before, equipment };
      set((st) => ({ members: { ...st.members, [agentId]: optimistic as WorldMemberProfile } }));
    }
    return settleEquip(agentId, before, optimistic, await adapter().unequip(agentId, slot));
  },

  purchase(itemId, payer) {
    const key = purchaseIntentKey(itemId, payer);
    const running = purchaseInFlight.get(key);
    // A second click while the first is on its way gets the same answer, not a second request.
    if (running) return running;
    if (get().status === 'unavailable') {
      return Promise.resolve({ ok: false, error: UNAVAILABLE, requestId: '', retryable: false });
    }
    const requestId = get().purchases[key]?.requestId ?? newRequestId();
    set((s) => ({ purchases: { ...s.purchases, [key]: { itemId, payer, requestId, inFlight: true } } }));
    const run = (async (): Promise<PurchaseOutcome> => {
      const result = await adapter().purchase({ itemId, payer, requestId });
      if (!result.ok) {
        const retryable = result.error.kind === 'network';
        set((s) => {
          const purchases = { ...s.purchases };
          // Keep the requestId only for a retry of the same purchase after a network failure.
          if (retryable) purchases[key] = { itemId, payer, requestId, inFlight: false };
          else delete purchases[key];
          return { purchases };
        });
        return { ok: false, error: result.error, requestId, retryable };
      }
      const response = result.value;
      set((s) => {
        const purchases = { ...s.purchases };
        delete purchases[key];
        // A duplicate answer replays the first purchase: its balances may be old, so they are not
        // applied; the entry and the item merge by id and never count twice.
        const next = applyLedgerAppended(s, [response.entry], response.duplicate ? null : response.balances, [response.owned]);
        return { ...next, purchases };
      });
      announce([response.entry], [response.owned], 'purchase');
      return { ok: true, response, duplicate: response.duplicate };
    })();
    const tracked = run.finally(() => { purchaseInFlight.delete(key); });
    purchaseInFlight.set(key, tracked);
    return tracked;
  },

  receiveEvent(event) {
    const s = get();
    if (event.type === 'LEDGER_APPENDED' && (s.status === 'ready' || s.syncing)) {
      announce(event.entries, event.acquired ?? [], 'event');
    }
    set((st) => receiveWorldEvent(st, event));
  },

  reset() {
    snapshotInFlight = null;
    catalogInFlight = null;
    purchaseInFlight.clear();
    lastConnection = null;
    everConnected = false;
    announced.clear();
    adapterUnsubscribe?.();
    adapterUnsubscribe = null;
    subscribedAdapter = null;
    set({ ...initialWorldData(), purchases: {} });
  },
}));

/** A feed whose error was just cleared by a successful page no longer says where it came from. */
function withoutErrorAt(feed: LedgerFeed): LedgerFeed {
  if (feed.errorAt === undefined) return feed;
  const { errorAt: _errorAt, ...rest } = feed;
  return rest;
}

function settleEquip(
  agentId: string,
  before: WorldMemberProfile | null,
  optimistic: WorldMemberProfile | null,
  result: Awaited<ReturnType<WorldAdapter['equip']>>,
): EquipOutcome {
  const { getState, setState } = useWorldStore;
  if (optimistic && getState().members[agentId] === optimistic) {
    setState((st) => ({ members: { ...st.members, [agentId]: before as WorldMemberProfile } }));
  }
  if (!result.ok) return { ok: false, error: result.error };
  setState((st) => applyMember(st, result.value.member));
  return { ok: true, member: result.value.member };
}
