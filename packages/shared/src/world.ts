// The small world (stages 2 and 3): world and member profiles, the ledger, the catalog and
// owned items. Amounts are whole coins (integers). String lengths count Unicode characters.
// Text fields (world name, member display name, tone text, catchphrase, habit) are stored trimmed of
// leading and trailing whitespace, and their length limits apply to the trimmed value.
// Only the Rust kernel serves these routes and events; see docs/kernel-contract/world-operations.json.

/** World profile. displayName is shown inside the office only; it never renames the window or the product. */
export interface WorldProfile {
  /** 1..24 characters, stored trimmed. */
  displayName: string;
  revision: number;
  updatedAt: number;
  /** Payroll starts here; runs merged before this moment are never paid retroactively. */
  economyStartedAt: number;
}

export type TonePreset = 'default' | 'warm' | 'concise' | 'humorous' | 'formal' | 'calm' | 'energetic';
export const TONE_PRESETS: readonly TonePreset[] = ['default', 'warm', 'concise', 'humorous', 'formal', 'calm', 'energetic'];

/**
 * The five slots a member wears or keeps on the desk: top colour, bottom colour, headwear, glasses,
 * desk ornament. The base character is not a slot (it is WorldMemberProfile.characterKey); the
 * hand-held and personal gear slots are in EquipmentSlot.
 */
export type ApparelSlot = 'top' | 'bottom' | 'head' | 'face' | 'desk';
export const APPAREL_SLOTS: readonly ApparelSlot[] = ['top', 'bottom', 'head', 'face', 'desk'];

/** A member's own desk equipment (category 'gear'). */
export type GearSlot = 'chair' | 'monitor' | 'deskset';
export const GEAR_SLOTS: readonly GearSlot[] = ['chair', 'monitor', 'deskset'];
/** Every slot a catalog item can name and the equipment routes accept: ApparelSlot, the hand-held slot and the gear slots. */
export type EquipmentSlot = ApparelSlot | 'hand' | GearSlot;
export const EQUIPMENT_SLOTS: readonly EquipmentSlot[] = ['top', 'bottom', 'head', 'face', 'desk', 'hand', 'chair', 'monitor', 'deskset'];
/** Whether a slot is one of the five of ApparelSlot. */
export function isApparelSlot(slot: string | null | undefined): slot is ApparelSlot {
  return typeof slot === 'string' && (APPAREL_SLOTS as readonly string[]).includes(slot);
}
/** Whether a slot is one the equipment routes accept. */
export function isEquipmentSlot(slot: string | null | undefined): slot is EquipmentSlot {
  return typeof slot === 'string' && (EQUIPMENT_SLOTS as readonly string[]).includes(slot);
}

export interface EquippedItem {
  ownedId: string;
  itemId: string;
  /** Appearance key; the UI maps it to a model or colour. The kernel treats it as an opaque string. */
  assetKey: string;
}

/**
 * Aids a member can be drawn with (world block SW-C, ruling 17): free looks like the characters, chosen and never
 * bought. Only a look: nothing that plans, hands out or reviews work reads it, and it is in no prompt.
 */
export const MEMBER_AIDS = ['wheelchair-blue', 'wheelchair-coral', 'wheelchair-power', 'cane', 'white-cane', 'crutch', 'hearing-aid'] as const;
export type MemberAid = (typeof MEMBER_AIDS)[number];

export function isMemberAid(aid: unknown): aid is MemberAid {
  return typeof aid === 'string' && (MEMBER_AIDS as readonly string[]).includes(aid);
}

/**
 * A member's world profile. Named WorldMemberProfile because insights.ts already exports a
 * MemberProfile (dispatch statistics) from this package.
 */
export interface WorldMemberProfile {
  agentId: string;
  /** 1..16 characters, stored trimmed; null: use AgentInfo.displayName. */
  displayName: string | null;
  /** Id of a catalog item with category = 'character'; null: the UI picks a default from the member id. */
  characterKey: string | null;
  tonePreset: TonePreset;
  /** 0..60 characters, single line, stored trimmed. */
  toneText: string;
  /** 0..20 characters, single line, stored trimmed. */
  catchphrase: string;
  /** The aid the member is drawn with; absent: none. */
  aid?: MemberAid;
  /**
   * A small habit in the 3D office ("咖啡控"), 0..20 characters, single line, stored trimmed; empty: the UI picks one from
   * the member id. Looks only: it is never part of a prompt and never changes how work is dispatched.
   * Always sent by a kernel that knows it; optional here because it came later than the other fields.
   */
  habit?: string;
  /** A missing slot means the default appearance for that slot. */
  equipment: Partial<Record<EquipmentSlot, EquippedItem>>;
  /**
   * The badge worn next to the name: the id of a member milestone this member has reached; null: none chosen.
   * Always sent by a kernel that knows it; optional here because it came later than the other fields.
   */
  pinnedBadge?: string | null;
  /**
   * 0 while the profile was never edited. Goes up by one on every change: a profile edit, and
   * equipping or emptying a slot when the equipment really changes (equipping the item already in
   * the slot, or emptying an empty slot, keeps it and sends no event). A client keeps the profile
   * with the higher revision when a snapshot and events interleave.
   */
  revision: number;
  /** null while the profile was never edited. */
  updatedAt: number | null;
  /** Whether the member is in the current AgentInfo list; an uninstalled member keeps its profile and wallet with known = false. */
  known: boolean;
}

export interface WorldBalances {
  treasury: number;
  /** agentId to balance; a member without any ledger entry is absent and counts as 0. */
  members: Record<string, number>;
}

export type CatalogCategory = 'character' | 'apparel' | 'gear' | 'furniture' | 'decor' | 'room' | 'facility' | 'pet';
export type CatalogPayer = 'free' | 'member' | 'treasury';
export type DecorSlot = 'floor' | 'wall' | 'light' | 'window';
export const DECOR_SLOTS: readonly DecorSlot[] = ['floor', 'wall', 'light', 'window'];
export type FurnitureZone = 'work' | 'lounge' | 'pantry' | 'decor';

export interface CatalogAvailability {
  /** MM-DD, both days included; from after to runs over the new year; the kernel's local date. */
  from: string;
  to: string;
}

export interface CatalogSet {
  id: string;
  name: string;
  description?: string;
}

export interface WorldCatalogItem {
  /** Never changes once published, e.g. apparel.top.hoodie-blue; only [a-z0-9.-]. */
  id: string;
  category: CatalogCategory;
  name: string;
  description?: string;
  /** Integer, 0..100000; 0 when payer = 'free'. */
  price: number;
  payer: CatalogPayer;
  /** Present when category is 'apparel' or 'gear'. */
  slot?: EquipmentSlot;
  /** Present when category = 'decor' (used from stage 4). */
  decorSlot?: DecorSlot;
  /** Present when category = 'furniture': grid cells it takes (used from stage 4). */
  footprint?: { w: number; d: number };
  stackable: boolean;
  maxOwned?: number;
  /** Item ids the treasury must own first (room expansions unlock in order). */
  requires?: string[];
  /** Appearance key `<slot or category>.<item>.<variant>`; a plain string, not a path or URL. */
  assetKey: string;
  /** Retired: cannot be bought any more; owned copies still show and can be equipped. */
  retired?: boolean;
  tags?: string[];
  /** Seasonal window in which the item can be bought (absent means available year-round). */
  availability?: CatalogAvailability;
  /** Ids of catalog sets this item belongs to. */
  sets?: string[];
  /** Milestone reward: listed, given when its milestone is reached, never sold (409 ITEM_NOT_FOR_SALE); written only when true. */
  reward?: boolean;
  /** Purely decorative furniture or desk ornament; written only when true. */
  decorative?: boolean;
  /** Shop filter zone; always present when category = 'furniture', never otherwise. */
  zone?: FurnitureZone;
}

export interface WorldCatalog {
  /** Version of the catalog content, e.g. 2027.3; changes whenever the content does. */
  version: string;
  /** The currency name ("金币"). */
  currency: { name: string };
  items: WorldCatalogItem[];
  sets?: CatalogSet[];
}

export interface OwnedItem {
  /** own_ followed by 16 lowercase hex digits. */
  id: string;
  itemId: string;
  owner: 'treasury' | `member:${string}`;
  acquiredAt: number;
  ledgerId: number;
}

/**
 * Why a salary entry paid what it paid: the base tier from the complexity assessment, less one per
 * rework, times the pay multiplier of the member's position: gross = finalTier × payMultiplierPct.
 */
export interface SalaryDetail {
  runId: string;
  taskId: string;
  sessionId: string;
  taskTitle: string;
  baseTier: 1 | 2 | 3;
  reworkCount: number;
  finalTier: 1 | 2 | 3;
  /**
   * Multiplier in percent (50–300) of the position the member held when the salary was written; 100
   * without a position. A later change of the position does not change it. Absent from kernels
   * before it was added: read as 100.
   */
  payMultiplierPct?: number;
}

export interface PurchaseDetail {
  itemId: string;
  ownedId: string;
  requestId: string;
}

/** Coins a milestone pays into the treasury (gross = treasuryDelta, agentId null). */
export interface BonusDetail {
  /** MilestoneDefinition.id. */
  milestoneId: string;
}

/** An item a milestone gives. No money moves: both deltas are 0 and gross is the item's catalog price. */
export interface RewardDetail {
  milestoneId: string;
  itemId: string;
  ownedId: string;
}

export interface LedgerEntry {
  id: number;
  kind: 'salary' | 'purchase' | 'bonus' | 'reward';
  createdAt: number;
  /**
   * Salary: the member paid. Purchase: the paying member, or null when the treasury paid. Bonus:
   * null. Reward: the member the item belongs to, or null when it belongs to the treasury.
   */
  agentId: string | null;
  gross: number;
  memberDelta: number;
  treasuryDelta: number;
  /** Exactly the detail named by `kind` is present. */
  salary?: SalaryDetail;
  purchase?: PurchaseDetail;
  bonus?: BonusDetail;
  reward?: RewardDetail;
}

/**
 * What a milestone counts. Of the company: deliveries (salary entries: one per merged task, whatever
 * it paid), cleanTier3 (of those, base tier 3 without a rework), purchases, placements and decor
 * (furniture placed or decor chosen at least once), level (WorldLayout.level), team (members with
 * AgentInfo.installed at the same time). Of a member: deliveries, cleanTier3, reworkedDelivered
 * (deliveries after at least one rework), days (whole days since MemberStats.joinedAt).
 */
export type MilestoneMetric = 'deliveries' | 'cleanTier3' | 'reworkedDelivered' | 'purchases' | 'placements' | 'decor' | 'level' | 'team' | 'days';

export interface MilestoneDefinition {
  id: string;
  /** 'company': reached once by the office. 'member': each member reaches it for themself (a badge, no money). */
  scope: 'company' | 'member';
  metric: MilestoneMetric;
  /** Reached when the metric is at least this. */
  target: number;
  name: string;
  description: string;
  /** Coins for the treasury. */
  bonus?: number;
  /**
   * Item given once the catalog has it: one for the treasury, or (to 'member') one for every member
   * with at least one delivery, also those whose first delivery comes later.
   */
  reward?: { itemId: string; to: 'company' | 'member' };
}

/** Every milestone, in display order; equal to crates/kernel/assets/world-milestones.json (checked by scripts/contract/drift.test.mjs). */
export const MILESTONES: readonly MilestoneDefinition[] = [
  { id: 'delivery-1', scope: 'company', metric: 'deliveries', target: 1, name: '开张大吉', description: '公司第一次交付', bonus: 200 },
  { id: 'delivery-10', scope: 'company', metric: 'deliveries', target: 10, name: '十连交付', description: '公司累计交付 10 次', bonus: 400 },
  { id: 'delivery-50', scope: 'company', metric: 'deliveries', target: 50, name: '小有名气', description: '公司累计交付 50 次', bonus: 800, reward: { itemId: 'furniture.opening-plaque', to: 'company' } },
  { id: 'delivery-100', scope: 'company', metric: 'deliveries', target: 100, name: '百单老店', description: '公司累计交付 100 次', bonus: 1500, reward: { itemId: 'apparel.desk.trophy-100', to: 'member' } },
  { id: 'delivery-250', scope: 'company', metric: 'deliveries', target: 250, name: '行业新星', description: '公司累计交付 250 次', bonus: 2500 },
  { id: 'delivery-500', scope: 'company', metric: 'deliveries', target: 500, name: '金字招牌', description: '公司累计交付 500 次', bonus: 4000, reward: { itemId: 'furniture.golden-sign', to: 'company' } },
  { id: 'delivery-1000', scope: 'company', metric: 'deliveries', target: 1000, name: '千单传奇', description: '公司累计交付 1000 次', bonus: 6000, reward: { itemId: 'furniture.statue-1000', to: 'company' } },
  { id: 'tier3-clean-1', scope: 'company', metric: 'cleanTier3', target: 1, name: '一次过', description: '第一次一遍做成最难的任务', bonus: 300 },
  { id: 'tier3-clean-25', scope: 'company', metric: 'cleanTier3', target: 25, name: '稳如老手', description: '25 次一遍做成最难的任务', bonus: 1000 },
  { id: 'first-purchase', scope: 'company', metric: 'purchases', target: 1, name: '添置家当', description: '第一次在商店买东西' },
  { id: 'first-placement', scope: 'company', metric: 'placements', target: 1, name: '布置一新', description: '第一次在办公室摆家具' },
  { id: 'first-decor', scope: 'company', metric: 'decor', target: 1, name: '焕然一新', description: '第一次给办公室换装修' },
  { id: 'level-1', scope: 'company', metric: 'level', target: 1, name: '第一次扩建', description: '办公室扩建成大开间' },
  { id: 'level-2', scope: 'company', metric: 'level', target: 2, name: '歇脚的地方', description: '休息区升级' },
  { id: 'level-3', scope: 'company', metric: 'level', target: 3, name: '开会有地方', description: '有了会议室' },
  { id: 'level-4', scope: 'company', metric: 'level', target: 4, name: '天台吹风', description: '有了屋顶花园' },
  { id: 'level-5', scope: 'company', metric: 'level', target: 5, name: '气派门面', description: '有了前台大堂' },
  { id: 'level-6', scope: 'company', metric: 'level', target: 6, name: '独立办公', description: '有了高管办公室' },
  { id: 'team-5', scope: 'company', metric: 'team', target: 5, name: '五人小队', description: '同时有 5 位成员可用' },
  { id: 'team-12', scope: 'company', metric: 'team', target: 12, name: '十二人大队', description: '同时有 12 位成员可用' },
  { id: 'member-delivery-1', scope: 'member', metric: 'deliveries', target: 1, name: '首单', description: '第一次交付' },
  { id: 'member-delivery-10', scope: 'member', metric: 'deliveries', target: 10, name: '十单', description: '累计交付 10 次' },
  { id: 'member-delivery-50', scope: 'member', metric: 'deliveries', target: 50, name: '五十单', description: '累计交付 50 次' },
  { id: 'member-delivery-100', scope: 'member', metric: 'deliveries', target: 100, name: '百单', description: '累计交付 100 次' },
  { id: 'member-delivery-300', scope: 'member', metric: 'deliveries', target: 300, name: '三百单', description: '累计交付 300 次' },
  { id: 'member-clean-1', scope: 'member', metric: 'cleanTier3', target: 1, name: '漂亮', description: '第一次一遍做成最难的任务' },
  { id: 'member-clean-10', scope: 'member', metric: 'cleanTier3', target: 10, name: '十全十美', description: '10 次一遍做成最难的任务' },
  { id: 'member-rework-1', scope: 'member', metric: 'reworkedDelivered', target: 1, name: '不放弃', description: '返工之后仍然交付' },
  { id: 'member-rework-10', scope: 'member', metric: 'reworkedDelivered', target: 10, name: '百折不挠', description: '10 次返工之后仍然交付' },
  { id: 'member-days-30', scope: 'member', metric: 'days', target: 30, name: '满月', description: '入职 30 天' },
  { id: 'member-days-100', scope: 'member', metric: 'days', target: 100, name: '百日', description: '入职 100 天' },
  { id: 'member-days-365', scope: 'member', metric: 'days', target: 365, name: '周年', description: '入职 365 天' },
];

/** A milestone that was reached. Each is reached once and never taken back. */
export interface WorldMilestone {
  /** MilestoneDefinition.id. */
  id: string;
  /** The member who reached it; null: the company. */
  agentId: string | null;
  /** When it was reached; for one found later, when the ledger says it was. */
  achievedAt: number;
  /** Found by the check at kernel start instead of when it happened (after an upgrade, for example): show the badge, no banner. */
  backfilled: boolean;
  /** Coins it paid into the treasury; 0 for a badge alone. */
  bonus: number;
}

/** Which milestone of whom; each is reached at most once. */
export interface WorldMilestoneRef {
  /** MilestoneDefinition.id. */
  id: string;
  /** null: the company. */
  agentId: string | null;
}

export interface MarkMilestonesSeenRequest {
  /** Added to the seen ones, at most 5000 at once; an empty list says the user has looked and there was nothing. */
  milestones: WorldMilestoneRef[];
}

export interface MilestonesSeenResponse {
  /** Every milestone seen so far, oldest first. */
  milestonesSeen: WorldMilestoneRef[];
}

/**
 * What a member has done, counted from the salary entries up to WorldSnapshot.ledgerHead. A client
 * keeps it current itself: each later salary entry of the member adds to it.
 */
export interface MemberStats {
  deliveries: number;
  /** Deliveries of base tier 3 without a rework. */
  cleanTier3: number;
  /** Deliveries after at least one rework. */
  reworkedDelivered: number;
  /** null before the first delivery. */
  firstPaidAt: number | null;
  /** When the member's profile was first stored; null without one. */
  joinedAt: number | null;
  /** Ids of the member's own milestones, in the order they were reached. */
  badges: string[];
}

export interface LedgerPage {
  /** Newest first (descending id). */
  entries: LedgerEntry[];
  /** Pass as `before` for the next page; null when there are no more entries. */
  nextBefore: number | null;
}

/** Query of GET /api/world/ledger. agentId and account are exclusive; neither means every entry. */
export interface LedgerQuery {
  agentId?: string;
  /** Only entries that move the treasury (treasuryDelta != 0). */
  account?: 'treasury';
  /** A positive ledger id; entries below it. */
  before?: number;
  /** 1..200, default 50. */
  limit?: number;
}

/** Degrees, clockwise seen from above. */
export type FurnitureRotation = 0 | 90 | 180 | 270;

/**
 * A piece of the company's furniture that stands in the office. An owned piece without a placement
 * is in storage. Cells are 0.4 room units; (0, 0) is the room's back-left corner at every level.
 */
export interface FurniturePlacement {
  ownedId: string;
  itemId: string;
  /** Column (from the left wall) and row (from the back wall) of the piece's back-left cell, after turning. */
  col: number;
  row: number;
  /** At 90 and 270 the two sides of the item's footprint are swapped. */
  rotation: FurnitureRotation;
}

/** How many pieces of furniture may stand in the office at once. */
export const MAX_FURNITURE_PLACEMENTS = 120;

/** Where the furniture stands and which decor is in use. Looks only: nothing here changes how anyone works. */
export interface WorldLayout {
  /**
   * The office level, 0..6: how many room expansions the treasury owns, counted in their order. Read
   * from the owned items at the moment of the answer: buying a room raises it without a new revision
   * and without WORLD_LAYOUT_UPDATED (LEDGER_APPENDED brings the room as `acquired`), so a client
   * that holds the inventory counts the level from there.
   */
  level: number;
  /**
   * In the order the pieces were put out. A piece may stand where the room of the current level no
   * longer allows it (it was put there before the office grew); the kernel keeps it until a client
   * puts it away. Pieces may also overlap (two clients): the kernel does not check that.
   */
  placements: FurniturePlacement[];
  /** The decor in use; a missing place shows the default look. */
  decor: Partial<Record<DecorSlot, EquippedItem>>;
  /** 0 at first; goes up by one on every real change. A client keeps the layout with the higher revision. */
  revision: number;
}

/** GET /api/world: the whole world state; events keep a client current after it. */
export interface WorldSnapshot {
  world: WorldProfile;
  /** Every current member, plus uninstalled members that still have a profile or a wallet. */
  members: WorldMemberProfile[];
  balances: WorldBalances;
  inventory: OwnedItem[];
  catalogVersion: string;
  /** The highest ledger id included in this snapshot; 0 for an empty ledger. A LEDGER_APPENDED entry with id <= ledgerHead is already in it. */
  ledgerHead: number;
  layout: WorldLayout;
  /**
   * Damaged rows (an owned item without its ledger entry, equipment without its item) that the
   * upgrade to database version 9 set aside instead of dropping; 0 unless the file was edited by hand.
   */
  quarantined: number;
  /** Every milestone reached, oldest first; the company's and the members'. */
  milestones: WorldMilestone[];
  /** By agentId; a member without a delivery, a profile or a badge is absent and counts as zeros. */
  memberStats: Record<string, MemberStats>;
  /**
   * The milestones the user has seen; null while nobody has ever looked. Always sent by a kernel that knows it;
   * optional here because it came later than the other fields.
   */
  milestonesSeen?: WorldMilestoneRef[] | null;
}

export interface UpdateWorldProfileRequest {
  displayName: string;
  /** When present and different from the stored revision: 409 REVISION_CONFLICT. */
  revision?: number;
}

export interface WorldProfileResponse {
  world: WorldProfile;
}

/** Only the fields present change; displayName or characterKey = null restores the default, aid = null means none. */
export interface UpdateMemberProfileRequest {
  displayName?: string | null;
  characterKey?: string | null;
  tonePreset?: TonePreset;
  toneText?: string;
  catchphrase?: string;
  aid?: MemberAid | null;
  /** A member milestone this member has reached; null takes the badge off. */
  pinnedBadge?: string | null;
  habit?: string;
  /** When present and different from the stored revision: 409 REVISION_CONFLICT. */
  revision?: number;
}

export interface MemberProfileResponse {
  member: WorldMemberProfile;
}

export interface PurchaseRequest {
  itemId: string;
  payer: { kind: 'member'; agentId: string } | { kind: 'treasury' };
  /** Generated by the client, 8..64 of [A-Za-z0-9_-]; unchanged when the same purchase is retried. */
  requestId: string;
}

export interface PurchaseResponse {
  entry: LedgerEntry;
  owned: OwnedItem;
  balances: WorldBalances;
  /**
   * True when this requestId was already applied: the response is the one stored for the first
   * purchase, unchanged, and nothing was charged again. Its balances are those right after the
   * first purchase, not the current ones; a client must not use them when duplicate is true.
   */
  duplicate: boolean;
}

export interface EquipRequest {
  ownedId: string;
}

export interface ChooseDecorRequest {
  ownedId: string;
  /** WorldLayout.revision the client has seen; another one is 409 LAYOUT_CONFLICT. */
  revision: number;
}

/** Query of DELETE /api/world/layout/placements/{ownedId} and DELETE /api/world/layout/decor/{slot}. */
export interface LayoutRevisionQuery {
  /** WorldLayout.revision the client has seen; another one is 409 LAYOUT_CONFLICT. */
  revision: number;
}

export interface PlaceFurnitureRequest {
  col: number;
  row: number;
  rotation: FurnitureRotation;
  /** WorldLayout.revision the client has seen; another one is 409 LAYOUT_CONFLICT. */
  revision: number;
}

/** The answer of the four layout routes: the whole layout after the request. */
export interface WorldLayoutResponse {
  layout: WorldLayout;
}

/**
 * World events on the WebSocket, sent to every connection. They are not part of a session's
 * resume snapshot and are not replayed; how a client catches up after a reconnect is up to it
 * (for example GET /api/world again). Clients must ignore event types they do not know.
 */
export type WorldServerEvent =
  | { type: 'WORLD_PROFILE_UPDATED'; world: WorldProfile }
  | { type: 'MEMBER_PROFILE_UPDATED'; member: WorldMemberProfile }
  /**
   * One event per payroll (every salary of a run, with the treasury share, and the bonus and reward
   * entries of the milestones it reached) or per purchase; acquired lists items a purchase or a
   * reward added.
   */
  | { type: 'LEDGER_APPENDED'; entries: LedgerEntry[]; balances: WorldBalances; acquired?: OwnedItem[] }
  /** Furniture was placed, moved or put away, or a decor was chosen or cleared; the whole new layout. */
  | { type: 'WORLD_LAYOUT_UPDATED'; layout: WorldLayout }
  /**
   * Milestones just reached (never those found at kernel start). Their coins and items are not in
   * here: LEDGER_APPENDED brings those, and is sent first.
   */
  | { type: 'WORLD_MILESTONE'; milestones: WorldMilestone[] };

/** The world routes, with OpenAPI-style path templates. Only the Rust kernel serves them. */
export const WORLD_ROUTES = {
  getWorld: { method: 'GET', path: '/api/world' },
  updateWorldProfile: { method: 'PATCH', path: '/api/world/profile' },
  getCatalog: { method: 'GET', path: '/api/world/catalog' },
  updateMemberProfile: { method: 'PATCH', path: '/api/world/members/{agentId}' },
  equip: { method: 'PUT', path: '/api/world/members/{agentId}/equipment/{slot}' },
  unequip: { method: 'DELETE', path: '/api/world/members/{agentId}/equipment/{slot}' },
  getLedger: { method: 'GET', path: '/api/world/ledger' },
  purchase: { method: 'POST', path: '/api/world/purchases' },
  markMilestonesSeen: { method: 'PUT', path: '/api/world/milestones/seen' },
  placeFurniture: { method: 'PUT', path: '/api/world/layout/placements/{ownedId}' },
  putAwayFurniture: { method: 'DELETE', path: '/api/world/layout/placements/{ownedId}' },
  chooseDecor: { method: 'PUT', path: '/api/world/layout/decor/{slot}' },
  clearDecor: { method: 'DELETE', path: '/api/world/layout/decor/{slot}' },
} as const;

export type WorldRouteName = keyof typeof WORLD_ROUTES;

/** Every `code` a world route can answer with (besides the common 401, 403 and 500). */
export const WORLD_ERROR_CODES = [
  'WORLD_LEDGER_CORRUPT',
  'INVALID_WORLD_PROFILE',
  'INVALID_MEMBER_PROFILE',
  'INVALID_EQUIPMENT',
  'INVALID_LEDGER_QUERY',
  'INVALID_PURCHASE',
  'INVALID_LAYOUT',
  'INVALID_MILESTONES_SEEN',
  'NOT_PLACEABLE',
  'DECOR_SLOT_MISMATCH',
  'MEMBER_NOT_FOUND',
  'OWNED_ITEM_NOT_FOUND',
  'ITEM_NOT_FOUND',
  'REVISION_CONFLICT',
  'NOT_OWNER',
  'SLOT_MISMATCH',
  'ITEM_RETIRED',
  'ITEM_NOT_FOR_SALE',
  'PAYER_MISMATCH',
  'ITEM_OUT_OF_SEASON',
  'ITEM_LOCKED',
  'ALREADY_OWNED',
  'OWNED_LIMIT',
  'INSUFFICIENT_FUNDS',
  'IDEMPOTENCY_KEY_REUSED',
  'LAYOUT_CONFLICT',
  'PLACEMENT_OUT_OF_ROOM',
  'PLACEMENT_LIMIT',
] as const;

export type WorldErrorCode = (typeof WORLD_ERROR_CODES)[number];
