// What the UI can show for a catalog item (block B15): the character model, the colour of a top or
// bottom, a procedural wearable or desk ornament, a furniture model, a piece of decor, or nothing yet (a placeholder).
// The kernel's catalog is the only list of items and prices; this file only knows which appearance
// keys this build can draw. A key it does not know is a placeholder: the shop still lists the item
// (name, price, a placeholder tile) and the 3D office falls back to the default look, never an error.
// Pure (no three, no React); covered by test/office3d/catalogArt.test.ts.
import { isApparelSlot, type WorldCatalogItem } from '@agent-office/shared/world';
import { lookupAsset } from './appearance.ts';
import { lookupDecor, type DecorEntry } from './decor.ts';
import { FURNITURE_MODELS, OPTIONAL_PIECES, type FurnitureModel } from './furniture.ts';

/** Models that are part of every desk and never sold. */
const ROOM_FIXTURES: ReadonlySet<string> = new Set(['desk', 'computerKeyboard', 'computerMouse', 'computerScreen']);

/** `coatRackStanding` → `coat-rack-standing`, `plantSmall2` → `plant-small-2`. */
function kebab(name: string): string {
  return name.replace(/([a-z])([A-Z0-9])/g, '$1-$2').toLowerCase();
}

/**
 * Catalog keys drawn with a model of another name (block WU4): the long sofa (3 x 1 cells) is the long design
 * sofa; the Kenney "loungeSofaLong" is a corner sofa 0.98 x 0.82 that does not fit three cells in a row.
 */
export const FURNITURE_ALIASES: Readonly<Record<string, FurnitureModel>> = Object.freeze({
  'furniture.lounge-sofa-long.default': FURNITURE_MODELS.loungeDesignSofa,
});

/**
 * Furniture asset keys this build can draw: `furniture.<model name in kebab case>.default` for every
 * licensed furniture model except the desk set (the catalog's naming, world-catalog.json 2027.1).
 */
export const FURNITURE_BY_ASSET_KEY: Readonly<Record<string, FurnitureModel>> = Object.freeze(Object.fromEntries([
  ...Object.entries(FURNITURE_MODELS)
    .filter(([name]) => !ROOM_FIXTURES.has(name))
    .map(([name, model]) => [`furniture.${kebab(name)}.default`, model]),
  ...Object.entries(FURNITURE_ALIASES),
]));

/** Floor size of models that have no optional piece: the sprout is a desk plant like plantSmall2. */
const FLOOR_SCALE: Readonly<Record<string, number>> = { [FURNITURE_MODELS.plantSmall1]: 2.6 };

/** Size a model is drawn at on the floor (the Kenney plant is a desk plant; the bear is large). */
export function furnitureScale(model: string): number {
  return OPTIONAL_PIECES.find(p => p.model === model)?.scale ?? FLOOR_SCALE[model] ?? 1;
}

/**
 * Native size (room units: the GLB's bounding box at scale 1) of every model a catalog item or a grid piece is
 * drawn with. test/office3d/furnitureFit.test.ts reads the files and checks each entry to 0.001.
 */
export const FURNITURE_MODEL_SIZE: Readonly<Record<string, { w: number; h: number; d: number }>> = Object.freeze({
  [FURNITURE_MODELS.bear]: { w: 0.39, h: 0.45, d: 0.248 },
  [FURNITURE_MODELS.bookcaseClosedWide]: { w: 0.8, h: 0.79, d: 0.25 },
  [FURNITURE_MODELS.bookcaseOpen]: { w: 0.4, h: 0.88, d: 0.25 },
  [FURNITURE_MODELS.books]: { w: 0.15, h: 0.104, d: 0.095 },
  [FURNITURE_MODELS.cabinetTelevision]: { w: 0.8, h: 0.31, d: 0.25 },
  [FURNITURE_MODELS.coatRackStanding]: { w: 0.273, h: 0.77, d: 0.273 },
  [FURNITURE_MODELS.kitchenBar]: { w: 0.43, h: 0.42, d: 0.21 },
  [FURNITURE_MODELS.kitchenCabinet]: { w: 0.43, h: 0.45, d: 0.45 },
  [FURNITURE_MODELS.kitchenCoffeeMachine]: { w: 0.19, h: 0.177, d: 0.24 },
  [FURNITURE_MODELS.kitchenFridge]: { w: 0.43, h: 0.92, d: 0.292 },
  [FURNITURE_MODELS.kitchenMicrowave]: { w: 0.29, h: 0.18, d: 0.23 },
  [FURNITURE_MODELS.lampRoundFloor]: { w: 0.152, h: 0.86, d: 0.176 },
  [FURNITURE_MODELS.lampRoundTable]: { w: 0.152, h: 0.314, d: 0.176 },
  [FURNITURE_MODELS.laptop]: { w: 0.264, h: 0.162, d: 0.24 },
  [FURNITURE_MODELS.loungeChair]: { w: 0.49, h: 0.46, d: 0.41 },
  [FURNITURE_MODELS.loungeDesignChair]: { w: 0.73, h: 0.4, d: 0.41 },
  [FURNITURE_MODELS.loungeDesignSofa]: { w: 1.12, h: 0.4, d: 0.41 },
  [FURNITURE_MODELS.loungeSofa]: { w: 0.98, h: 0.46, d: 0.41 },
  [FURNITURE_MODELS.plantSmall1]: { w: 0.095, h: 0.14, d: 0.095 },
  [FURNITURE_MODELS.plantSmall2]: { w: 0.095, h: 0.14, d: 0.095 },
  [FURNITURE_MODELS.pottedPlant]: { w: 0.212, h: 0.654, d: 0.241 },
  [FURNITURE_MODELS.radio]: { w: 0.315, h: 0.228, d: 0.098 },
  [FURNITURE_MODELS.rugRounded]: { w: 1.57, h: 0.01, d: 0.92 },
  [FURNITURE_MODELS.sideTable]: { w: 0.534, h: 0.384, d: 0.22 },
  [FURNITURE_MODELS.speaker]: { w: 0.148, h: 0.636, d: 0.148 },
  [FURNITURE_MODELS.stoolBar]: { w: 0.265, h: 0.435, d: 0.23 },
  [FURNITURE_MODELS.tableCoffee]: { w: 0.661, h: 0.23, d: 0.4 },
  [FURNITURE_MODELS.tableCross]: { w: 0.852, h: 0.347, d: 0.447 },
  [FURNITURE_MODELS.tableRound]: { w: 0.693, h: 0.367, d: 0.8 },
  [FURNITURE_MODELS.televisionModern]: { w: 0.685, h: 0.455, d: 0.128 },
  [FURNITURE_MODELS.trashcan]: { w: 0.208, h: 0.428, d: 0.234 },
});

/** A standing model may reach this far past its cells on each side (half a chair's width of slack). */
export const FIT_OVERHANG = 0.05;
/** Lower than this a model lies on the floor (rugs) and may cover neighbouring cells. */
export const FLAT_HEIGHT = 0.02;

/**
 * Size a placed piece is drawn at: its usual size (furnitureScale), made smaller only as much as needed for it
 * to stand inside its footprint (`w` along the model's x, `d` along its z, `cell` room units per cell) plus
 * FIT_OVERHANG on each side. Never larger than usual; flat models and models without a known size keep it.
 */
export function fitScale(model: string, footprint: { w: number; d: number }, cell = 0.4): number {
  const base = furnitureScale(model);
  const size = Object.prototype.hasOwnProperty.call(FURNITURE_MODEL_SIZE, model) ? FURNITURE_MODEL_SIZE[model] : null;
  if (!size || size.h * base < FLAT_HEIGHT) return base;
  const room = (cells: number) => Math.max(1, cells) * cell + 2 * FIT_OVERHANG;
  return Math.min(base, room(footprint.w) / size.w, room(footprint.d) / size.d);
}

/**
 * Small kitchen and table-top machines stand on a low kitchen cabinet (drawn with them, same cell), so they
 * are at counter height instead of on the floor.
 */
export const ON_CABINET: ReadonlySet<string> = new Set<string>([
  FURNITURE_MODELS.kitchenCoffeeMachine, FURNITURE_MODELS.kitchenMicrowave, FURNITURE_MODELS.radio,
]);
export const CABINET_MODEL: FurnitureModel = FURNITURE_MODELS.kitchenCabinet;

export function furnitureModelOf(assetKey: string | null | undefined): FurnitureModel | null {
  if (typeof assetKey !== 'string' || !Object.prototype.hasOwnProperty.call(FURNITURE_BY_ASSET_KEY, assetKey)) return null;
  return FURNITURE_BY_ASSET_KEY[assetKey];
}

export type CatalogArt =
  | { kind: 'character'; label: string }
  | { kind: 'color'; color: string }
  | { kind: 'wearable'; color: string; place: 'head' | 'face' | 'hand' | 'desk' }
  | { kind: 'furniture'; model: FurnitureModel }
  | { kind: 'decor'; decor: DecorEntry }
  | { kind: 'placeholder' };

type ArtItem = Pick<WorldCatalogItem, 'category' | 'assetKey' | 'slot' | 'decorSlot'>;

/** How to show an item: from the appearance registry or the furniture models; anything else is a placeholder. */
export function catalogArt(item: ArtItem): CatalogArt {
  if (item.category === 'character') {
    const entry = lookupAsset(item.assetKey, 'character');
    return entry ? { kind: 'character', label: entry.label } : { kind: 'placeholder' };
  }
  if (item.category === 'apparel' && (item.slot === 'hand' || isApparelSlot(item.slot))) {
    const entry = lookupAsset(item.assetKey, item.slot);
    if (entry?.kind === 'palette') return { kind: 'color', color: entry.color };
    if (entry?.kind === 'procedural' || entry?.kind === 'accessory-model') return { kind: 'wearable', color: entry.color, place: entry.place };
    return { kind: 'placeholder' };
  }
  if (item.category === 'furniture') {
    const model = furnitureModelOf(item.assetKey);
    return model ? { kind: 'furniture', model } : { kind: 'placeholder' };
  }
  if (item.category === 'decor' && item.decorSlot) {
    const decor = lookupDecor(item.assetKey, item.decorSlot);
    return decor ? { kind: 'decor', decor } : { kind: 'placeholder' };
  }
  // A room expansion has no picture of its own: the office itself grows.
  return { kind: 'placeholder' };
}

export function isPlaceholder(item: ArtItem): boolean {
  return catalogArt(item).kind === 'placeholder';
}

/** Asset keys of the items this build cannot draw yet, each once, in catalog order. */
export function placeholderAssetKeys(items: readonly ArtItem[]): string[] {
  return [...new Set(items.filter(isPlaceholder).map(i => i.assetKey))];
}
