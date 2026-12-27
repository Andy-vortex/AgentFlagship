// Built-in furniture, the model allow-list, and how the stored 3D settings (Office3DDiyConfig, kept by
// the kernel at /api/office3d/diy-config) are read and written without changing their shape.
import type { Office3DDiyConfig, Office3DDiyItem, Office3DLightingMode } from '@agent-office/shared';
import type { AnchorName, Placement, RoomPlan } from './layout.ts';
import { CHARACTER_MODELS, STAGED_CHARACTER_MODELS } from './profile.ts';
import { KERNEL_MAX_ITEMS, type PlaceResult } from './furnitureGrid.ts';

export type { Placement } from './layout.ts';

/**
 * The 67 furniture models listed as Kenney CC0 in THIRD-PARTY-NOTICES.md section 2: the desk set, the room's
 * own pieces and every model a catalog item is drawn with (blocks WU4 and K6 moved 19 and 32 of them out of staging).
 */
export const FURNITURE_MODELS = {
  bear: '/models/furniture/bear.glb',
  bookcaseClosedWide: '/models/furniture/bookcaseClosedWide.glb',
  bookcaseOpen: '/models/furniture/bookcaseOpen.glb',
  books: '/models/furniture/books.glb',
  cabinetTelevision: '/models/furniture/cabinetTelevision.glb',
  coatRackStanding: '/models/furniture/coatRackStanding.glb',
  computerKeyboard: '/models/furniture/computerKeyboard.glb',
  computerMouse: '/models/furniture/computerMouse.glb',
  computerScreen: '/models/furniture/computerScreen.glb',
  desk: '/models/furniture/desk.glb',
  kitchenBar: '/models/furniture/kitchenBar.glb',
  kitchenCabinet: '/models/furniture/kitchenCabinet.glb',
  kitchenCoffeeMachine: '/models/furniture/kitchenCoffeeMachine.glb',
  kitchenFridge: '/models/furniture/kitchenFridge.glb',
  kitchenMicrowave: '/models/furniture/kitchenMicrowave.glb',
  lampRoundFloor: '/models/furniture/lampRoundFloor.glb',
  lampRoundTable: '/models/furniture/lampRoundTable.glb',
  laptop: '/models/furniture/laptop.glb',
  loungeChair: '/models/furniture/loungeChair.glb',
  loungeDesignChair: '/models/furniture/loungeDesignChair.glb',
  loungeDesignSofa: '/models/furniture/loungeDesignSofa.glb',
  loungeSofa: '/models/furniture/loungeSofa.glb',
  plantSmall1: '/models/furniture/plantSmall1.glb',
  plantSmall2: '/models/furniture/plantSmall2.glb',
  pottedPlant: '/models/furniture/pottedPlant.glb',
  radio: '/models/furniture/radio.glb',
  rugRounded: '/models/furniture/rugRounded.glb',
  sideTable: '/models/furniture/sideTable.glb',
  speaker: '/models/furniture/speaker.glb',
  stoolBar: '/models/furniture/stoolBar.glb',
  tableCoffee: '/models/furniture/tableCoffee.glb',
  tableCross: '/models/furniture/tableCross.glb',
  tableRound: '/models/furniture/tableRound.glb',
  televisionModern: '/models/furniture/televisionModern.glb',
  trashcan: '/models/furniture/trashcan.glb',
  // Block K6: sold since then; the pack calls a sofa with a seat to lie on "long".
  loungeSofaChaise: '/models/furniture/loungeSofaLong.glb',
  lampSquareTable: '/models/furniture/lampSquareTable.glb',
  lampSquareFloor: '/models/furniture/lampSquareFloor.glb',
  televisionVintage: '/models/furniture/televisionVintage.glb',
  bookcaseOpenLow: '/models/furniture/bookcaseOpenLow.glb',
  bookcaseClosedDoors: '/models/furniture/bookcaseClosedDoors.glb',
  bookcaseClosed: '/models/furniture/bookcaseClosed.glb',
  loungeSofaCorner: '/models/furniture/loungeSofaCorner.glb',
  loungeSofaOttoman: '/models/furniture/loungeSofaOttoman.glb',
  loungeChairRelax: '/models/furniture/loungeChairRelax.glb',
  chairRounded: '/models/furniture/chairRounded.glb',
  tableCoffeeGlass: '/models/furniture/tableCoffeeGlass.glb',
  tableCoffeeSquare: '/models/furniture/tableCoffeeSquare.glb',
  tableCoffeeGlassSquare: '/models/furniture/tableCoffeeGlassSquare.glb',
  tableCloth: '/models/furniture/tableCloth.glb',
  bench: '/models/furniture/bench.glb',
  benchCushion: '/models/furniture/benchCushion.glb',
  sideTableDrawers: '/models/furniture/sideTableDrawers.glb',
  speakerSmall: '/models/furniture/speakerSmall.glb',
  kitchenBlender: '/models/furniture/kitchenBlender.glb',
  toaster: '/models/furniture/toaster.glb',
  kitchenFridgeSmall: '/models/furniture/kitchenFridgeSmall.glb',
  stoolBarSquare: '/models/furniture/stoolBarSquare.glb',
  cardboardBoxOpen: '/models/furniture/cardboardBoxOpen.glb',
  cardboardBoxClosed: '/models/furniture/cardboardBoxClosed.glb',
  rugSquare: '/models/furniture/rugSquare.glb',
  rugRectangle: '/models/furniture/rugRectangle.glb',
  rugRound: '/models/furniture/rugRound.glb',
  rugDoormat: '/models/furniture/rugDoormat.glb',
  plantSmall3: '/models/furniture/plantSmall3.glb',
  chairCushion: '/models/furniture/chairCushion.glb',
  chairModernCushion: '/models/furniture/chairModernCushion.glb',
} as const;

/** Pieces drawn by code (scene/madeFurniture.ts): these names are never fetched. */
export const MADE_MODELS = {
  teddy: 'made:teddy',
  plaque: 'made:plaque',
  goldenSign: 'made:golden-sign',
  statue: 'made:statue',
  meetingTable: 'made:meeting-table',
} as const;
/** The same for a time of the year (scene/seasonFurniture.ts), with a triangle budget of their own. */
export const SEASON_MODELS = {
  lanternStand: 'made:lantern-stand',
  kumquat: 'made:kumquat',
  moonLamp: 'made:moon-lamp',
  christmasTree: 'made:christmas-tree',
  gifts: 'made:gifts',
  beachSet: 'made:beach-set',
  pool: 'made:pool',
  cherryTree: 'made:cherry-tree',
  pumpkins: 'made:pumpkins',
} as const;
/** Cushions that lie on the floor (scene/cushions.ts). */
export const CUSHION_MODELS = {
  pillow: 'made:pillow',
  pillowBlue: 'made:pillow-blue',
  pillowLong: 'made:pillow-long',
  pillowBlueLong: 'made:pillow-blue-long',
} as const;
/** What marks a place that is only being looked at (logic/placePreview.ts); never sold and never kept. */
export const MARKER_MODELS = {
  corner: 'made:place-corner',
  arrow: 'made:place-arrow',
} as const;
export type MarkerModel = (typeof MARKER_MODELS)[keyof typeof MARKER_MODELS];
export type CushionModel = (typeof CUSHION_MODELS)[keyof typeof CUSHION_MODELS];
export type SeasonModel = (typeof SEASON_MODELS)[keyof typeof SEASON_MODELS];
export type MadeModel = (typeof MADE_MODELS)[keyof typeof MADE_MODELS] | SeasonModel | CushionModel | MarkerModel;

export function isSeasonModel(name: unknown): name is SeasonModel {
  return (Object.values(SEASON_MODELS) as unknown[]).includes(name);
}

export function isCushionModel(name: unknown): name is CushionModel {
  return (Object.values(CUSHION_MODELS) as unknown[]).includes(name);
}

export function isMadeModel(name: unknown): name is MadeModel {
  return (Object.values(MADE_MODELS) as unknown[]).includes(name) || isSeasonModel(name) || isCushionModel(name) || (Object.values(MARKER_MODELS) as unknown[]).includes(name);
}

/** Models with narrow gaps between their parts: a sliver of what is inside shows here and there, so all of it is drawn. */
export const SEEN_INTO: ReadonlySet<string> = new Set([MADE_MODELS.teddy, FURNITURE_MODELS.kitchenBlender, SEASON_MODELS.moonLamp, SEASON_MODELS.pool]);

/** The pack's "bear" is a hunting trophy on a wall plate: wherever a teddy bear is meant, the drawn one is shown. */
export function drawnModel(model: string): string {
  return model === FURNITURE_MODELS.bear ? MADE_MODELS.teddy : model;
}

export type FurnitureModel = (typeof FURNITURE_MODELS)[keyof typeof FURNITURE_MODELS] | MadeModel;

/**
 * Furniture models shipped (block WM1, Kenney Furniture Kit 2.0, CC0) that no view uses yet: chairs and desks
 * for the personal gear. They are allow-listed for the loader but not offered
 * in the shop or room arrangement. Must be empty by the final block (Z1).
 */
export const STAGED_FURNITURE_MODELS = {
  chairDesk: '/models/furniture/chairDesk.glb',
  chairModernFrameCushion: '/models/furniture/chairModernFrameCushion.glb',
  deskCorner: '/models/furniture/deskCorner.glb',
} as const;

/**
 * Accessory models of the character pack (Kenney Mini Characters 2.0, CC0) worn on the face: `face.sunglasses.*`
 * in logic/appearance.ts. Loaded only when somebody wears them.
 */
export const ACCESSORY_MODELS = [
  '/models/characters/aid-sunglasses.glb',
] as const;

const ALLOWED_MODELS: ReadonlySet<string> = new Set<string>([
  ...Object.values(FURNITURE_MODELS),
  ...Object.values(STAGED_FURNITURE_MODELS),
  ...CHARACTER_MODELS,
  ...STAGED_CHARACTER_MODELS,
  ...ACCESSORY_MODELS,
]);
/** Texture the character models reference next to themselves. */
const ALLOWED_TEXTURES: ReadonlySet<string> = new Set(['/models/characters/Textures/colormap.png']);

/** Only these same-origin paths are ever handed to the model loader. */
export function isAllowedModelPath(path: unknown): path is string {
  return typeof path === 'string' && ALLOWED_MODELS.has(path);
}

/**
 * Every URL the loader resolves (the model and anything it references) must be one of the allow-listed
 * same-origin paths, or a blob:/data: URL the loader itself made for an embedded image.
 */
export function isAllowedResourceUrl(url: string, origin: string): boolean {
  if (url.startsWith('blob:') || url.startsWith('data:')) return true;
  let parsed: URL;
  try {
    parsed = new URL(url, origin);
  } catch {
    return false;
  }
  if (parsed.origin !== origin || parsed.search || parsed.hash || parsed.username || parsed.password) return false;
  return ALLOWED_MODELS.has(parsed.pathname) || ALLOWED_TEXTURES.has(parsed.pathname);
}

export interface FurniturePiece {
  id: string;
  label: string;
  model: FurnitureModel;
  /** Size relative to the model (the Kenney plant is a desk plant; on the floor it is shown larger). */
  scale: number;
  /**
   * Places the user can choose, as named places of the current room (see `planRoom`). The room's size
   * follows the team, so a choice is stored as the matching entry of `spots` below and drawn at the
   * anchor with the same index.
   */
  anchors: readonly AnchorName[];
  /**
   * Fixed stand-in coordinates of each choice, used only for storage. They are the coordinates the
   * first version of this view wrote, so items stored by it are read back as the same choice.
   */
  spots: readonly Placement[];
}

/** The optional pieces of 「布置办公室」, in list order. */
export const OPTIONAL_PIECES: readonly FurniturePiece[] = [
  { id: 'plant', label: '绿植', model: FURNITURE_MODELS.plantSmall2, scale: 2.6, anchors: ['frontRight', 'rightMid', 'frontMid'], spots: [
    { x: 3.1, y: 0, z: -2.3, rotationY: 0 }, { x: 3.1, y: 0, z: 2.3, rotationY: 0 }, { x: -0.95, y: 0, z: -2.3, rotationY: 0 },
  ] },
  { id: 'bear', label: '小熊', model: FURNITURE_MODELS.bear, scale: 0.8, anchors: ['sofaEnd', 'loungeFront'], spots: [
    { x: -2.45, y: 0, z: 2.2, rotationY: 30 }, { x: -2.3, y: 0, z: -2.25, rotationY: 0 },
  ] },
  { id: 'books', label: '一摞书', model: FURNITURE_MODELS.books, scale: 1, anchors: ['tableTop', 'barTop'], spots: [
    { x: -3.0, y: 0, z: 2.25, rotationY: 0 }, { x: -1.05, y: 0, z: 2.25, rotationY: 20 },
  ] },
  { id: 'coatRack', label: '衣帽架', model: FURNITURE_MODELS.coatRackStanding, scale: 1, anchors: ['doorSide', 'rightFront2'], spots: [
    { x: -3.1, y: 0, z: -2.25, rotationY: 0 }, { x: 3.1, y: 0, z: -1.2, rotationY: 0 },
  ] },
  { id: 'speaker', label: '音箱', model: FURNITURE_MODELS.speaker, scale: 1, anchors: ['corridorFront', 'frontMid2'], spots: [
    { x: 3.15, y: 0, z: 0.5, rotationY: -90 }, { x: -1.05, y: 0, z: 1.85, rotationY: 0 },
  ] },
  { id: 'trashcan', label: '垃圾桶', model: FURNITURE_MODELS.trashcan, scale: 1, anchors: ['aisleEnd', 'rightAisle'], spots: [
    { x: -1.05, y: 0, z: 0.55, rotationY: 0 }, { x: 3.15, y: 0, z: 1.5, rotationY: 0 },
  ] },
];

/** Items this view writes carry this id prefix; anything else in storage is left alone. */
export const ITEM_PREFIX = 'af-office:';
/**
 * The kernel clamps stored x to [0.2, 15.8] and z to [0.2, 11.8] (the old 16 x 12 room). Room
 * coordinates are shifted by this offset on the way in and out, so they fit without changing the type.
 */
export const STORAGE_OFFSET = { x: 8, z: 6 } as const;

export interface PieceState { on: boolean; spot: number }

/** Reads which optional pieces are on and where. Old items (primitive shapes, models from addresses) are ignored, not removed. */
export function readArrangement(config: Pick<Office3DDiyConfig, 'items'> | null | undefined): Map<string, PieceState> {
  const out = new Map<string, PieceState>();
  for (const item of Array.isArray(config?.items) ? config.items : []) {
    if (!item || typeof item.id !== 'string' || !item.id.startsWith(ITEM_PREFIX) || item.shape !== 'glb') continue;
    const piece = OPTIONAL_PIECES.find(p => ITEM_PREFIX + p.id === item.id);
    if (!piece || item.glbUrl !== piece.model) continue;
    const x = Number(item.x) - STORAGE_OFFSET.x;
    const z = Number(item.z) - STORAGE_OFFSET.z;
    if (!Number.isFinite(x) || !Number.isFinite(z)) continue;
    let best = 0;
    piece.spots.forEach((s, i) => {
      if (Math.hypot(s.x - x, s.z - z) < Math.hypot(piece.spots[best].x - x, piece.spots[best].z - z)) best = i;
    });
    out.set(piece.id, { on: item.visible !== false, spot: best });
  }
  return out;
}

export function pieceItem(piece: FurniturePiece, state: PieceState): Office3DDiyItem {
  const s = piece.spots[Math.max(0, Math.min(piece.spots.length - 1, state.spot))];
  return {
    id: ITEM_PREFIX + piece.id,
    name: piece.label,
    shape: 'glb',
    glbUrl: piece.model,
    x: s.x + STORAGE_OFFSET.x,
    y: s.y,
    z: s.z + STORAGE_OFFSET.z,
    sx: 1,
    sy: 1,
    sz: 1,
    rotationY: s.rotationY,
    color: '#ffffff',
    material: 'matte',
    animation: 'none',
    visible: state.on,
  };
}

/** New config with one piece changed. Every other stored item and `avatarGlbUrl` are kept as they were. */
/**
 * withPiece, saying whether it wrote. A piece not stored yet is a new item: refused (config unchanged,
 * reason 'kernel') when the list already holds the KERNEL_MAX_ITEMS the kernel keeps (review round 3, N5).
 */
export function pieceResult(config: Office3DDiyConfig, pieceId: string, state: PieceState): PlaceResult {
  const piece = OPTIONAL_PIECES.find(p => p.id === pieceId);
  if (!piece) return { config, written: false };
  const items = Array.isArray(config.items) ? config.items : [];
  const next = pieceItem(piece, state);
  const at = items.findIndex(i => i?.id === next.id);
  if (at >= 0) return { config: { ...config, items: items.map((it, i) => (i === at ? next : it)) }, written: true };
  if (items.length >= KERNEL_MAX_ITEMS) return { config, written: false, reason: 'kernel' };
  return { config: { ...config, items: [...items, next] }, written: true };
}

export function withPiece(config: Office3DDiyConfig, pieceId: string, state: PieceState): Office3DDiyConfig {
  return pieceResult(config, pieceId, state).config;
}

export function withLighting(config: Office3DDiyConfig, lightingMode: Office3DLightingMode): Office3DDiyConfig {
  return { ...config, lightingMode };
}

/** A stored config read defensively: anything unexpected becomes the default, nothing is dropped. */
export function normalizeConfig(raw: unknown): Office3DDiyConfig {
  const obj = raw && typeof raw === 'object' ? (raw as Partial<Office3DDiyConfig>) : {};
  const lightingMode: Office3DLightingMode = obj.lightingMode === 'on' || obj.lightingMode === 'off' ? obj.lightingMode : 'auto';
  return { ...obj, lightingMode, items: Array.isArray(obj.items) ? obj.items : [] };
}

/**
 * Placements of the pieces that are switched on, in the room `plan` describes. A stored choice is
 * drawn at the anchor with the same index, whatever the size of the room.
 */
export function activePieces(arrangement: ReadonlyMap<string, PieceState>, plan: Pick<RoomPlan, 'anchors'>): Array<{ piece: FurniturePiece; at: Placement }> {
  const out: Array<{ piece: FurniturePiece; at: Placement }> = [];
  for (const piece of OPTIONAL_PIECES) {
    const s = arrangement.get(piece.id);
    if (!s?.on) continue;
    const anchor = plan.anchors[piece.anchors[Math.max(0, Math.min(piece.anchors.length - 1, s.spot))]];
    out.push({ piece, at: anchor });
  }
  return out;
}
