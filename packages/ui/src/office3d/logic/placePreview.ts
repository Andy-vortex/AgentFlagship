// 「看看摆哪」 in the shop (block SW-H): a piece of furniture shown where 「摆上」 would put it now, before it is bought.
// Only the picture: nothing here writes, sends or spends. The place is marked by shape, not by colour alone: a corner
// bracket at each corner of its cells and an arrow over it, drawn like any other furniture (no shader of their own).
// Pure; test/office3d/placePreview.test.ts.
import type { WorldCatalogItem } from '@agent-office/shared';
import { FURNITURE_MODEL_SIZE, furnitureModelOf } from './catalogArt.ts';
import { cellText, freePlaceFor, gridPieces, type FurnitureRow } from './companyFurniture.ts';
import { blockedCells, cellsOf, placementAt, type Blocked, type Footprint } from './furnitureGrid.ts';
import { MARKER_MODELS } from './furniture.ts';
import type { Placement } from './layout.ts';
import type { Bounds, OfficePlan } from './officePlan.ts';

/** Length of a bracket's arms (scene/madeFurniture.ts draws it this long). */
export const BRACKET_ARM = 0.16;
/** Between the top of the piece and the tip of the arrow. */
const ARROW_GAP = 0.12;
/** Floor shown around the place, so that it is clear where in the room it is. */
const AROUND = 0.9;
/** The id its row goes by; the kernel's own ids are never this. */
const PREVIEW_ID = 'preview';

export interface PlaceSpot {
  itemId: string;
  /** What the scene draws on top of the room: the piece (with its cabinet) and the marks. */
  pieces: Array<{ id: string; model: string; at: Placement; scale: number }>;
  /** What the camera frames. */
  bounds: Bounds;
  /** 「第 3 列第 9 排」 */
  where: string;
}

export interface PlaceMark { id: string; model: string; at: Placement; scale: number }

/** A bracket at each corner of the `cells` around `middle`, and an arrow over what stands there (`pieces`). */
export function placeMarks(id: string, middle: Placement, cells: Footprint, cell: number, pieces: ReadonlyArray<Omit<PlaceMark, 'id'>>): PlaceMark[] {
  const [halfX, halfZ] = [(cells.w * cell) / 2, (cells.d * cell) / 2];
  const top = Math.max(...pieces.map(p => p.at.y + (FURNITURE_MODEL_SIZE[p.model]?.h ?? 0) * p.scale));
  // A bracket is drawn around its own middle, for the corner at the back left; each quarter turn takes it to the next corner.
  const corners = [[-1, -1], [-1, 1], [1, 1], [1, -1]].map(([x, z], i) => ({
    id: `${id}:corner${i}`, model: MARKER_MODELS.corner as string, scale: 1,
    at: { x: middle.x + x * (halfX - BRACKET_ARM / 2), y: 0, z: middle.z + z * (halfZ - BRACKET_ARM / 2), rotationY: i * 90 },
  }));
  return [...corners, { id: `${id}:arrow`, model: MARKER_MODELS.arrow, scale: 1, at: { x: middle.x, y: top + ARROW_GAP, z: middle.z, rotationY: 0 } }];
}

/** Where `item` would stand if it were put out now, and what to draw there; 'full': no free place; null: this build cannot draw it. */
export function placeSpot(item: WorldCatalogItem, rows: readonly FurnitureRow[], plan: OfficePlan, blocked: Blocked): PlaceSpot | 'full' | null {
  const model = item.category === 'furniture' ? furnitureModelOf(item.assetKey) : null;
  if (!model) return null;
  const footprint = { w: item.footprint?.w ?? 1, d: item.footprint?.d ?? 1 };
  const placement = freePlaceFor(plan, blocked, rows, PREVIEW_ID, footprint);
  if (!placement) return 'full';
  // A plant just bought is a small one: bought this very moment.
  const pieces = gridPieces([{ ownedId: PREVIEW_ID, item, model, footprint, placement, problem: null, since: 0 }], plan, 0);
  const middle = placementAt(plan, placement, footprint);
  const cells = cellsOf(footprint, placement.turns);
  const [halfX, halfZ] = [(cells.w * plan.cell) / 2, (cells.d * plan.cell) / 2];
  return {
    itemId: item.id,
    pieces: [...pieces, ...placeMarks('preview', middle, cells, plan.cell, pieces)],
    bounds: { minX: middle.x - halfX - AROUND, maxX: middle.x + halfX + AROUND, minZ: middle.z - halfZ - AROUND, maxZ: middle.z + halfZ + AROUND },
    where: cellText(placement),
  };
}

/** placeSpot in this room as it is now; one search for each item, however often the shop draws its row. */
export function placeFinder(rows: readonly FurnitureRow[], plan: OfficePlan): (item: WorldCatalogItem) => PlaceSpot | 'full' | null {
  const blocked = blockedCells(plan);
  const known = new Map<string, PlaceSpot | 'full' | null>();
  return item => {
    const hit = known.get(item.id);
    if (hit !== undefined) return hit;
    const spot = placeSpot(item, rows, plan, blocked);
    known.set(item.id, spot);
    return spot;
  };
}
