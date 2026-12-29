// The company's furniture for 「布置办公室」 (block B15): every copy the treasury owns, where it stands on
// the grid (if anywhere), whether that place still works in the room as it is now, and the pieces the
// scene draws. Only owned furniture is listed or drawn; furniture this build has no model for stays in
// the store room. Pure; test/office3d/furnitureGrid.test.ts.
import type { OwnedItem, WorldCatalog, WorldCatalogItem } from '@agent-office/shared';
import type { Placement } from './layout.ts';
import type { OfficePlan } from './officePlan.ts';
import { CABINET_MODEL, FLAT_HEIGHT, FURNITURE_MODEL_SIZE, ON_CABINET, fitScale, furnitureModelOf } from './catalogArt.ts';
import { isPlant, plantSize } from './plants.ts';
import { blockedCells, checkPlacement, firstFreeCell, placementAt, type Blocked, type Footprint, type GridPlacement, type PlaceProblem } from './furnitureGrid.ts';

export interface FurnitureRow {
  ownedId: string;
  item: WorldCatalogItem;
  /** null: no model in this build yet (cannot be placed). */
  model: string | null;
  footprint: Footprint;
  placement: GridPlacement | null;
  /** Why the stored place does not work in the room now (it is then not drawn); null when it does. */
  problem: PlaceProblem | null;
  /** When it was bought (ms). */
  since?: number;
}

export function companyFurniture(
  inventory: readonly OwnedItem[],
  catalog: Pick<WorldCatalog, 'items'> | null,
  placements: readonly GridPlacement[],
  plan: OfficePlan,
  blocked: Blocked = blockedCells(plan),
): FurnitureRow[] {
  const byId = new Map((catalog?.items ?? []).map(i => [i.id, i]));
  const rows: FurnitureRow[] = [];
  for (const copy of inventory) {
    if (copy.owner !== 'treasury') continue;
    const item = byId.get(copy.itemId);
    if (!item || item.category !== 'furniture') continue;
    rows.push({
      ownedId: copy.id,
      item,
      model: furnitureModelOf(item.assetKey),
      footprint: { w: item.footprint?.w ?? 1, d: item.footprint?.d ?? 1 },
      placement: placements.find(p => p.ownedId === copy.id) ?? null,
      problem: null,
      since: copy.acquiredAt,
    });
  }
  // Check in a fixed order (oldest copy first): when two stored places collide, the older piece keeps it.
  const ok: Array<{ placement: GridPlacement; footprint: Footprint }> = [];
  for (const row of rows) {
    if (!row.placement || !row.model) continue;
    row.problem = checkPlacement(plan, blocked, ok, { placement: row.placement, footprint: row.footprint });
    if (!row.problem) ok.push({ placement: row.placement, footprint: row.footprint });
  }
  return rows;
}

/** Where 「摆上」 puts a piece that is not out yet, beside what stands in the room; null: there is no free place for it. */
export function freePlaceFor(plan: OfficePlan, blocked: Blocked, rows: readonly FurnitureRow[], ownedId: string, footprint: Footprint): GridPlacement | null {
  const standing = rows.flatMap(r => (r.placement && r.model && !r.problem ? [{ placement: r.placement, footprint: r.footprint }] : []));
  return firstFreeCell(plan, blocked, standing, ownedId, footprint);
}

type Grid = Pick<OfficePlan, 'origin' | 'cell'> & Partial<Pick<OfficePlan, 'gridCols' | 'gridRows'>>;

/** A rug reaches over the cells it is put on; at the open edge of the office it is moved in, so it does not hang in the air. */
function onTheFloor(model: string, scale: number, at: Placement, plan: Grid): Placement {
  const size = FURNITURE_MODEL_SIZE[model];
  if (!size || size.h * scale >= FLAT_HEIGHT || !plan.gridCols || !plan.gridRows) return at;
  const turned = Math.round(at.rotationY / 90) % 2 !== 0;
  const inside = (v: number, half: number, from: number, length: number) =>
    length <= 2 * half ? from + length / 2 : Math.min(Math.max(v, from + half), from + length - half);
  return {
    ...at,
    x: inside(at.x, ((turned ? size.d : size.w) * scale) / 2, plan.origin.x, plan.gridCols * plan.cell),
    z: inside(at.z, ((turned ? size.w : size.d) * scale) / 2, plan.origin.z, plan.gridRows * plan.cell),
  };
}

/**
 * The pieces the scene draws for the rows that stand somewhere valid, each sized to stand inside its cells
 * (catalogArt fitScale). A machine that belongs on a counter gets the kitchen cabinet under it. With `now`, a potted
 * plant is as big as the days it has been here let it be (plants.ts plantSize).
 */
export function gridPieces(rows: readonly FurnitureRow[], plan: Grid, now?: number): Array<{ id: string; model: string; at: Placement; scale: number }> {
  return rows.flatMap(r => {
    if (!r.model || !r.placement || r.problem) return [];
    const at = placementAt(plan, r.placement, r.footprint);
    const scale = fitScale(r.model, r.footprint, plan.cell) * (now !== undefined && r.since !== undefined && isPlant(r.model) ? plantSize(now - r.since) : 1);
    const piece = { id: 'grid:' + r.ownedId, model: r.model, at: onTheFloor(r.model, scale, at, plan), scale };
    if (!ON_CABINET.has(r.model)) return [piece];
    const base = fitScale(CABINET_MODEL, r.footprint, plan.cell);
    const top = Math.round(FURNITURE_MODEL_SIZE[CABINET_MODEL].h * base * 1000) / 1000;
    return [
      { id: 'grid:' + r.ownedId + ':cabinet', model: CABINET_MODEL, at, scale: base },
      { ...piece, at: { ...at, y: at.y + top } },
    ];
  });
}

/** 「第 3 列第 9 排」, counted from the back-left corner, starting at 1. */
export function cellText(p: Pick<GridPlacement, 'col' | 'row'>): string {
  return `第 ${p.col + 1} 列第 ${p.row + 1} 排`;
}
