// The small world (stages 2 and 3): world and member profiles, the ledger, the catalog and
// owned items. Amounts are whole coins (integers). String lengths count Unicode characters.
// Text fields (world name, member display name, tone text, catchphrase) are stored trimmed of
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
  /** A missing slot means the default appearance for that slot. */
  equipment: Partial<Record<EquipmentSlot, EquippedItem>>;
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
  /** Milestone reward: cannot be bought; written only when true. */
  reward?: boolean;
  /** Purely decorative furniture or desk ornament; written only when true. */
  decorative?: boolean;
  /** Shop filter zone for furniture items. */
  zone?: FurnitureZone;
}

export interface WorldCatalog {
  /** Version of the catalog content, e.g. 2027.1; changes whenever the content does. */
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

/** Why a salary entry paid what it paid: the base tier from the complexity assessment, less one per rework. */
export interface SalaryDetail {
  runId: string;
  taskId: string;
  sessionId: string;
  taskTitle: string;
  baseTier: 1 | 2 | 3;
  reworkCount: number;
  finalTier: 1 | 2 | 3;
}

export interface PurchaseDetail {
  itemId: string;
  ownedId: string;
  requestId: string;
}

export interface LedgerEntry {
  id: number;
  kind: 'salary' | 'purchase';
  createdAt: number;
  /** Salary: the member paid. Purchase: the paying member, or null when the treasury paid. */
  agentId: string | null;
  gross: number;
  memberDelta: number;
  treasuryDelta: number;
  salary?: SalaryDetail;
  purchase?: PurchaseDetail;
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
}

export interface UpdateWorldProfileRequest {
  displayName: string;
  /** When present and different from the stored revision: 409 REVISION_CONFLICT. */
  revision?: number;
}

export interface WorldProfileResponse {
  world: WorldProfile;
}

/** Only the fields present change; displayName or characterKey = null restores the default. */
export interface UpdateMemberProfileRequest {
  displayName?: string | null;
  characterKey?: string | null;
  tonePreset?: TonePreset;
  toneText?: string;
  catchphrase?: string;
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
  /** One event per payroll (every salary of a run, with the treasury share) or per purchase; acquired lists items a purchase added. */
  | { type: 'LEDGER_APPENDED'; entries: LedgerEntry[]; balances: WorldBalances; acquired?: OwnedItem[] }
  /** Furniture was placed, moved or put away, or a decor was chosen or cleared; the whole new layout. */
  | { type: 'WORLD_LAYOUT_UPDATED'; layout: WorldLayout };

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
