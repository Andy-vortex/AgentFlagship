// The company's furniture for 「布置办公室」 (block B15): every copy the treasury owns, where it stands on
// the grid (if anywhere), whether that place still works in the room as it is now, and the pieces the
// scene draws. Only owned furniture is listed or drawn; furniture this build has no model for stays in
// the store room. Pure; test/office3d/furnitureGrid.test.ts.
import type { OwnedItem, WorldCatalog, WorldCatalogItem } from '@agent-office/shared';
import type { Placement } from './layout.ts';
import type { OfficePlan } from './officePlan.ts';
import { furnitureModelOf, furnitureScale } from './catalogArt.ts';
import { blockedCells, checkPlacement, placementAt, type Blocked, type Footprint, type GridPlacement, type PlaceProblem } from './furnitureGrid.ts';

export interface FurnitureRow {
  ownedId: string;
  item: WorldCatalogItem;
  /** null: no model in this build yet (cannot be placed). */
  model: string | null;
  footprint: Footprint;
  placement: GridPlacement | null;
  /** Why the stored place does not work in the room now (it is then not drawn); null when it does. */
  problem: PlaceProblem | null;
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

/** The pieces the scene draws for the rows that stand somewhere valid. */
export function gridPieces(rows: readonly FurnitureRow[], plan: Pick<OfficePlan, 'origin' | 'cell'>): Array<{ id: string; model: string; at: Placement; scale: number }> {
  return rows.flatMap(r => (r.model && r.placement && !r.problem
    ? [{ id: 'grid:' + r.ownedId, model: r.model, at: placementAt(plan, r.placement, r.footprint), scale: furnitureScale(r.model) }]
    : []));
}

/** 「第 3 列第 9 排」, counted from the back-left corner, starting at 1. */
export function cellText(p: Pick<GridPlacement, 'col' | 'row'>): string {
  return `第 ${p.col + 1} 列第 ${p.row + 1} 排`;
}
