// What the UI can show for a catalog item (block B15): the character model, the colour of a top or
// bottom, a procedural wearable or desk ornament, a furniture model, a piece of decor, or nothing yet (a placeholder).
// The kernel's catalog is the only list of items and prices; this file only knows which appearance
// keys this build can draw. A key it does not know is a placeholder: the shop still lists the item
// (name, price, a placeholder tile) and the 3D office falls back to the default look, never an error.
// Pure (no three, no React); covered by test/office3d/catalogArt.test.ts.
import { isApparelSlot, type WorldCatalogItem } from '@agent-office/shared/world';
import { lookupAsset, type Cloth, type ClothPattern } from './appearance.ts';
import { lookupDecor, type DecorEntry } from './decor.ts';
import { lookupGear } from './gear.ts';
import { petOf } from './pets.ts';
import { ROOM_CHAIN } from './officeWorld.ts';
import { CUSHION_MODELS, FURNITURE_MODELS, MADE_MODELS, OPTIONAL_PIECES, SEASON_MODELS, type FurnitureModel } from './furniture.ts';

/** Models that are part of every desk and never sold. */
const ROOM_FIXTURES: ReadonlySet<string> = new Set(['desk', 'computerKeyboard', 'computerMouse', 'computerScreen']);

/** `coatRackStanding` → `coat-rack-standing`, `plantSmall2` → `plant-small-2`. */
function kebab(name: string): string {
  return name.replace(/([a-z])([A-Z0-9])/g, '$1-$2').toLowerCase();
}

/**
 * Catalog keys drawn with a model of another name (blocks WU4 and K6): the long sofa (3 x 1 cells) is the long design
 * sofa; the Kenney "loungeSofaLong" is a corner sofa 0.98 x 0.82 that does not fit three cells in a row.
 */
export const FURNITURE_ALIASES: Readonly<Record<string, FurnitureModel>> = Object.freeze({
  'furniture.lounge-sofa-long.default': FURNITURE_MODELS.loungeDesignSofa,
  // Block K6: drawn by code. The pack's cross-legged table is two cells long, the meeting table three.
  'furniture.bear.default': MADE_MODELS.teddy,
  'furniture.table-cross.default': MADE_MODELS.meetingTable,
  'furniture.plaque.gold': MADE_MODELS.plaque,
  'furniture.sign.gold': MADE_MODELS.goldenSign,
  'furniture.statue.gold': MADE_MODELS.statue,
  // Block SW-E: of a time of the year.
  'furniture.lantern-stand.red': SEASON_MODELS.lanternStand,
  'furniture.kumquat.new-year': SEASON_MODELS.kumquat,
  'furniture.moon-lamp.rabbit': SEASON_MODELS.moonLamp,
  'furniture.christmas-tree.green': SEASON_MODELS.christmasTree,
  'furniture.gifts.pile': SEASON_MODELS.gifts,
  'furniture.beach-set.coral': SEASON_MODELS.beachSet,
  'furniture.pool.pink': SEASON_MODELS.pool,
  'furniture.cherry-tree.pink': SEASON_MODELS.cherryTree,
  'furniture.pumpkins.carved': SEASON_MODELS.pumpkins,
  // The pack's pillows stand on edge like boards.
  'furniture.pillow.default': CUSHION_MODELS.pillow,
  'furniture.pillow-blue.default': CUSHION_MODELS.pillowBlue,
  'furniture.pillow-long.default': CUSHION_MODELS.pillowLong,
  'furniture.pillow-blue-long.default': CUSHION_MODELS.pillowBlueLong,
});

/**
 * Furniture asset keys this build can draw: `furniture.<model name in kebab case>.default` for every
 * licensed furniture model except the desk set (the naming of world-catalog.json).
 */
export const FURNITURE_BY_ASSET_KEY: Readonly<Record<string, FurnitureModel>> = Object.freeze(Object.fromEntries([
  ...Object.entries(FURNITURE_MODELS)
    .filter(([name]) => !ROOM_FIXTURES.has(name))
    .map(([name, model]) => [`furniture.${kebab(name)}.default`, model]),
  ...Object.entries(FURNITURE_ALIASES),
]));

/** Floor size of models that have no optional piece: the other two desk plants grow like plantSmall2. */
const FLOOR_SCALE: Readonly<Record<string, number>> = { [FURNITURE_MODELS.plantSmall1]: 2.6, [FURNITURE_MODELS.plantSmall3]: 2.6 };

/** Size a model is drawn at on the floor (the Kenney plant is a desk plant; the bear is large). */
export function furnitureScale(model: string): number {
  return OPTIONAL_PIECES.find(p => p.model === model)?.scale ?? FLOOR_SCALE[model] ?? 1;
}

/**
 * Native size (room units: the GLB's bounding box at scale 1) of every model a catalog item or a grid piece is
 * drawn with. test/office3d/furnitureFit.test.ts reads the files and checks each entry to 0.001.
 */
export const FURNITURE_MODEL_SIZE: Readonly<Record<string, { w: number; h: number; d: number }>> = Object.freeze({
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
  [FURNITURE_MODELS.bench]: { w: 0.4, h: 0.47, d: 0.2 },
  [FURNITURE_MODELS.benchCushion]: { w: 0.4, h: 0.46, d: 0.2 },
  [FURNITURE_MODELS.bookcaseClosed]: { w: 0.4, h: 0.85, d: 0.25 },
  [FURNITURE_MODELS.bookcaseClosedDoors]: { w: 0.4, h: 0.85, d: 0.25 },
  [FURNITURE_MODELS.bookcaseOpenLow]: { w: 0.4, h: 0.4, d: 0.25 },
  [FURNITURE_MODELS.cardboardBoxClosed]: { w: 0.212, h: 0.281, d: 0.212 },
  [FURNITURE_MODELS.cardboardBoxOpen]: { w: 0.372, h: 0.281, d: 0.212 },
  [FURNITURE_MODELS.chairCushion]: { w: 0.2, h: 0.46, d: 0.2 },
  [FURNITURE_MODELS.chairModernCushion]: { w: 0.2, h: 0.46, d: 0.2 },
  [FURNITURE_MODELS.chairRounded]: { w: 0.2, h: 0.455, d: 0.2 },
  [FURNITURE_MODELS.kitchenBlender]: { w: 0.136, h: 0.228, d: 0.109 },
  [FURNITURE_MODELS.kitchenFridgeSmall]: { w: 0.43, h: 0.6, d: 0.292 },
  [FURNITURE_MODELS.lampSquareFloor]: { w: 0.12, h: 0.86, d: 0.12 },
  [FURNITURE_MODELS.lampSquareTable]: { w: 0.12, h: 0.29, d: 0.12 },
  [FURNITURE_MODELS.loungeChairRelax]: { w: 0.49, h: 0.63, d: 0.675 },
  [FURNITURE_MODELS.loungeSofaCorner]: { w: 0.98, h: 0.46, d: 0.98 },
  [FURNITURE_MODELS.loungeSofaChaise]: { w: 0.98, h: 0.46, d: 0.82 },
  [FURNITURE_MODELS.loungeSofaOttoman]: { w: 0.44, h: 0.23, d: 0.45 },
  [FURNITURE_MODELS.plantSmall3]: { w: 0.098, h: 0.145, d: 0.085 },
  [FURNITURE_MODELS.rugDoormat]: { w: 0.429, h: 0.01, d: 0.237 },
  [FURNITURE_MODELS.rugRectangle]: { w: 1.57, h: 0.01, d: 0.92 },
  [FURNITURE_MODELS.rugRound]: { w: 0.92, h: 0.01, d: 0.92 },
  [FURNITURE_MODELS.rugSquare]: { w: 0.904, h: 0.01, d: 0.92 },
  [FURNITURE_MODELS.sideTableDrawers]: { w: 0.534, h: 0.384, d: 0.222 },
  [FURNITURE_MODELS.speakerSmall]: { w: 0.148, h: 0.298, d: 0.133 },
  [FURNITURE_MODELS.stoolBarSquare]: { w: 0.153, h: 0.405, d: 0.148 },
  [FURNITURE_MODELS.tableCloth]: { w: 0.841, h: 0.327, d: 0.447 },
  [FURNITURE_MODELS.tableCoffeeGlass]: { w: 0.661, h: 0.23, d: 0.4 },
  [FURNITURE_MODELS.tableCoffeeSquare]: { w: 0.4, h: 0.23, d: 0.4 },
  [FURNITURE_MODELS.tableCoffeeGlassSquare]: { w: 0.4, h: 0.23, d: 0.4 },
  [FURNITURE_MODELS.televisionVintage]: { w: 0.41, h: 0.27, d: 0.27 },
  [FURNITURE_MODELS.toaster]: { w: 0.188, h: 0.13, d: 0.1 },
  // Drawn by code (scene/madeFurniture.ts).
  [MADE_MODELS.teddy]: { w: 0.374, h: 0.451, d: 0.3 },
  [MADE_MODELS.plaque]: { w: 0.365, h: 0.632, d: 0.257 },
  [MADE_MODELS.goldenSign]: { w: 0.84, h: 0.724, d: 0.2 },
  [MADE_MODELS.statue]: { w: 0.683, h: 1.272, d: 0.46 },
  [MADE_MODELS.meetingTable]: { w: 1.2, h: 0.386, d: 0.7 },
  // Block SW-E: the cushions, and what is drawn by scene/seasonFurniture.ts.
  [CUSHION_MODELS.pillow]: { w: 0.377, h: 0.129, d: 0.377 },
  [CUSHION_MODELS.pillowBlue]: { w: 0.339, h: 0.105, d: 0.339 },
  [CUSHION_MODELS.pillowLong]: { w: 0.469, h: 0.122, d: 0.305 },
  [CUSHION_MODELS.pillowBlueLong]: { w: 0.493, h: 0.117, d: 0.275 },
  [SEASON_MODELS.lanternStand]: { w: 0.418, h: 0.932, d: 0.2 },
  [SEASON_MODELS.kumquat]: { w: 0.351, h: 0.66, d: 0.361 },
  [SEASON_MODELS.moonLamp]: { w: 0.327, h: 0.664, d: 0.329 },
  [SEASON_MODELS.christmasTree]: { w: 0.379, h: 0.927, d: 0.43 },
  [SEASON_MODELS.gifts]: { w: 0.44, h: 0.304, d: 0.398 },
  [SEASON_MODELS.beachSet]: { w: 0.744, h: 0.844, d: 0.72 },
  [SEASON_MODELS.pool]: { w: 0.81, h: 0.252, d: 0.81 },
  [SEASON_MODELS.cherryTree]: { w: 0.506, h: 0.909, d: 0.445 },
  [SEASON_MODELS.pumpkins]: { w: 0.444, h: 0.312, d: 0.394 },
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
  FURNITURE_MODELS.kitchenBlender, FURNITURE_MODELS.toaster, FURNITURE_MODELS.televisionVintage, FURNITURE_MODELS.speakerSmall,
]);
export const CABINET_MODEL: FurnitureModel = FURNITURE_MODELS.kitchenCabinet;

export function furnitureModelOf(assetKey: string | null | undefined): FurnitureModel | null {
  if (typeof assetKey !== 'string' || !Object.prototype.hasOwnProperty.call(FURNITURE_BY_ASSET_KEY, assetKey)) return null;
  return FURNITURE_BY_ASSET_KEY[assetKey];
}

export type CatalogArt =
  | { kind: 'character'; label: string }
  | { kind: 'color'; color: string; pattern?: ClothPattern; accent?: string }
  | { kind: 'wearable'; color: string; place: 'head' | 'face' | 'hand' | 'desk' }
  | { kind: 'furniture'; model: FurnitureModel }
  | { kind: 'decor'; decor: DecorEntry }
  /** A member's desk equipment or a pet: an icon on its main colour. */
  | { kind: 'thing'; color: string }
  | { kind: 'facility'; color: string }
  /** A room expansion this build draws: the office itself grows. */
  | { kind: 'room' }
  | { kind: 'placeholder' };

/** The ten facilities scene/facilityParts.ts draws, with the colour behind their icon in the shop. */
const FACILITY_COLOR: Readonly<Record<string, string>> = {
  'facility.print-corner.default': '#bcd9ef', 'facility.pet-corner.default': '#f9cdb0', 'facility.reading-corner.default': '#d9cdf0',
  'facility.tea-room.default': '#bfe0cf', 'facility.nap-pods.default': '#bcd9ef', 'facility.music-corner.default': '#f3b2bd',
  'facility.game-corner.default': '#d9cdf0', 'facility.gym-corner.default': '#fbe3a2', 'facility.rooftop-garden.default': '#cfe6bd',
  'facility.front-desk.default': '#fbe3a2',
};

const DRAWN_ROOMS: ReadonlySet<string> = new Set(ROOM_CHAIN.map(id => `${id}.default`));

type ArtItem = Pick<WorldCatalogItem, 'category' | 'assetKey' | 'slot' | 'decorSlot'>;

/** How to show an item: from the appearance registry or the furniture models; anything else is a placeholder. */
export function catalogArt(item: ArtItem): CatalogArt {
  if (item.category === 'character') {
    const entry = lookupAsset(item.assetKey, 'character');
    return entry ? { kind: 'character', label: entry.label } : { kind: 'placeholder' };
  }
  if (item.category === 'apparel' && (item.slot === 'hand' || isApparelSlot(item.slot))) {
    const entry = lookupAsset(item.assetKey, item.slot);
    if (entry?.kind === 'palette') return entry.pattern ? { kind: 'color', color: entry.color, pattern: entry.pattern, accent: entry.accent } : { kind: 'color', color: entry.color };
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
  if (item.category === 'gear') {
    const gear = lookupGear(item.assetKey, item.slot);
    return gear ? { kind: 'thing', color: gear.color } : { kind: 'placeholder' };
  }
  if (item.category === 'pet') {
    const pet = petOf(item.assetKey);
    return pet ? { kind: 'thing', color: pet.color } : { kind: 'placeholder' };
  }
  // Drawn in the room as a whole group (logic/facilities.ts); the shop shows an icon on its colour.
  if (item.category === 'facility') {
    const color = FACILITY_COLOR[item.assetKey];
    return color ? { kind: 'facility', color } : { kind: 'placeholder' };
  }
  if (item.category === 'room' && DRAWN_ROOMS.has(item.assetKey)) return { kind: 'room' };
  return { kind: 'placeholder' };
}

/** CSS background of an item's tile: its colour, or a small swatch of its pattern. */
export function swatchBackground({ color, pattern, accent = color }: Cloth): string {
  if (pattern === 'stripe') return `repeating-linear-gradient(180deg, ${color} 0 5px, ${accent} 5px 9px)`;
  if (pattern === 'dot') return `radial-gradient(circle, ${accent} 28%, transparent 32%) 0 0 / 9px 9px ${color}`;
  if (pattern === 'plaid') return `repeating-linear-gradient(90deg, transparent 0 6px, ${accent}80 6px 11px), repeating-linear-gradient(180deg, transparent 0 6px, ${accent}80 6px 11px), ${color}`;
  if (pattern === 'gradient') return `linear-gradient(180deg, ${color}, ${accent})`;
  return color;
}

export function isPlaceholder(item: ArtItem): boolean {
  return catalogArt(item).kind === 'placeholder';
}

/** Asset keys of the items this build cannot draw yet, each once, in catalog order. */
export function placeholderAssetKeys(items: readonly ArtItem[]): string[] {
  return [...new Set(items.filter(isPlaceholder).map(i => i.assetKey))];
}
