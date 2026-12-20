// 「布置办公室」 on the grid (block B15): furniture the company owns stands on whole cells of the
// office plan (logic/officePlan.ts, 0.4 per cell). A placement is {ownedId, col, row, turns}; a piece
// takes footprint.w × footprint.d cells (swapped when turned a quarter), never on a desk, a seat, a
// standing place, a walking lane, other built-in furniture or another piece, and never outside the room.
//
// Rooms and placements belong to save format v8 (stage 4) and have no kernel route yet. Until then a
// placement is kept in the existing 3D settings (/api/office3d/diy-config) as one more item with the id
// `af-office:grid:<ownedId>`: x and z hold the top-left cell (0.4 + col × 0.4, inside the kernel's
// clamp), rotationY the turn in degrees. Items this file did not write are never changed.
// Pure (no three, no React); covered by test/office3d/furnitureGrid.test.ts.
import type { Office3DDiyConfig, Office3DDiyItem } from '@agent-office/shared';
import type { Placement } from './layout.ts';
import { OCCUPANCY, occupancy, type OfficePlan } from './officePlan.ts';

export interface GridPlacement {
  ownedId: string;
  col: number;
  row: number;
  /** Quarter turns clockwise seen from above, 0–3. */
  turns: number;
}

export interface Footprint { w: number; d: number }

export const GRID_ITEM_PREFIX = 'af-office:grid:';
/** Stored x and z of cell (0, 0); one cell further is one CELL more. */
const STORE_BASE = 0.4;
/** The kernel keeps at most 60 items in the 3D settings; the six built-in pieces may take six of them. */
export const MAX_GRID_ITEMS = 50;
/**
 * The kernel keeps only the first 60 entries of the stored item list (TS kernel queries-office.ts
 * `raw.slice(0, 60)`, Rust kernel repo/telemetry.rs `items.iter().take(60)`); entries of every kind count,
 * also ones it then drops as malformed. A 61st item would be silently cut off.
 */
export const KERNEL_MAX_ITEMS = 60;

/** Cells a piece takes: the catalog's footprint (1 × 1 when missing), swapped on a quarter turn. */
export function cellsOf(footprint: Footprint | undefined | null, turns: number): Footprint {
  const w = Math.max(1, Math.floor(footprint?.w ?? 1));
  const d = Math.max(1, Math.floor(footprint?.d ?? 1));
  return turns % 2 === 0 ? { w, d } : { w: d, d: w };
}

export type Blocked = Uint8Array;

/**
 * Cells nobody may put furniture on: everything the occupancy grid marks (built-in furniture, places,
 * lanes) plus the things standing on the floor that are not obstacles for walking (sofa, rug, floor
 * lamp, room plants, the shop's coat rack). One byte per cell, row by row; 1 = blocked.
 */
export function blockedCells(plan: OfficePlan): Blocked {
  const grid = occupancy(plan);
  const out = new Uint8Array(grid.cols * grid.rows);
  for (let i = 0; i < out.length; i++) out[i] = grid.data[i] === OCCUPANCY.free ? 0 : 1;
  const block = (cx: number, cz: number, halfX: number, halfZ: number) => {
    const c0 = Math.floor((cx - halfX - plan.origin.x) / plan.cell + 1e-9);
    const c1 = Math.ceil((cx + halfX - plan.origin.x) / plan.cell - 1e-9) - 1;
    const r0 = Math.floor((cz - halfZ - plan.origin.z) / plan.cell + 1e-9);
    const r1 = Math.ceil((cz + halfZ - plan.origin.z) / plan.cell - 1e-9) - 1;
    for (let r = Math.max(0, r0); r <= Math.min(grid.rows - 1, r1); r++) {
      for (let c = Math.max(0, c0); c <= Math.min(grid.cols - 1, c1); c++) out[r * grid.cols + c] = 1;
    }
  };
  block(plan.sofa.x, plan.sofa.z, plan.sofa.length / 2, 0.25);
  block(plan.rug.x, plan.rug.z, 0.5, 0.4);
  block(plan.floorLamp.x, plan.floorLamp.z, 0.15, 0.15);
  for (const p of plan.plants) block(p.x, p.z, 0.15, 0.15);
  block(plan.shop.coatRack.x, plan.shop.coatRack.z, 0.15, 0.15);
  return out;
}

export type PlaceProblem = 'outside' | 'blocked' | 'overlap';

/** Chinese reason a placement is refused, for the panel. */
export const PLACE_PROBLEM_TEXT: Record<PlaceProblem, string> = {
  outside: '超出房间了',
  blocked: '这里有桌椅、座位或走道',
  overlap: '和别的家具重叠了',
};

interface Placed { placement: GridPlacement; footprint?: Footprint | null }

/**
 * Whether `candidate` (with its footprint) can stand where it says, next to the `others` already
 * placed (a placement with the same ownedId is the candidate itself and ignored). null: it can.
 */
export function checkPlacement(plan: OfficePlan, blocked: Blocked, others: readonly Placed[], candidate: Placed): PlaceProblem | null {
  const { col, row, turns, ownedId } = candidate.placement;
  const size = cellsOf(candidate.footprint, turns);
  if (!Number.isInteger(col) || !Number.isInteger(row) || col < 0 || row < 0 || col + size.w > plan.gridCols || row + size.d > plan.gridRows) return 'outside';
  for (let r = row; r < row + size.d; r++) {
    for (let c = col; c < col + size.w; c++) if (blocked[r * plan.gridCols + c]) return 'blocked';
  }
  for (const other of others) {
    const p = other.placement;
    if (p.ownedId === ownedId) continue;
    const o = cellsOf(other.footprint, p.turns);
    if (col < p.col + o.w && p.col < col + size.w && row < p.row + o.d && p.row < row + size.d) return 'overlap';
  }
  return null;
}

/**
 * The first place a new piece fits, starting from the front of the room (the open floor nearest the
 * viewer) and going back, left to right in each row. null when the room has no room for it.
 */
export function firstFreeCell(plan: OfficePlan, blocked: Blocked, others: readonly Placed[], ownedId: string, footprint: Footprint | undefined | null): GridPlacement | null {
  for (const turns of [0, 1]) {
    for (let row = plan.gridRows - 1; row >= 0; row--) {
      for (let col = 0; col < plan.gridCols; col++) {
        const placement = { ownedId, col, row, turns };
        if (!checkPlacement(plan, blocked, others, { placement, footprint })) return placement;
      }
    }
  }
  return null;
}

export function movedBy(p: GridPlacement, dc: number, dr: number): GridPlacement {
  return { ...p, col: p.col + dc, row: p.row + dr };
}

export function turned(p: GridPlacement): GridPlacement {
  return { ...p, turns: (p.turns + 1) % 4 };
}

/** Where the piece is drawn: the centre of its cells, turned by `turns` (degrees, as Placement wants). */
export function placementAt(plan: Pick<OfficePlan, 'origin' | 'cell'>, p: GridPlacement, footprint: Footprint | undefined | null): Placement {
  const size = cellsOf(footprint, p.turns);
  const round = (v: number) => Math.round(v * 1000) / 1000;
  return {
    x: round(plan.origin.x + (p.col + size.w / 2) * plan.cell),
    y: 0,
    z: round(plan.origin.z + (p.row + size.d / 2) * plan.cell),
    rotationY: (p.turns % 4) * 90,
  };
}

/** Grid placements stored in the 3D settings (hidden or malformed items are skipped, not removed). */
export function readGridPlacements(config: Pick<Office3DDiyConfig, 'items'> | null | undefined, cell = 0.4): GridPlacement[] {
  const out: GridPlacement[] = [];
  const seen = new Set<string>();
  for (const item of Array.isArray(config?.items) ? config.items : []) {
    if (!item || typeof item.id !== 'string' || !item.id.startsWith(GRID_ITEM_PREFIX) || item.visible === false) continue;
    const ownedId = item.id.slice(GRID_ITEM_PREFIX.length);
    if (!ownedId || seen.has(ownedId)) continue;
    const col = Math.round((Number(item.x) - STORE_BASE) / cell);
    const row = Math.round((Number(item.z) - STORE_BASE) / cell);
    const deg = Number(item.rotationY);
    if (!Number.isFinite(col) || !Number.isFinite(row) || !Number.isFinite(deg)) continue;
    seen.add(ownedId);
    out.push({ ownedId, col, row, turns: (((Math.round(deg / 90) % 4) + 4) % 4) });
  }
  return out;
}

/** Why a new piece was not stored: the 50 grid pieces are out, or the kernel would cut the list at 60. */
export type PlaceRefusal = 'grid' | 'kernel';

export interface PlaceResult {
  config: Office3DDiyConfig;
  /** False: the config came back unchanged (nothing to put away, or no room in the stored list). */
  written: boolean;
  reason?: PlaceRefusal;
}

/** The text for a refused new piece (block B15 review fix 5). */
export const PLACE_REFUSAL_TEXT: Record<PlaceRefusal, string> = {
  grid: `公司家具最多摆 ${MAX_GRID_ITEMS} 件，摆不下了，先收起别的。`,
  kernel: `办公室的布置最多存 ${KERNEL_MAX_ITEMS} 项（含自带小物件和旧版摆件），摆不下了，先收起别的。`,
};

/**
 * withGridPlacement, saying whether it wrote: a new piece is refused (config unchanged) when the grid
 * already holds MAX_GRID_ITEMS pieces or the stored list already holds KERNEL_MAX_ITEMS entries.
 */
export function placeGridItem(
  config: Office3DDiyConfig,
  ownedId: string,
  placement: GridPlacement | null,
  meta: { name: string; model: string },
  cell = 0.4,
): PlaceResult {
  const items = Array.isArray(config.items) ? config.items : [];
  const id = GRID_ITEM_PREFIX + ownedId;
  const at = items.findIndex(i => i?.id === id);
  if (!placement) return at < 0 ? { config, written: false } : { config: { ...config, items: items.filter((_, i) => i !== at) }, written: true };
  const item: Office3DDiyItem = {
    id,
    name: [...meta.name].slice(0, 48).join('') || '家具',
    shape: 'glb',
    glbUrl: meta.model,
    x: Math.round((STORE_BASE + placement.col * cell) * 1000) / 1000,
    y: 0,
    z: Math.round((STORE_BASE + placement.row * cell) * 1000) / 1000,
    sx: 1,
    sy: 1,
    sz: 1,
    rotationY: (placement.turns % 4) * 90,
    color: '#ffffff',
    material: 'matte',
    animation: 'none',
    visible: true,
  };
  if (at >= 0) return { config: { ...config, items: items.map((it, i) => (i === at ? item : it)) }, written: true };
  if (items.filter(i => typeof i?.id === 'string' && i.id.startsWith(GRID_ITEM_PREFIX)).length >= MAX_GRID_ITEMS) return { config, written: false, reason: 'grid' };
  if (items.length >= KERNEL_MAX_ITEMS) return { config, written: false, reason: 'kernel' };
  return { config: { ...config, items: [...items, item] }, written: true };
}

/**
 * New config with the piece `ownedId` at `placement`, or put away (removed) when placement is null.
 * Every other item, and `avatarGlbUrl`, stay as they were. A piece that cannot be stored (see
 * placeGridItem) leaves the config unchanged.
 */
export function withGridPlacement(
  config: Office3DDiyConfig,
  ownedId: string,
  placement: GridPlacement | null,
  meta: { name: string; model: string },
  cell = 0.4,
): Office3DDiyConfig {
  return placeGridItem(config, ownedId, placement, meta, cell).config;
}
