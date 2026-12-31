// The small world's zustand store: snapshot, catalog, ledger pages, events and the write actions.
// Its own store, next to useOfficeStore: the office store only forwards world events here
// (world/events.ts). Money is never computed here: balances come from the kernel only.
import { create } from 'zustand';
import type {
  DecorSlot,
  EquipmentSlot,
  EquippedItem,
  FurnitureRotation,
  LedgerEntry,
  LedgerQuery,
  OwnedItem,
  PurchaseRequest,
  PurchaseResponse,
  UpdateMemberProfileRequest,
  WorldCatalogItem,
  WorldMemberProfile,
  WorldMilestone,
  WorldMilestoneRef,
  WorldServerEvent,
} from '@agent-office/shared';
import { getWorldAdapter, newRequestId, worldErrorCode, type WorldAdapter, type WorldApiError } from './api.ts';
import { PURCHASE_INTENTS_KEY, forgetMemoryIntents, purchaseResultUnknown, readIntents, writeIntents } from './purchaseIntents.ts';

export { PURCHASE_INTENTS_KEY };
import { createLayoutQueue, type LayoutChange, type LayoutOutcome } from './layoutQueue.ts';
import {
  applyLayout,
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
  mergeSeen,
  milestoneKey,
  receiveWorldEvent,
  sameWorld,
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
  | {
      ok: true; response: PurchaseResponse; duplicate: boolean;
      /**
       * The answer itself was lost; the ledger (an event, a page, the reread after the loss) shows the entry with
       * this purchase's request id, so it went through. response.balances are the ones held then, not the kernel's.
       */
      confirmedLater?: boolean;
    }
  | {
      ok: false;
      error: WorldApiError;
      requestId: string;
      /**
       * The result is unknown (no answer, a 5xx, 408, 429, an unreadable answer, a 4xx without a world code):
       * the purchase may have gone through. requestId is kept, and calling purchase() again for the same item
       * and payer sends it again, so the kernel never charges twice. False only for a clear refusal.
       */
      retryable: boolean;
      /** Same as retryable, by its meaning: nobody knows yet whether this purchase was charged. */
      unknown: boolean;
    };

/** The result of the latest purchase, kept until the shop has shown it (the shop may have been closed meanwhile). */
export interface LastPurchase {
  seq: number;
  itemId: string;
  payer: PurchasePayer;
  outcome: PurchaseOutcome;
}

/** One purchase the user started and has not finished: in flight, or with an unknown result. */
export interface PurchaseIntent {
  itemId: string;
  payer: PurchasePayer;
  requestId: string;
  inFlight: boolean;
  /** When it was first sent (ms since 1970). */
  at: number;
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
  /** See LastPurchase; null once shown. */
  lastPurchase: LastPurchase | null;
  /** The shop showed the result with this seq. */
  clearLastPurchase(seq: number): void;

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
  /**
   * The user has seen these (an empty list: looked, and there was nothing). Shown at once; what could not be stored
   * goes out again with the next call or the next snapshot. Resolves to whether the kernel has it.
   */
  markMilestonesSeen(seen: readonly WorldMilestoneRef[]): Promise<boolean>;
  /** `signal` gives the request up; that ends like any request without an answer. */
  equip(agentId: string, slot: EquipmentSlot, ownedId: string, signal?: AbortSignal): Promise<EquipOutcome>;
  unequip(agentId: string, slot: EquipmentSlot, signal?: AbortSignal): Promise<EquipOutcome>;
  purchase(itemId: string, payer: PurchasePayer): Promise<PurchaseOutcome>;

  /**
   * The four layout writes (layoutQueue.ts). Shown at once, sent in order, one at a time; the promise tells how the
   * change ended (after its retries). Refused locally, without a request, while the kernel's layout is not known.
   */
  placeFurniture(ownedId: string, at: { col: number; row: number; rotation: FurnitureRotation }, options?: { quiet?: boolean }): Promise<LayoutOutcome>;
  putAwayFurniture(ownedId: string, options?: { quiet?: boolean }): Promise<LayoutOutcome>;
  chooseDecor(slot: DecorSlot, ownedId: string): Promise<LayoutOutcome>;
  clearDecor(slot: DecorSlot): Promise<LayoutOutcome>;
  /** Sends the waiting layout changes now (再试一次). */
  retryLayout(): void;
  /** The user has read what was refused (layoutSave.refused). */
  dismissLayoutRefusals(): void;

  /** Entry point for the world events (world/events.ts calls it). */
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

const milestoneListeners = new Set<(reached: WorldMilestone[]) => void>();
const toldMilestones = new Set<string>();

/**
 * Milestones reached while this page watches, each once (an event delivered twice is told once). Never those the
 * kernel found when it started (`backfilled`), nor those a snapshot brings: they show as badges only. Their coins
 * and items are news of their own (subscribeLedgerAppended). Returns unsubscribe.
 */
export function subscribeMilestones(listener: (reached: WorldMilestone[]) => void): () => void {
  milestoneListeners.add(listener);
  return () => { milestoneListeners.delete(listener); };
}

function tellMilestones(reached: readonly WorldMilestone[]) {
  const fresh = reached.filter((m) => !m.backfilled && !toldMilestones.has(milestoneKey(m)));
  if (!fresh.length) return;
  for (const m of fresh) toldMilestones.add(milestoneKey(m));
  for (const listener of [...milestoneListeners]) listener(fresh);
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
let lastPurchaseSeq = 0;
let lastConnection: 'connecting' | 'connected' | 'disconnected' | null = null;
let everConnected = false;
/** Seen, but not stored by the kernel yet; null: nothing is owed. */
let unsentSeen: readonly WorldMilestoneRef[] | null = null;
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

const UNAVAILABLE: WorldApiError = { kind: 'unavailable', status: 404, message: '小世界功能在当前本地服务上不可用' };

const layoutQueue = createLayoutQueue({
  send: (change, revision) => {
    const api = adapter();
    switch (change.kind) {
      case 'place': return api.placeFurniture(change.ownedId, { col: change.col, row: change.row, rotation: change.rotation, revision });
      case 'putAway': return api.putAwayFurniture(change.ownedId, revision);
      case 'chooseDecor': return api.chooseDecor(change.slot, change.ownedId, revision);
      default: return api.clearDecor(change.slot, revision);
    }
  },
  revision: () => useWorldStore.getState().layout?.revision ?? 0,
  stands: (ownedId) => !!useWorldStore.getState().layout?.placements.some((p) => p.ownedId === ownedId),
  holds: (change) => {
    const { layout } = useWorldStore.getState();
    if (!layout) return false;
    if (change.kind === 'place') return layout.placements.some((p) => p.ownedId === change.ownedId && p.col === change.col && p.row === change.row && p.rotation === change.rotation);
    if (change.kind === 'putAway') return !layout.placements.some((p) => p.ownedId === change.ownedId);
    return change.kind === 'chooseDecor' ? layout.decor[change.slot]?.ownedId === change.ownedId : !layout.decor[change.slot];
  },
  publish: (layoutSave, layout) => useWorldStore.setState((s) => ({ ...(layout ? applyLayout(s, layout) : s), layoutSave })),
  reload: async () => {
    const { load } = useWorldStore.getState();
    // One already on its way may have left before the change arrived.
    if (snapshotInFlight) await snapshotInFlight;
    await load();
    const { status, error } = useWorldStore.getState();
    return status === 'ready' && !error;
  },
});

/** Hands a layout change to the queue, or refuses it here when there is no layout to change. */
function changeLayout(change: (s: WorldStoreState) => LayoutChange | null, options?: { quiet?: boolean }): Promise<LayoutOutcome> {
  const s = useWorldStore.getState();
  const refuse = (error: WorldApiError): Promise<LayoutOutcome> => Promise.resolve({ ok: false, reason: 'refused', error, conflict: false });
  if (s.status !== 'ready' || !s.layout) return refuse(UNAVAILABLE);
  const made = change(s);
  if (!made) return refuse({ kind: 'world', status: 404, code: 'OWNED_ITEM_NOT_FOUND', message: '物品不存在' });
  return layoutQueue.commit(made, options);
}

export const useWorldStore = create<WorldStoreState>((set, get) => ({
  ...initialWorldData(),
  purchases: intentsFromStorage(),
  lastPurchase: null,

  clearLastPurchase(seq) {
    if (get().lastPurchase?.seq === seq) set({ lastPurchase: null });
  },

  load() {
    if (snapshotInFlight) return snapshotInFlight;
    const api = adapter();
    // A refresh keeps 'ready' (data stays on screen) and 'unavailable' (nothing flashes) meanwhile.
    set((s) => ({ syncing: true, status: s.status === 'ready' || s.status === 'unavailable' ? s.status : 'loading' }));
    const run = (async () => {
      const result = await api.getWorld();
      if (result.ok) {
        // Another world (a reset, another kernel): what waits to be arranged belongs to the old one.
        if (get().world && !sameWorld(get(), result.value)) {
          layoutQueue.reset();
          toldMilestones.clear();
          unsentSeen = null;
        }
        set((s) => applySnapshot(s, result.value));
        reapplyPendingSlots();
        if (unsentSeen) void get().markMilestonesSeen([]);
        const catalog = get().catalog;
        if (catalog && catalog.version !== result.value.catalogVersion) void get().loadCatalog(true);
        return;
      }
      const error = result.error;
      if (error.kind === 'unavailable') {
        // An old kernel: hide the world, say nothing. Not an error for the rest of the app.
        layoutQueue.reset();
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
      if (s.status === 'ready' && s.layoutSave.failed) layoutQueue.retry();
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
    if (result.ok) notePurchases(result.value.entries, []);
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
    if (result.ok) notePurchases(result.value.entries, []);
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
    const fields = [['displayName', 'memberDisplayName'], ['toneText', 'toneText'], ['catchphrase', 'catchphrase'], ['habit', 'habit']] as const;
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
      if (clean.aid) optimistic.aid = clean.aid;
      else if (clean.aid === null) delete optimistic.aid;
      if (clean.pinnedBadge !== undefined) optimistic.pinnedBadge = clean.pinnedBadge;
      if (clean.habit !== undefined) optimistic.habit = clean.habit;
      set((st) => ({ members: { ...st.members, [agentId]: optimistic as WorldMemberProfile } }));
    }
    // The badge is one choice with nothing typed in it to lose: the last click wins, whatever else changed meanwhile.
    const badgeOnly = Object.keys(clean).join() === 'pinnedBadge';
    const body: UpdateMemberProfileRequest = { ...clean, ...(before && !badgeOnly ? { revision: before.revision } : {}) };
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

  async markMilestonesSeen(seen) {
    const s = get();
    if (s.status !== 'ready') return false;
    const all = mergeSeen(s.milestonesSeen, seen);
    if (all === s.milestonesSeen && !unsentSeen) return true;
    set({ milestonesSeen: all });
    const sent = mergeSeen(unsentSeen, seen);
    unsentSeen = sent;
    const result = await adapter().markMilestonesSeen({ milestones: [...sent] });
    // Something added while this was on its way is still owed.
    if (result.ok && unsentSeen === sent) unsentSeen = null;
    return result.ok;
  },

  async equip(agentId, slot, ownedId, signal) {
    if (get().status === 'unavailable') return { ok: false, error: UNAVAILABLE };
    const current = get().members[agentId] ?? null;
    const owned = get().inventory.find((o) => o.id === ownedId);
    const item = owned ? get().catalog?.items.find((i) => i.id === owned.itemId) : undefined;
    let change: SlotChange | null = null;
    // Optimistic only when everything to draw it is known; the kernel still checks ownership and slot.
    if (current && owned && item && owned.owner === `member:${agentId}` && item.slot === slot) {
      change = { slot, before: current.equipment[slot], wrote: { ownedId, itemId: owned.itemId, assetKey: item.assetKey } };
      writeSlot(agentId, slot, change.wrote);
      trackSlot(agentId, change);
    }
    return settleEquip(agentId, change, await adapter().equip(agentId, slot, ownedId, signal));
  },

  async unequip(agentId, slot, signal) {
    if (get().status === 'unavailable') return { ok: false, error: UNAVAILABLE };
    const current = get().members[agentId] ?? null;
    let change: SlotChange | null = null;
    if (current && current.equipment[slot]) {
      change = { slot, before: current.equipment[slot], wrote: undefined };
      writeSlot(agentId, slot, undefined);
      trackSlot(agentId, change);
    }
    return settleEquip(agentId, change, await adapter().unequip(agentId, slot, signal));
  },

  purchase(itemId, payer) {
    const key = purchaseIntentKey(itemId, payer);
    const running = purchaseInFlight.get(key);
    // A second click while the first is on its way gets the same answer, not a second request.
    if (running) return running;
    if (get().status === 'unavailable') {
      return Promise.resolve({ ok: false, error: UNAVAILABLE, requestId: '', retryable: false, unknown: false });
    }
    // An intent with an unknown result (this page, or the page before a reload) keeps its request id.
    const kept = get().purchases[key];
    const requestId = kept?.requestId ?? newRequestId();
    const at = kept?.at ?? Date.now();
    set((s) => ({ purchases: { ...s.purchases, [key]: { itemId, payer, requestId, inFlight: true, at } } }));
    saveIntents(get().purchases);
    const finish = (outcome: PurchaseOutcome) => {
      lastPurchaseSeq += 1;
      set({ lastPurchase: { seq: lastPurchaseSeq, itemId, payer, outcome } });
      return outcome;
    };
    const run = (async (): Promise<PurchaseOutcome> => {
      const result = await adapter().purchase({ itemId, payer, requestId });
      if (!result.ok) {
        const unknown = purchaseResultUnknown(result.error);
        set((s) => {
          const purchases = { ...s.purchases };
          // Only a clear refusal ends the intent; otherwise the next try reuses the id (charged at most once).
          if (unknown) purchases[key] = { itemId, payer, requestId, inFlight: false, at };
          else delete purchases[key];
          return { purchases };
        });
        saveIntents(get().purchases);
        // The ledger may already show it (the event came before the answer was lost): then it was bought.
        const seen = unknown ? seenPurchases.get(requestId) : undefined;
        if (seen) return finish(settleIntent(key, seen.entry, seen.owned, false) ?? { ok: false, error: result.error, requestId, retryable: true, unknown: true });
        // Whether it went through shows in the world and in the ledger: read both again now (review round 3, N3).
        if (unknown) {
          void get().load();
          void adapter().getLedger(payer.kind === 'member' ? { agentId: payer.agentId, limit: 50 } : { account: 'treasury', limit: 50 })
            .then((page) => { if (page.ok) notePurchases(page.value.entries, []); });
        }
        return finish({ ok: false, error: result.error, requestId, retryable: unknown, unknown });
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
      saveIntents(get().purchases);
      announce([response.entry], [response.owned], 'purchase');
      notePurchases([response.entry], [response.owned]);
      return finish({ ok: true, response, duplicate: response.duplicate });
    })();
    const tracked = run.finally(() => { purchaseInFlight.delete(key); });
    purchaseInFlight.set(key, tracked);
    return tracked;
  },

  placeFurniture(ownedId, { col, row, rotation }, options) {
    return changeLayout((s) => {
      const owned = s.inventory.find((o) => o.id === ownedId);
      return owned ? { kind: 'place', ownedId, itemId: owned.itemId, col, row, rotation } : null;
    }, options);
  },

  putAwayFurniture(ownedId, options) {
    return changeLayout((s) => {
      const owned = s.inventory.find((o) => o.id === ownedId);
      return owned ? { kind: 'putAway', ownedId, itemId: owned.itemId } : null;
    }, options);
  },

  chooseDecor(slot, ownedId) {
    return changeLayout((s) => {
      const owned = s.inventory.find((o) => o.id === ownedId);
      const item = s.catalog?.items.find((i) => i.id === owned?.itemId);
      return owned && item ? { kind: 'chooseDecor', slot, ownedId, itemId: item.id, assetKey: item.assetKey } : null;
    });
  },

  clearDecor(slot) {
    return changeLayout(() => ({ kind: 'clearDecor', slot }));
  },

  retryLayout() {
    layoutQueue.retry();
  },

  dismissLayoutRefusals() {
    layoutQueue.dismissRefused();
  },

  receiveEvent(event) {
    const s = get();
    if (event.type === 'LEDGER_APPENDED' && (s.status === 'ready' || s.syncing)) {
      announce(event.entries, event.acquired ?? [], 'event');
    }
    set((st) => receiveWorldEvent(st, event));
    if (event.type === 'WORLD_MILESTONE' && (s.status === 'ready' || s.syncing)) tellMilestones(event.milestones);
    if (event.type === 'MEMBER_PROFILE_UPDATED') reapplyPendingSlots(event.member.agentId);
    if (event.type === 'LEDGER_APPENDED') notePurchases(event.entries, event.acquired ?? []);
  },

  reset() {
    snapshotInFlight = null;
    catalogInFlight = null;
    purchaseInFlight.clear();
    seenPurchases.clear();
    pendingSlots.clear();
    layoutQueue.reset();
    lastConnection = null;
    everConnected = false;
    announced.clear();
    toldMilestones.clear();
    unsentSeen = null;
    adapterUnsubscribe?.();
    adapterUnsubscribe = null;
    subscribedAdapter = null;
    // Like a new page: what this tab kept in sessionStorage comes back, the in-memory copy does not.
    forgetMemoryIntents();
    set({ ...initialWorldData(), purchases: intentsFromStorage(), lastPurchase: null });
  },
}));

/** A feed whose error was just cleared by a successful page no longer says where it came from. */
function withoutErrorAt(feed: LedgerFeed): LedgerFeed {
  if (feed.errorAt === undefined) return feed;
  const { errorAt: _errorAt, ...rest } = feed;
  return rest;
}

// ---- Purchases the ledger shows (review round 3, N3) ------------------------------------------

/** Purchase entries seen in events, answers and ledger pages, by request id (the newest few hundred). */
const seenPurchases = new Map<string, { entry: LedgerEntry; owned: OwnedItem | null }>();
const SEEN_LIMIT = 500;

/**
 * Remembers the purchase entries of a ledger event, answer or page, and settles every intent (a purchase
 * whose answer was lost) whose request id is among them: it went through.
 */
function notePurchases(entries: readonly LedgerEntry[], acquired: readonly OwnedItem[]): void {
  for (const e of entries) {
    if (e.kind !== 'purchase' || !e.purchase) continue;
    seenPurchases.set(e.purchase.requestId, { entry: e, owned: acquired.find((o) => o.ledgerId === e.id) ?? null });
    while (seenPurchases.size > SEEN_LIMIT) seenPurchases.delete(seenPurchases.keys().next().value as string);
  }
  const intents = useWorldStore.getState().purchases;
  for (const [key, intent] of Object.entries(intents)) {
    if (intent.inFlight) continue;
    const seen = seenPurchases.get(intent.requestId);
    if (seen) settleIntent(key, seen.entry, seen.owned, true);
  }
}

/**
 * The intent `key` was bought (its entry is in the ledger): it ends, the item is merged in, the news is
 * announced once (the payroll layer's first-expansion banner listens there), and when `tell` the shop is
 * told through lastPurchase. Returns the outcome; null when there was no such intent.
 */
function settleIntent(key: string, entry: LedgerEntry, owned: OwnedItem | null, tell: boolean): PurchaseOutcome | null {
  const { getState, setState } = useWorldStore;
  const intent = getState().purchases[key];
  if (!intent || !entry.purchase) return null;
  const item: OwnedItem = owned ?? {
    id: entry.purchase.ownedId,
    itemId: entry.purchase.itemId,
    owner: intent.payer.kind === 'member' ? `member:${intent.payer.agentId}` : 'treasury',
    acquiredAt: entry.createdAt,
    ledgerId: entry.id,
  };
  setState((s) => {
    const purchases = { ...s.purchases };
    delete purchases[key];
    // Balances are not taken from here: the event or the snapshot brings the kernel's.
    return { ...applyLedgerAppended(s, [entry], null, [item]), purchases };
  });
  saveIntents(getState().purchases);
  announce([entry], [item], 'purchase');
  const outcome: PurchaseOutcome = {
    ok: true, duplicate: true, confirmedLater: true,
    response: { entry, owned: item, balances: getState().balances, duplicate: true },
  };
  if (tell) {
    lastPurchaseSeq += 1;
    setState({ lastPurchase: { seq: lastPurchaseSeq, itemId: intent.itemId, payer: intent.payer, outcome } });
  }
  return outcome;
}

function intentsFromStorage(): Record<string, PurchaseIntent> {
  const out: Record<string, PurchaseIntent> = {};
  for (const i of readIntents()) out[purchaseIntentKey(i.itemId, i.payer)] = { ...i, inFlight: false };
  return out;
}

function saveIntents(purchases: Record<string, PurchaseIntent>): void {
  writeIntents(Object.values(purchases).map(({ itemId, payer, requestId, at }) => ({
    itemId, payer: payer.kind === 'member' ? { kind: 'member', agentId: payer.agentId } : { kind: 'treasury' }, requestId, at,
  })));
}

/** One slot changed ahead of the kernel's answer: what was there, and what this call wrote (undefined: emptied). */
interface SlotChange {
  slot: EquipmentSlot;
  before: EquippedItem | undefined;
  wrote: EquippedItem | undefined;
}

/**
 * Slot writes still waiting for the kernel, by member then slot. A profile the kernel sends for one of them
 * (which replaces the whole profile) is drawn with the others still on top, until each gets its own answer.
 */
const pendingSlots = new Map<string, Map<EquipmentSlot, SlotChange>>();

function trackSlot(agentId: string, change: SlotChange): void {
  const slots = pendingSlots.get(agentId) ?? new Map<EquipmentSlot, SlotChange>();
  slots.set(change.slot, change);
  pendingSlots.set(agentId, slots);
}

function untrackSlot(agentId: string, change: SlotChange): void {
  const slots = pendingSlots.get(agentId);
  if (slots?.get(change.slot) === change) slots.delete(change.slot);
  if (slots && !slots.size) pendingSlots.delete(agentId);
}

/**
 * A profile from the kernel (an answer, an event, a snapshot) replaces the whole stored one: slot writes
 * still on their way go back on top, so a change in flight does not blink off and on.
 */
function reapplyPendingSlots(only?: string): void {
  for (const [agentId, slots] of pendingSlots) {
    if (only !== undefined && agentId !== only) continue;
    for (const change of slots.values()) {
      if (useWorldStore.getState().members[agentId]?.equipment[change.slot] !== change.wrote) writeSlot(agentId, change.slot, change.wrote);
    }
  }
}

/** Sets (or empties) one slot of one member, leaving the rest of the profile as it is now. */
function writeSlot(agentId: string, slot: EquipmentSlot, value: EquippedItem | undefined): void {
  useWorldStore.setState((st) => {
    const member = st.members[agentId];
    if (!member) return {};
    const equipment = { ...member.equipment };
    if (value) equipment[slot] = value;
    else delete equipment[slot];
    return { members: { ...st.members, [agentId]: { ...member, equipment } } };
  });
}

/**
 * The kernel's answer to one equip or unequip. Success: the kernel's profile (merged by revision). Refusal:
 * only this call's own slot goes back, and only while it still shows what this call wrote (another change
 * in flight, or an event, may have moved on); then the snapshot is read again, so the look is the kernel's
 * whatever the order of answers.
 */
function settleEquip(agentId: string, change: SlotChange | null, result: Awaited<ReturnType<WorldAdapter['equip']>>): EquipOutcome {
  const { getState, setState } = useWorldStore;
  if (change) untrackSlot(agentId, change);
  if (!result.ok) {
    if (change && getState().members[agentId]?.equipment[change.slot] === change.wrote) writeSlot(agentId, change.slot, change.before);
    void getState().load();
    return { ok: false, error: result.error };
  }
  setState((st) => applyMember(st, result.value.member));
  reapplyPendingSlots(agentId);
  // An answer that changed nothing (same revision) is not merged; the slot still takes the kernel's value.
  if (change && getState().members[agentId]?.equipment[change.slot] === change.wrote) writeSlot(agentId, change.slot, result.value.member.equipment[change.slot]);
  return { ok: true, member: result.value.member };
}
