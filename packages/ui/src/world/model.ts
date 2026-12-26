// Pure state of the small world and the rules that merge snapshots, events and responses into it.
// No React, no zustand, no network: store.ts wires these to the kernel, tests call them directly.
//
// Ordering and idempotency rules (see also the report of block B11):
// - World profile and member profiles carry `revision`, which goes up by one on every change
//   (profile edits, and equipping or emptying a slot when the equipment really changes). A copy
//   replaces the stored one only when its revision is higher; equal or lower is a duplicate or late.
// - Ledger entries are append-only and keyed by `id`: merging is a union by id, newest first.
//   Owned items are keyed by `id` the same way (they are never sold or given away).
// - Balances are absolute and belong to a ledger position: a snapshot's `ledgerHead`, or an
//   event's or a purchase's highest entry id. `ledgerHead` here remembers the position of the
//   balances on screen; balances from a position <= ledgerHead are older (or the same) and dropped.
// - Events that arrive while a snapshot request is in flight are queued and replayed, in arrival
//   order and through the same rules, after the snapshot lands; whatever the snapshot already
//   holds (revision not higher, entry id <= its ledgerHead) changes nothing.
// - A duplicate purchase answer carries the balances of the first purchase: never applied.
// - The office's layout (furniture placements, the decor in use) carries `revision` too: the higher one
//   wins. Changes still on their way to the kernel are kept apart (`layoutSave`, layoutQueue.ts) and only
//   laid on top for the picture (selectLayout).
// - Milestones are reached once and never taken back: a union by milestone and member, oldest first. Their
//   event (WORLD_MILESTONE) says only what was reached. The coins and items come with LEDGER_APPENDED, which is
//   sent first, so nothing here adds `bonus` to a balance.
// - Member statistics belong to a ledger position too: the snapshot's counts, plus every later salary entry
//   once (by entry id, whatever order events arrive in).
// - Text fields are stored trimmed and their limits apply to the trimmed text (cleanText below
//   is the same rule as the kernel's, data draft 6.3).
import type {
  AgentInfo,
  EquipmentSlot,
  LedgerEntry,
  LedgerPage,
  LedgerQuery,
  MemberStats,
  OwnedItem,
  WorldBalances,
  WorldCatalog,
  WorldCatalogItem,
  WorldLayout,
  WorldMemberProfile,
  WorldMilestone,
  WorldMilestoneRef,
  WorldProfile,
  WorldServerEvent,
  WorldSnapshot,
} from '@agent-office/shared';
import type { WorldApiError } from './api.ts';
import { NO_LAYOUT_CHANGES, replayLayout, type LayoutSaveState } from './layoutQueue.ts';

// ---- text rules (data draft 6.3; shared with the fake kernel) ---------------------------------

// Control, direction-control and zero-width characters. U+200D (zero-width joiner) is left out here and
// checked on its own (misplacedJoiner): it is allowed between two emoji, so 👨‍💻 can be typed.
const FORBIDDEN_TEXT = /[\p{Cc}\u202A-\u202E\u2066-\u2069\u200B\u200C\u200E\u200F\uFEFF]/u;
const ZWJ = 0x200d;
const VS16 = 0xfe0f;

/** Arrows, symbols and dingbats (U+2190–U+2BFF) and the emoji blocks (U+1F000–U+1FAFF). */
function isEmojiLike(cp: number | undefined): boolean {
  return cp !== undefined && ((cp >= 0x2190 && cp <= 0x2bff) || (cp >= 0x1f000 && cp <= 0x1faff));
}

/**
 * Whether the text has a U+200D anywhere but between two emoji (ruling on the zero-width joiner): the
 * character before must be emoji-like or U+FE0F, the one after emoji-like. At the start, at the end or
 * inside words it is refused.
 */
function misplacedJoiner(text: string): boolean {
  const cps = Array.from(text, (c) => c.codePointAt(0) as number);
  return cps.some((cp, i) => cp === ZWJ && !((isEmojiLike(cps[i - 1]) || cps[i - 1] === VS16) && isEmojiLike(cps[i + 1])));
}

export function hasForbidden(text: string): boolean {
  return FORBIDDEN_TEXT.test(text) || misplacedJoiner(text);
}

/** Length limits of the text fields, counted in Unicode characters after trimming. */
export const TEXT_LIMITS = {
  worldDisplayName: { min: 1, max: 24 },
  memberDisplayName: { min: 1, max: 16 },
  toneText: { min: 0, max: 60 },
  catchphrase: { min: 0, max: 20 },
  habit: { min: 0, max: 20 },
} as const;

export type TextField = keyof typeof TEXT_LIMITS;

/**
 * The kernel's rule for a text field: trim first (JavaScript's trim() set, which includes U+FEFF and
 * U+3000 and not U+0085), then 1..N (or 0..N) Unicode code points with no control, direction-control or
 * zero-width characters (so no line breaks); U+200D only between two emoji. Returns the trimmed text to send
 * and store, or null when the kernel would refuse it.
 */
export function cleanText(value: unknown, field: TextField): string | null {
  if (typeof value !== 'string') return null;
  const text = value.trim();
  const length = [...text].length;
  const { min, max } = TEXT_LIMITS[field];
  if (length < min || length > max || hasForbidden(text)) return null;
  return text;
}

/** Chinese reason for a refused text, for live validation in a form; null when it is fine. */
export function textProblem(value: string, field: TextField): string | null {
  if (cleanText(value, field) !== null) return null;
  const text = value.trim();
  const { min, max } = TEXT_LIMITS[field];
  if (hasForbidden(text)) return '不能包含换行或不可见的控制字符';
  if ([...text].length < min) return '不能为空';
  return `最多 ${max} 个字`;
}

/**
 * idle: never asked. loading: first snapshot on its way. ready: data on screen (a refresh may be
 * in flight, see `syncing`). unavailable: the kernel has no world routes; the world UI stays
 * hidden and silent. error: the first load failed (see `error`).
 */
export type WorldStatus = 'idle' | 'loading' | 'ready' | 'unavailable' | 'error';

export type LoadState = 'idle' | 'loading' | 'ready' | 'error';

/** One filtered view of the ledger, paged with `before`. */
export interface LedgerFeed {
  query: LedgerFeedQuery;
  /** Newest first. */
  entries: LedgerEntry[];
  /** null: nothing older to load (or not loaded yet, see status). */
  nextBefore: number | null;
  status: LoadState;
  error: WorldApiError | null;
  /** Which request `error` came from: the first page (a refresh) or an older page. Absent without an error. */
  errorAt?: 'first' | 'older';
}

/** The filter part of a ledger query (paging fields excluded). */
export type LedgerFeedQuery = { agentId: string } | { account: 'treasury' } | Record<string, never>;

export interface WorldData {
  status: WorldStatus;
  /** Last snapshot failure; kept next to stale data when a refresh fails. */
  error: WorldApiError | null;
  /** A snapshot request is in flight; events are queued in `pending` meanwhile. */
  syncing: boolean;
  world: WorldProfile | null;
  /** By agentId. A current member without an entry has the default profile. */
  members: Record<string, WorldMemberProfile>;
  balances: WorldBalances;
  /** Owned items, oldest purchase first. */
  inventory: OwnedItem[];
  catalogVersion: string | null;
  catalog: WorldCatalog | null;
  catalogStatus: LoadState;
  catalogError: WorldApiError | null;
  /** Ledger position of `balances` (the snapshot's ledgerHead, then the newest applied entry); null before any snapshot. */
  ledgerHead: number | null;
  /** By ledgerFeedKey(). */
  ledgers: Record<string, LedgerFeed>;
  pending: WorldServerEvent[];
  /**
   * The kernel's layout; null before a snapshot, or from a kernel without the layout routes. Its `level` is the
   * one of that answer only: the office's level is counted from the inventory (office3d/logic/officeWorld.ts).
   * Show selectLayout(), which has the changes on their way on top.
   */
  layout: WorldLayout | null;
  /** Layout changes not stored yet, and those refused (layoutQueue.ts). */
  layoutSave: LayoutSaveState;
  /** Damaged rows an upgrade set aside instead of deleting (WorldSnapshot.quarantined). */
  quarantined: number;
  /** Every milestone reached, oldest first; the company's (agentId null) and the members'. */
  milestones: WorldMilestone[];
  /** Those the user has seen; null: nobody has ever looked (or the kernel is too old to say). */
  milestonesSeen: readonly WorldMilestoneRef[] | null;
  /** By agentId, current; read it through selectMemberStats (a member who did nothing yet is absent). */
  memberStats: Record<string, MemberStats>;
  /** What memberStats is counted from: the snapshot's numbers, its ledger position, and the salaries since. */
  statsBase: { head: number; stats: Record<string, MemberStats>; since: LedgerEntry[] };
}

export function initialWorldData(): WorldData {
  return {
    status: 'idle', error: null, syncing: false,
    world: null, members: {}, balances: { treasury: 0, members: {} }, inventory: [], catalogVersion: null,
    catalog: null, catalogStatus: 'idle', catalogError: null,
    ledgerHead: null, ledgers: {}, pending: [],
    layout: null, layoutSave: NO_LAYOUT_CHANGES, quarantined: 0,
    milestones: [], milestonesSeen: null, memberStats: {}, statsBase: { head: 0, stats: {}, since: [] },
  };
}

// ---- merging ---------------------------------------------------------------

export function applyWorldProfile(data: WorldData, world: WorldProfile): WorldData {
  if (data.world && world.revision <= data.world.revision) return data;
  return { ...data, world };
}

export function applyMember(data: WorldData, member: WorldMemberProfile): WorldData {
  const stored = data.members[member.agentId];
  if (stored && member.revision <= stored.revision) return data;
  return { ...data, members: { ...data.members, [member.agentId]: member } };
}

/** Which milestone of whom: each is reached once. */
export function milestoneKey(m: Pick<WorldMilestone, 'id' | 'agentId'>): string {
  return m.id + '|' + (m.agentId ?? '');
}

/** What was seen once stays seen: `more` added to `seen`; the same list when all of it was there. */
export function mergeSeen(seen: readonly WorldMilestoneRef[] | null, more: readonly WorldMilestoneRef[]): readonly WorldMilestoneRef[] {
  const known = new Set((seen ?? []).map(milestoneKey));
  const fresh: WorldMilestoneRef[] = [];
  for (const m of more) {
    if (known.has(milestoneKey(m))) continue;
    known.add(milestoneKey(m));
    fresh.push({ id: m.id, agentId: m.agentId });
  }
  return seen && !fresh.length ? seen : [...(seen ?? []), ...fresh];
}

export function mergeMilestones(held: WorldMilestone[], more: readonly WorldMilestone[]): WorldMilestone[] {
  const known = new Set(held.map(milestoneKey));
  const fresh = more.filter((m) => !known.has(milestoneKey(m)));
  return fresh.length ? [...held, ...fresh].sort((a, b) => a.achievedAt - b.achievedAt) : held;
}

const NO_STATS: MemberStats = { deliveries: 0, cleanTier3: 0, reworkedDelivered: 0, firstPaidAt: null, joinedAt: null, badges: [] };

/** The base's numbers, the salaries after it, and the badges among the milestones held. */
function countStats(base: WorldData['statsBase'], milestones: readonly WorldMilestone[]): Record<string, MemberStats> {
  const out: Record<string, MemberStats> = { ...base.stats };
  for (const e of base.since) {
    if (!e.agentId) continue;
    const s = out[e.agentId] ?? NO_STATS;
    const reworks = e.salary?.reworkCount ?? 0;
    out[e.agentId] = {
      ...s,
      deliveries: s.deliveries + 1,
      cleanTier3: s.cleanTier3 + (e.salary?.baseTier === 3 && reworks === 0 ? 1 : 0),
      reworkedDelivered: s.reworkedDelivered + (reworks > 0 ? 1 : 0),
      firstPaidAt: s.firstPaidAt ?? e.createdAt,
    };
  }
  for (const m of milestones) {
    if (m.agentId === null) continue;
    const s = out[m.agentId] ?? NO_STATS;
    if (!s.badges.includes(m.id)) out[m.agentId] = { ...s, badges: [...s.badges, m.id] };
  }
  return out;
}

export function applyMilestones(data: WorldData, reached: readonly WorldMilestone[]): WorldData {
  const milestones = mergeMilestones(data.milestones, reached);
  return milestones === data.milestones ? data : { ...data, milestones, memberStats: countStats(data.statsBase, milestones) };
}

/** Salaries after the statistics' position, each once. */
function applySalaries(data: WorldData, entries: readonly LedgerEntry[]): WorldData {
  const { head, since } = data.statsBase;
  const fresh = entries.filter((e) => e.kind === 'salary' && e.id > head && !since.some((x) => x.id === e.id));
  if (!fresh.length) return data;
  const statsBase = { ...data.statsBase, since: [...since, ...fresh].sort((a, b) => a.id - b.id) };
  return { ...data, statsBase, memberStats: countStats(statsBase, data.milestones) };
}

export function applyLayout(data: WorldData, layout: WorldLayout): WorldData {
  if (data.layout && layout.revision <= data.layout.revision) return data;
  return { ...data, layout };
}

export function applyBalances(data: WorldData, balances: WorldBalances, position: number): WorldData {
  if (data.ledgerHead !== null && position <= data.ledgerHead) return data;
  return { ...data, balances, ledgerHead: position };
}

export function mergeInventory(inventory: OwnedItem[], items: readonly OwnedItem[]): OwnedItem[] {
  const known = new Set(inventory.map((o) => o.id));
  const fresh = items.filter((o) => !known.has(o.id));
  if (!fresh.length) return inventory;
  return [...inventory, ...fresh].sort((a, b) => a.ledgerId - b.ledgerId);
}

/** Union by id, newest first. Returns the same array when nothing is new. */
export function mergeEntries(list: LedgerEntry[], entries: readonly LedgerEntry[]): LedgerEntry[] {
  const known = new Set(list.map((e) => e.id));
  const fresh = entries.filter((e) => !known.has(e.id));
  if (!fresh.length) return list;
  return [...list, ...fresh].sort((a, b) => b.id - a.id);
}

export function feedMatches(query: LedgerFeedQuery, entry: LedgerEntry): boolean {
  if ('agentId' in query) return entry.agentId === query.agentId;
  if ('account' in query) return entry.treasuryDelta !== 0;
  return true;
}

/** Live entries go to the top of every feed they belong to (and to nothing older). */
export function mergeIntoFeeds(ledgers: Record<string, LedgerFeed>, entries: readonly LedgerEntry[]): Record<string, LedgerFeed> {
  let changed = false;
  const next: Record<string, LedgerFeed> = {};
  for (const [key, feed] of Object.entries(ledgers)) {
    const merged = mergeEntries(feed.entries, entries.filter((e) => feedMatches(feed.query, e)));
    if (merged !== feed.entries) changed = true;
    next[key] = merged === feed.entries ? feed : { ...feed, entries: merged };
  }
  return changed ? next : ledgers;
}

export interface Appended {
  /** Entries seen here for the first time (for the payroll toast and coin animation). */
  entries: LedgerEntry[];
  acquired: OwnedItem[];
}

export function applyLedgerAppended(
  data: WorldData,
  entries: readonly LedgerEntry[],
  balances: WorldBalances | null,
  acquired: readonly OwnedItem[],
): WorldData {
  let next = data;
  if (balances && entries.length) next = applyBalances(next, balances, Math.max(...entries.map((e) => e.id)));
  const inventory = mergeInventory(next.inventory, acquired);
  const ledgers = mergeIntoFeeds(next.ledgers, entries);
  if (inventory !== next.inventory || ledgers !== next.ledgers) next = { ...next, inventory, ledgers };
  return applySalaries(next, entries);
}

/** Apply one event to ready data. Unknown types (a newer kernel) change nothing. */
export function applyWorldEvent(data: WorldData, event: WorldServerEvent): WorldData {
  switch (event.type) {
    case 'WORLD_PROFILE_UPDATED':
      return applyWorldProfile(data, event.world);
    case 'MEMBER_PROFILE_UPDATED':
      return applyMember(data, event.member);
    case 'LEDGER_APPENDED':
      return applyLedgerAppended(data, event.entries, event.balances, event.acquired ?? []);
    case 'WORLD_LAYOUT_UPDATED':
      return applyLayout(data, event.layout);
    case 'WORLD_MILESTONE':
      return applyMilestones(data, event.milestones);
    default:
      return data;
  }
}

/**
 * An event from the kernel, whatever the state: queued while a snapshot is in flight, applied
 * when data is on screen, dropped otherwise (the next snapshot will contain it).
 */
export function receiveWorldEvent(data: WorldData, event: WorldServerEvent): WorldData {
  if (data.syncing) return { ...data, pending: [...data.pending, event] };
  if (data.status !== 'ready') return data;
  return applyWorldEvent(data, event);
}

/** Replace the world with a snapshot, then replay what arrived meanwhile. Ledger feeds are kept. */
/**
 * Whether a snapshot is of the world already held. economyStartedAt is set once when a world is created; a
 * kernel whose world was reset (or another kernel) has another one, and its revisions and ledger ids start
 * over, so nothing held is compared with it.
 */
export function sameWorld(data: Pick<WorldData, 'world'>, snapshot: Pick<WorldSnapshot, 'world'>): boolean {
  return !!data.world && data.world.economyStartedAt === snapshot.world.economyStartedAt;
}

export function applySnapshot(data: WorldData, snapshot: WorldSnapshot): WorldData {
  // A snapshot can be older than what an answer or an event already brought (it was taken before an equip
  // landed and arrived after it; review round 3, N2). Of the same world, per member the higher revision wins,
  // and balances and items stay when the snapshot's ledger position is behind the one held.
  const same = sameWorld(data, snapshot);
  const members: Record<string, WorldMemberProfile> = {};
  for (const m of snapshot.members) {
    const held = data.members[m.agentId];
    members[m.agentId] = same && held && held.revision > m.revision ? held : m;
  }
  const behind = same && data.ledgerHead !== null && snapshot.ledgerHead < data.ledgerHead;
  const inventory = [...snapshot.inventory];
  if (same) {
    // Items acquired after the snapshot's position (a purchase answer or event already applied here).
    for (const o of data.inventory) if (o.ledgerId > snapshot.ledgerHead && !inventory.some((i) => i.id === o.id)) inventory.push(o);
  }
  const milestones = mergeMilestones([...(snapshot.milestones ?? [])], same ? data.milestones : []);
  const statsBase = same && data.statsBase.head > snapshot.ledgerHead ? data.statsBase : {
    head: snapshot.ledgerHead, stats: snapshot.memberStats ?? {},
    since: same ? data.statsBase.since.filter((e) => e.id > snapshot.ledgerHead) : [],
  };
  let next: WorldData = {
    ...data,
    status: 'ready', error: null, syncing: false,
    world: same && data.world && data.world.revision > snapshot.world.revision ? data.world : snapshot.world,
    members,
    balances: behind ? data.balances : snapshot.balances,
    inventory: inventory.sort((a, b) => a.ledgerId - b.ledgerId),
    catalogVersion: snapshot.catalogVersion,
    ledgerHead: behind ? data.ledgerHead : snapshot.ledgerHead,
    pending: [],
    // A kernel older than the layout routes sends no layout: then nothing can be arranged (selectLayout is null).
    layout: same && data.layout && data.layout.revision > (snapshot.layout?.revision ?? -1) ? data.layout : snapshot.layout ?? null,
    quarantined: snapshot.quarantined ?? 0,
    milestones,
    milestonesSeen: same && data.milestonesSeen ? mergeSeen(data.milestonesSeen, snapshot.milestonesSeen ?? []) : snapshot.milestonesSeen ?? null,
    statsBase,
    memberStats: countStats(statsBase, milestones),
  };
  for (const event of data.pending) next = applyWorldEvent(next, event);
  return next;
}

/** The newest ledger id this client knows of: the balances' position or any entry held in a view. */
export function newestHeldLedgerId(data: WorldData): number {
  let newest = data.ledgerHead ?? 0;
  for (const feed of Object.values(data.ledgers)) if (feed.entries.length) newest = Math.max(newest, feed.entries[0].id);
  return newest;
}

// ---- ledger paging -----------------------------------------------------------

export function ledgerFeedQuery(query: LedgerQuery = {}): LedgerFeedQuery {
  if (query.agentId !== undefined) return { agentId: query.agentId };
  if (query.account === 'treasury') return { account: 'treasury' };
  return {};
}

export function ledgerFeedKey(query: LedgerQuery = {}): string {
  const q = ledgerFeedQuery(query);
  if ('agentId' in q) return 'agent:' + q.agentId;
  if ('account' in q) return 'treasury';
  return 'all';
}

/**
 * Merge a first page (newest entries) into a feed. When the page does not reach the entries
 * already held and there is more behind it, the old entries may have a gap before them: they are
 * dropped and paging restarts from the page.
 */
export function mergeFirstPage(feed: LedgerFeed | undefined, query: LedgerFeedQuery, page: LedgerPage): LedgerFeed {
  const base: LedgerFeed = { query, entries: [], nextBefore: null, status: 'ready', error: null };
  if (!feed || feed.status !== 'ready' || !feed.entries.length) {
    return { ...base, entries: mergeEntries(feed?.entries ?? [], page.entries), nextBefore: page.nextBefore };
  }
  // The page holds every matching entry down to its oldest one; it joins the held list when it
  // reaches the newest held entry (ids of a filtered feed are not contiguous, so compare, not +1).
  const newestHeld = feed.entries[0].id;
  const oldestOnPage = page.entries.length ? page.entries[page.entries.length - 1].id : -Infinity;
  const overlaps = page.nextBefore === null || oldestOnPage <= newestHeld;
  if (!overlaps) return { ...base, entries: [...page.entries], nextBefore: page.nextBefore };
  return { ...base, entries: mergeEntries(feed.entries, page.entries), nextBefore: feed.nextBefore };
}

/** Append an older page. */
export function mergeOlderPage(feed: LedgerFeed, page: LedgerPage): LedgerFeed {
  return { ...feed, status: 'ready', error: null, entries: mergeEntries(feed.entries, page.entries), nextBefore: page.nextBefore };
}

// ---- selectors -----------------------------------------------------------------

/** The stored profile, or null when the member never had one in a snapshot or event. */
export function selectMemberProfile(data: WorldData, agentId: string): WorldMemberProfile | null {
  return data.members[agentId] ?? null;
}

/** The name to show for a member: the world profile's name, else AgentInfo.displayName, else the id. */
export function selectMemberDisplayName(data: Pick<WorldData, 'members'>, agentId: string, agents: readonly Pick<AgentInfo, 'id' | 'displayName'>[]): string {
  const own = data.members[agentId]?.displayName;
  if (own) return own;
  return agents.find((a) => a.id === agentId)?.displayName || agentId;
}

/**
 * A member's name as shown outside the 3D office (left rail, roster, chat, recovery), by the same rule as
 * the 3D name tags (office3d nameWithTool): the display name, plus the tool's own name when they differ,
 * so a renamed member can still be told apart. `tool` is null when there is nothing extra to show.
 */
export interface MemberName {
  name: string;
  tool: string | null;
}

/** The tool's own name of a member: AgentInfo.displayName, else the id. */
export function memberToolName(agentId: string, agents: readonly Pick<AgentInfo, 'id' | 'displayName'>[]): string {
  return agents.find((a) => a.id === agentId)?.displayName || agentId;
}

export function selectMemberName(data: Pick<WorldData, 'members'>, agentId: string, agents: readonly Pick<AgentInfo, 'id' | 'displayName'>[]): MemberName {
  const name = selectMemberDisplayName(data, agentId, agents);
  const tool = memberToolName(agentId, agents);
  return { name, tool: name === tool ? null : tool };
}

/** One line of text, the way the 3D lists read it out: 「小林（Claude Code）」, or just the name. */
export function memberNameText(name: MemberName): string {
  return name.tool ? `${name.name}（${name.tool}）` : name.name;
}

/** A member's wallet; members without any ledger entry have 0. */
export function selectMemberBalance(data: WorldData, agentId: string): number {
  return data.balances.members[agentId] ?? 0;
}

/** What a member has done; zeros for one without a delivery, a profile or a badge. */
export function selectMemberStats(data: Pick<WorldData, 'memberStats'>, agentId: string): MemberStats {
  return data.memberStats[agentId] ?? NO_STATS;
}

export function selectTreasuryBalance(data: WorldData): number {
  return data.balances.treasury;
}

/** The world's display name, or `fallback` while the world is not loaded or unavailable. */
export function selectWorldDisplayName(data: WorldData, fallback: string): string {
  return data.status === 'ready' && data.world ? data.world.displayName : fallback;
}

export type OwnerKey = OwnedItem['owner'];

export function memberOwner(agentId: string): OwnerKey {
  return `member:${agentId}`;
}

/** Items held by one owner ('treasury' or memberOwner(id)), oldest first. */
export function selectOwnedBy(data: Pick<WorldData, 'inventory'>, owner: OwnerKey): OwnedItem[] {
  return data.inventory.filter((o) => o.owner === owner);
}

/** Who owns copies of a catalog item (each owner once). */
export function selectOwnersOf(data: Pick<WorldData, 'inventory'>, itemId: string): OwnerKey[] {
  return [...new Set(data.inventory.filter((o) => o.itemId === itemId).map((o) => o.owner))];
}

/** Whether the item is owned: by `owner` when given, by anyone otherwise. */
export function selectIsOwned(data: Pick<WorldData, 'inventory'>, itemId: string, owner?: OwnerKey): boolean {
  return data.inventory.some((o) => o.itemId === itemId && (owner === undefined || o.owner === owner));
}

export function selectEquipped(data: WorldData, agentId: string, slot: EquipmentSlot) {
  return data.members[agentId]?.equipment[slot] ?? null;
}

/** Whether an owned item is equipped by anyone, and where. */
export function selectEquippedOwned(data: WorldData, ownedId: string): { agentId: string; slot: EquipmentSlot } | null {
  for (const member of Object.values(data.members)) {
    for (const [slot, item] of Object.entries(member.equipment)) {
      if (item?.ownedId === ownedId) return { agentId: member.agentId, slot: slot as EquipmentSlot };
    }
  }
  return null;
}

/** The layout to show: the kernel's with this page's changes on top. The same object while neither changes. */
export function selectLayout(data: Pick<WorldData, 'layout' | 'layoutSave'>): WorldLayout | null {
  const { layout, layoutSave } = data;
  if (!layout || !layoutSave.changes.length) return layout;
  const known = shownLayouts.get(layout);
  if (known && known.changes === layoutSave.changes) return known.shown;
  const shown = replayLayout(layout, layoutSave.changes);
  shownLayouts.set(layout, { changes: layoutSave.changes, shown });
  return shown;
}
const shownLayouts = new WeakMap<WorldLayout, { changes: LayoutSaveState['changes']; shown: WorldLayout }>();

export function selectCatalogItem(data: WorldData, itemId: string): WorldCatalogItem | null {
  return data.catalog?.items.find((i) => i.id === itemId) ?? null;
}

/** For display only ("还差 18"): the kernel decides whether a purchase goes through. */
export function shortfall(price: number, balance: number): number {
  return Math.max(0, price - balance);
}

/**
 * A hint for greying out the buy button before asking the kernel (allowed by ruling 24 and
 * data draft 4.6 item 7). The purchase result is what counts.
 */
export type PurchaseHint = 'ok' | 'free' | 'retired' | 'owned' | 'locked' | 'insufficient' | 'unknown';

export function selectPurchaseHint(data: WorldData, itemId: string, payer: { kind: 'member'; agentId: string } | { kind: 'treasury' }): PurchaseHint {
  const item = selectCatalogItem(data, itemId);
  if (!item) return 'unknown';
  if (item.payer === 'free') return 'free';
  if (item.retired) return 'retired';
  const owner: OwnerKey = payer.kind === 'member' ? memberOwner(payer.agentId) : 'treasury';
  const count = data.inventory.filter((o) => o.owner === owner && o.itemId === itemId).length;
  if ((!item.stackable && count > 0) || (item.maxOwned !== undefined && count >= item.maxOwned)) return 'owned';
  if ((item.requires ?? []).some((id) => !selectIsOwned(data, id, 'treasury'))) return 'locked';
  const balance = payer.kind === 'member' ? selectMemberBalance(data, payer.agentId) : selectTreasuryBalance(data);
  return balance < item.price ? 'insufficient' : 'ok';
}
