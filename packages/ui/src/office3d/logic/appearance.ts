// Appearance of a member in the 3D office: the registry of appearance keys (assetKey) and how the UI
// draws each one, the default look picked from the member id, and how a world profile from the kernel
// (which may be missing, partial or name keys this build does not know) becomes the final look.
//
// Seven places make up a look: the base character (WorldMemberProfile.characterKey, a catalog item of
// category 'character') and six equipment slots: top colour, bottom colour, headwear, face (glasses, a
// mask, a blush), something held in the hand and a desk ornament. The kernel stores keys as opaque strings; only this file gives them a meaning. A key
// the registry does not know falls back to the default for its place, never an error, so a catalog that
// is newer than the UI still renders. Pure (no three, no React); covered by test/office3d/appearance.test.ts.
import type { ApparelSlot, EquippedItem, WorldCatalogItem, WorldMemberProfile } from '@agent-office/shared';
import { isMemberAid } from '@agent-office/shared/world';
import type { ACCESSORY_MODELS } from './furniture.ts';
import {
  SEASON_BOTTOMS, SEASON_FACEWEAR, SEASON_HANDHELD, SEASON_HEADWEAR, SEASON_ORNAMENTS, SEASON_TOPS,
  type SeasonFaceShape, type SeasonHandShape, type SeasonHeadShape, type SeasonOrnamentShape,
} from './seasonLooks.ts';
import { CHARACTER_MODELS, FIRST_CHARACTERS, assignCharacterModels, stableHash, type CharacterModel } from './profile.ts';

/** The five equipment slots, in the order of ApparelSlot (packages/shared/src/world.ts). */
export const SLOTS = ['top', 'bottom', 'head', 'face', 'desk'] as const satisfies readonly ApparelSlot[];
// Fails to compile when shared adds a slot this list lacks.
const SLOTS_COVER_ALL: Record<ApparelSlot, true> = { top: true, bottom: true, head: true, face: true, desk: true };
void SLOTS_COVER_ALL;

/** The slots a look reads: the apparel slots and the hand (an EquipmentSlot that is not an ApparelSlot). */
export type LookSlot = ApparelSlot | 'hand';
export const LOOK_SLOTS: readonly LookSlot[] = [...SLOTS, 'hand'];

/** A place in a look: the base character or one of the slots. */
export type LookPlace = 'character' | LookSlot;

/** `<a>.<b>.<c>`: lower-case letters, digits and '-', at most 64 characters. */
export const ASSET_KEY_PATTERN = /^[a-z0-9-]+\.[a-z0-9-]+\.[a-z0-9-]+$/;
export const ASSET_KEY_MAX = 64;

export function isAssetKey(key: unknown): key is string {
  return typeof key === 'string' && key.length <= ASSET_KEY_MAX && ASSET_KEY_PATTERN.test(key);
}

/** Procedural headwear and things on the face: built in scene/accessoryShapes.ts, worn on the head bone. */
export type HeadShape = 'cap' | 'beanie' | 'headphones' | 'party-hat' | 'bucket-hat' | 'beret' | 'flower-crown' | 'cat-ears'
  | 'bunny-ears' | 'chef-hat' | 'santa-hat' | 'pumpkin-hat' | 'crown' | SeasonHeadShape;
export type FaceShape = 'glasses-round' | 'glasses-square' | 'glasses-heart' | 'monocle' | 'face-mask' | 'cat-muzzle' | 'blush' | 'freckles' | SeasonFaceShape;
export type WearableShape = HeadShape | FaceShape;
/** How dark a character's skin is; decides the colour of what is painted straight onto it. */
export type SkinTone = 'light' | 'tan' | 'dark';
/** Procedural things held in the right hand (put on the desk while sitting at it). */
export type HandShape = 'mug' | 'thermos' | 'bubble-tea' | 'tablet' | 'notebook' | 'book' | 'fan' | 'balloon' | SeasonHandShape;
/** The models of the character pack worn on the face (logic/furniture.ts allow-lists them). */
export type AccessoryModel = (typeof ACCESSORY_MODELS)[number];
/** Procedural desk ornaments: built in scene/accessoryShapes.ts, stood on a desk at a place the layout gives. */
export type OrnamentShape = 'cactus' | 'trophy' | 'duck' | 'cup-100' | SeasonOrnamentShape;

/** Patterns woven into tops and bottoms, drawn by the outfit shader (scene/palette.ts). */
export type ClothPattern = 'stripe' | 'dot' | 'plaid' | 'gradient';
/** What one region of an outfit is made of: a colour, a pattern, and the pattern's second colour (the lower end of a gradient; the strings of a hoodie). */
export interface Cloth {
  color: string;
  pattern?: ClothPattern;
  accent?: string;
}

export type AppearanceEntry =
  | { key: string; place: 'character'; label: string; kind: 'model'; model: CharacterModel }
  | { key: string; place: 'top' | 'bottom'; label: string; kind: 'palette'; color: string; pattern?: ClothPattern; accent?: string; cut?: 'hoodie' }
  | { key: string; place: 'head' | 'face'; label: string; kind: 'procedural'; shape: WearableShape; color: string; accent: string }
  | { key: string; place: 'face'; label: string; kind: 'accessory-model'; model: AccessoryModel; color: string; accent: string }
  | { key: string; place: 'hand'; label: string; kind: 'procedural'; shape: HandShape; color: string; accent: string }
  | { key: string; place: 'desk'; label: string; kind: 'procedural'; shape: OrnamentShape; color: string };

/**
 * Prefix of the character keys. Character models are free catalog items of category 'character'
 * whose assetKey is `character.<file name>.default` (ruling 22: `<category>.<item>.<variant>`).
 */
export const CHARACTER_KEY_PREFIX = 'character.';
/** Variant of every character key: the models come in one look each. */
export const CHARACTER_KEY_VARIANT = 'default';

const CHARACTER_LABELS: Record<string, string> = {
  'female-a': '女生 A', 'female-b': '女生 B', 'female-c': '女生 C', 'female-d': '女生 D',
  'male-a': '男生 A', 'male-b': '男生 B', 'male-c': '男生 C', 'male-d': '男生 D',
  'female-e': '女生 E', 'female-f': '女生 F', 'male-e': '男生 E', 'male-f': '男生 F', 'male-g': '男生 G',
  worker: '工程师傅', robot: '小机器人', alien: '外星朋友',
};

/** Skin of the characters, by file name; everybody else is light. */
const SKIN: Readonly<Record<string, SkinTone>> = {
  'female-a': 'dark', 'male-a': 'dark', 'female-c': 'tan', 'male-f': 'tan', worker: 'dark', alien: 'dark',
};

export function skinToneOf(model: string): SkinTone {
  return SKIN[model.slice(model.lastIndexOf('/') + 1).replace(/^character-|\.glb$/g, '')] ?? 'light';
}

/** Character key of a model path, e.g. /models/characters/character-female-a.glb → character.female-a.default. */
export function characterKeyOf(model: CharacterModel): string {
  const name = model.slice(model.lastIndexOf('/') + 1).replace(/^character-/, '').replace(/\.glb$/, '');
  return CHARACTER_KEY_PREFIX + name + '.' + CHARACTER_KEY_VARIANT;
}

/** Top colours (12), in the order defaults are picked from. */
export const TOP_COLORS: ReadonlyArray<[variant: string, label: string, hex: string]> = [
  ['red', '红色上衣', '#d9534f'], ['orange', '橙色上衣', '#ee8a3c'], ['yellow', '黄色上衣', '#efc54a'],
  ['green', '绿色上衣', '#58ad68'], ['teal', '青色上衣', '#2fa197'], ['sky', '天蓝上衣', '#6cb6e4'],
  ['blue', '蓝色上衣', '#4a76cf'], ['indigo', '靛蓝上衣', '#5b5bb6'], ['purple', '紫色上衣', '#9a6ad4'],
  ['pink', '粉色上衣', '#e98db3'], ['white', '白色上衣', '#e9ecf2'], ['charcoal', '炭灰上衣', '#4b505c'],
];

/** Bottom colours (8), in the order defaults are picked from. */
export const BOTTOM_COLORS: ReadonlyArray<[variant: string, label: string, hex: string]> = [
  ['navy', '藏青下装', '#34406b'], ['denim', '牛仔蓝下装', '#4d6fa8'], ['black', '黑色下装', '#2f3136'],
  ['grey', '灰色下装', '#7a808c'], ['khaki', '卡其下装', '#c2a878'], ['brown', '棕色下装', '#7b5a43'],
  ['olive', '橄榄绿下装', '#6b7a46'], ['burgundy', '酒红下装', '#7d3a4a'],
];

type Patterned = readonly [variant: string, label: string, pattern: ClothPattern, color: string, accent: string];

/** Patterned tops: four patterns in three colours each. Never picked as a default. */
export const TOP_PATTERNS: readonly Patterned[] = [
  ['stripe.navy', '海军条纹上衣', 'stripe', '#f3efe6', '#35528f'], ['stripe.red', '红白条纹上衣', 'stripe', '#f6efe4', '#d9534f'],
  ['stripe.honey', '蜜蜂条纹上衣', 'stripe', '#f2c247', '#4a3d36'],
  ['dot.pink', '粉色波点上衣', 'dot', '#ec8bb0', '#fff8f0'], ['dot.navy', '藏青波点上衣', 'dot', '#3b4f8c', '#f6ecd6'],
  ['dot.lemon', '柠檬波点上衣', 'dot', '#f7de78', '#ec7a4f'],
  ['plaid.red', '红色格子上衣', 'plaid', '#d4504c', '#3a2a33'], ['plaid.green', '绿色格子上衣', 'plaid', '#5b9a6c', '#f2e6c2'],
  ['plaid.blue', '蓝色格子上衣', 'plaid', '#6596d8', '#f5f1e8'],
  ['gradient.sunset', '落日渐变上衣', 'gradient', '#ffc061', '#e0507f'], ['gradient.ocean', '海洋渐变上衣', 'gradient', '#8fe0e4', '#3a5cc0'],
  ['gradient.aurora', '极光渐变上衣', 'gradient', '#93e6b4', '#8a68d8'],
];

/** Patterned bottoms, one of each pattern. Never picked as a default. */
export const BOTTOM_PATTERNS: readonly Patterned[] = [
  ['stripe.navy', '藏青条纹下装', 'stripe', '#3c4a78', '#dfe4ef'], ['dot.berry', '莓果波点下装', 'dot', '#8c4562', '#f8e6ea'],
  ['plaid.khaki', '卡其格子下装', 'plaid', '#c9ae7c', '#6b4a34'], ['gradient.denim', '水洗渐变下装', 'gradient', '#9cc0ea', '#33508c'],
];

/** Hoodies: the hood, the pocket and the strings are a shape of their own (scene/hoodie.ts), the sleeves are painted. */
export const HOODIES: ReadonlyArray<[variant: string, label: string, hex: string, strings: string]> = [
  ['blue', '蓝色卫衣', '#4a76cf', '#f4f1ea'], ['oat', '燕麦色卫衣', '#d9c6a5', '#8a6b4c'],
  ['pink', '粉色卫衣', '#ee9dbb', '#fffaf5'], ['forest', '森林绿卫衣', '#4f8a68', '#f2d9a0'],
];

type Worn<S> = readonly [key: string, label: string, shape: S, color: string, accent: string];

/** Headwear: key without its place, label, shape, colour and second colour. */
const HEADWEAR: readonly Worn<HeadShape>[] = [
  ['cap.blue', '蓝色棒球帽', 'cap', '#3f6fd1', '#2b4f9e'], ['cap.red', '红色棒球帽', 'cap', '#d9534f', '#fbf4e6'],
  ['cap.mint', '薄荷绿棒球帽', 'cap', '#74cfae', '#f6fbf7'], ['cap.black', '黑色棒球帽', 'cap', '#33363d', '#f2b63c'],
  ['beanie.red', '红色毛线帽', 'beanie', '#d9534f', '#b93f3e'], ['beanie.mustard', '姜黄毛线帽', 'beanie', '#e6ae3c', '#c98f24'],
  ['beanie.navy', '藏青毛线帽', 'beanie', '#3f5590', '#e8e4da'], ['beanie.lilac', '香芋紫毛线帽', 'beanie', '#b79ae0', '#f3ecfb'],
  ['headphones.black', '黑色耳机', 'headphones', '#2f3238', '#d9534f'], ['headphones.white', '白色耳机', 'headphones', '#eef0f4', '#6cb6e4'],
  ['headphones.pink', '粉色耳机', 'headphones', '#f49ab8', '#fff1f5'],
  ['party-hat.yellow', '黄色派对帽', 'party-hat', '#f2c84b', '#e2533f'], ['party-hat.rainbow', '蓝粉派对帽', 'party-hat', '#58b7e6', '#f58fb4'],
  ['bucket-hat.sand', '米色渔夫帽', 'bucket-hat', '#dcc59a', '#8a6b45'], ['beret.wine', '酒红贝雷帽', 'beret', '#a83a4c', '#7c2836'],
  ['flower-crown.spring', '春日花环', 'flower-crown', '#f58fb4', '#ffb25c'], ['cat-ears.black', '猫耳发箍', 'cat-ears', '#3a3a44', '#ff9fb6'],
  ['bunny-ears.white', '兔耳发箍', 'bunny-ears', '#fdfaf6', '#ffb3c6'], ['chef-hat.white', '厨师帽', 'chef-hat', '#ffffff', '#e2533f'],
  ['santa-hat.red', '圣诞帽', 'santa-hat', '#d8403f', '#ffffff'], ['pumpkin-hat.orange', '南瓜帽', 'pumpkin-hat', '#ee8a35', '#5f7d3c'],
  ['crown.jewel', '宝石皇冠', 'crown', '#f0bb3a', '#a5324e'],
];

/** Things on the face, drawn by code. */
const FACEWEAR: readonly Worn<FaceShape>[] = [
  ['glasses.round', '圆框眼镜', 'glasses-round', '#3a3027', '#3a3027'], ['glasses.round-gold', '金色圆框眼镜', 'glasses-round', '#d9a33a', '#d9a33a'],
  ['glasses.round-rose', '玫红圆框眼镜', 'glasses-round', '#d8527c', '#d8527c'],
  ['glasses.square', '方框眼镜', 'glasses-square', '#1f2228', '#1f2228'], ['glasses.square-blue', '蓝色方框眼镜', 'glasses-square', '#3f74d6', '#3f74d6'],
  ['glasses.square-tortoise', '玳瑁方框眼镜', 'glasses-square', '#9c5a2a', '#9c5a2a'],
  ['glasses.heart', '爱心眼镜', 'glasses-heart', '#e8436f', '#ff9dbb'], ['monocle.gold', '单片眼镜', 'monocle', '#dba638', '#fff0c2'],
  ['mask.blue', '口罩', 'face-mask', '#a9d6ee', '#ffffff'], ['cat-muzzle.cream', '小猫口鼻贴', 'cat-muzzle', '#fff4e2', '#f58fa6'],
  ['blush.pink', '腮红贴', 'blush', '#ff8fa3', '#ff7088'], ['freckles.brown', '雀斑贴', 'freckles', '#a5562f', '#a5562f'],
];

/** Things held in the hand. */
const HANDHELD: readonly Worn<HandShape>[] = [
  ['mug.coffee', '咖啡杯', 'mug', '#f6efe2', '#e2533f'], ['thermos.green', '保温杯', 'thermos', '#4f9a86', '#e8e4da'],
  ['bubble-tea.milk', '奶茶', 'bubble-tea', '#e3bd8f', '#f27d9b'], ['tablet.silver', '平板', 'tablet', '#c9d0dc', '#5b8def'],
  ['notebook.teal', '笔记本', 'notebook', '#3da08f', '#f2b63c'], ['book.red', '书', 'book', '#c8504a', '#f2c84b'],
  ['fan.sky', '手持小风扇', 'fan', '#7cc4ea', '#f58fb4'], ['balloon.red', '气球', 'balloon', '#f0524f', '#f2c84b'],
];

function buildRegistry(): Record<string, AppearanceEntry> {
  const entries: AppearanceEntry[] = [
    ...CHARACTER_MODELS.map((model): AppearanceEntry => {
      const key = characterKeyOf(model);
      return { key, place: 'character', label: CHARACTER_LABELS[key.split('.')[1]] ?? key, kind: 'model', model };
    }),
    ...TOP_COLORS.map(([v, label, color]): AppearanceEntry => ({ key: `top.shirt.${v}`, place: 'top', label, kind: 'palette', color })),
    ...TOP_PATTERNS.map(([v, label, pattern, color, accent]): AppearanceEntry => ({ key: `top.${v}`, place: 'top', label, kind: 'palette', color, pattern, accent })),
    ...HOODIES.map(([v, label, color, accent]): AppearanceEntry => ({ key: `top.hoodie.${v}`, place: 'top', label, kind: 'palette', color, accent, cut: 'hoodie' })),
    ...BOTTOM_COLORS.map(([v, label, color]): AppearanceEntry => ({ key: `bottom.pants.${v}`, place: 'bottom', label, kind: 'palette', color })),
    ...BOTTOM_PATTERNS.map(([v, label, pattern, color, accent]): AppearanceEntry => ({ key: `bottom.${v}`, place: 'bottom', label, kind: 'palette', color, pattern, accent })),
    ...HEADWEAR.map(([k, label, shape, color, accent]): AppearanceEntry => ({ key: `head.${k}`, place: 'head', label, kind: 'procedural', shape, color, accent })),
    ...FACEWEAR.map(([k, label, shape, color, accent]): AppearanceEntry => ({ key: `face.${k}`, place: 'face', label, kind: 'procedural', shape, color, accent })),
    { key: 'face.sunglasses.black', place: 'face', label: '墨镜', kind: 'accessory-model', model: '/models/characters/aid-sunglasses.glb', color: '#22252c', accent: '#3c4a63' },
    ...HANDHELD.map(([k, label, shape, color, accent]): AppearanceEntry => ({ key: `hand.${k}`, place: 'hand', label, kind: 'procedural', shape, color, accent })),
    { key: 'desk.cactus.green', place: 'desk', label: '小仙人掌', kind: 'procedural', shape: 'cactus', color: '#4f9a5a' },
    { key: 'desk.trophy.gold', place: 'desk', label: '金色奖杯', kind: 'procedural', shape: 'trophy', color: '#e2b23c' },
    { key: 'desk.trophy.hundred', place: 'desk', label: '百单奖杯', kind: 'procedural', shape: 'cup-100', color: '#e8b93a' },
    { key: 'desk.duck.yellow', place: 'desk', label: '小黄鸭', kind: 'procedural', shape: 'duck', color: '#f5d142' },
    // Of a time of the year (logic/seasonLooks.ts).
    ...SEASON_TOPS.map(([v, label, color]): AppearanceEntry => ({ key: `top.shirt.${v}`, place: 'top', label, kind: 'palette', color })),
    ...SEASON_BOTTOMS.map(([v, label, color]): AppearanceEntry => ({ key: `bottom.pants.${v}`, place: 'bottom', label, kind: 'palette', color })),
    ...SEASON_HEADWEAR.map(([k, label, shape, color, accent]): AppearanceEntry => ({ key: `head.${k}`, place: 'head', label, kind: 'procedural', shape, color, accent })),
    ...SEASON_FACEWEAR.map(([k, label, shape, color, accent]): AppearanceEntry => ({ key: `face.${k}`, place: 'face', label, kind: 'procedural', shape, color, accent })),
    ...SEASON_HANDHELD.map(([k, label, shape, color, accent]): AppearanceEntry => ({ key: `hand.${k}`, place: 'hand', label, kind: 'procedural', shape, color, accent })),
    ...SEASON_ORNAMENTS.map(([k, label, shape, color]): AppearanceEntry => ({ key: `desk.${k}`, place: 'desk', label, kind: 'procedural', shape, color })),
  ];
  return Object.fromEntries(entries.map(e => [e.key, e]));
}

/** Every appearance key this build can draw. Catalog items carry these as assetKey. */
export const APPEARANCE_REGISTRY: Readonly<Record<string, AppearanceEntry>> = Object.freeze(buildRegistry());

/** The place a key belongs to by its first segment: `character` or one of the equipment slots. */
export function placeOfKey(key: string): LookPlace | null {
  if (!isAssetKey(key)) return null;
  const head = key.slice(0, key.indexOf('.'));
  if (head === 'character') return 'character';
  return (LOOK_SLOTS as readonly string[]).includes(head) ? (head as LookSlot) : null;
}

/** The registry entry of `key` when it exists and belongs to `place`; otherwise null. */
export function lookupAsset(key: string | null | undefined, place: LookPlace): AppearanceEntry | null {
  if (typeof key !== 'string' || !Object.prototype.hasOwnProperty.call(APPEARANCE_REGISTRY, key)) return null;
  const entry = APPEARANCE_REGISTRY[key];
  return entry.place === place ? entry : null;
}

/** The final look of one member: a registry key for each place, or null where nothing is worn. */
export interface Appearance {
  character: string;
  top: string;
  bottom: string;
  head: string | null;
  face: string | null;
  hand: string | null;
  /** null: the desk shows the things picked by deskProps(memberId) in logic/layout.ts. */
  desk: string | null;
}

/** Bits of the FNV-1a hash used by each place, so the places vary independently of each other. */
function pick<T>(list: readonly T[], hash: number, shift: number): T {
  return list[(hash >>> shift) % list.length];
}

/**
 * Default look of one member, from its id alone: the same on every machine and in every session.
 * The character is the one the id prefers (stableHash % FIRST_CHARACTERS), which is what assignCharacterModels gives a
 * member whose preferred model is free; use defaultAppearances for a whole team. Headwear, face, hand and
 * desk stay empty by default.
 */
export function defaultAppearance(agentId: string): Appearance {
  const h = stableHash(agentId);
  return {
    character: characterKeyOf(CHARACTER_MODELS[h % FIRST_CHARACTERS]),
    top: `top.shirt.${pick(TOP_COLORS, h, 8)[0]}`,
    bottom: `bottom.pants.${pick(BOTTOM_COLORS, h, 16)[0]}`,
    head: null,
    face: null,
    hand: null,
    desk: null,
  };
}

/**
 * Default looks of a team. The character of each member is exactly the one assignCharacterModels gives
 * over the same ids (two members on screen share a model only once all 16 are in use); the rest is
 * defaultAppearance(id).
 */
export function defaultAppearances(ids: readonly string[]): Map<string, Appearance> {
  const models = assignCharacterModels(ids);
  const out = new Map<string, Appearance>();
  for (const [id, model] of models) out.set(id, { ...defaultAppearance(id), character: characterKeyOf(model) });
  return out;
}

/** The part of a world profile that decides the look; extra fields are ignored. */
export interface LookProfile {
  characterKey: WorldMemberProfile['characterKey'];
  equipment: Partial<Record<LookSlot, EquippedItem>>;
}

export interface ResolveOptions {
  /** The default look to fill in from; defaultAppearance(agentId) when absent. */
  fallback?: Appearance;
  /**
   * characterKey is the id of a catalog item; with the catalog its assetKey is used. Without it (or
   * when the id is not in it) a characterKey that is itself a registry key is accepted.
   */
  catalog?: ReadonlyMap<string, Pick<WorldCatalogItem, 'id' | 'assetKey'>>;
  /** Called with each key the registry does not know (or that names another place); the default is used. */
  onUnknown?: (key: string, place: LookPlace) => void;
}

/**
 * The final look of a member from its world profile (possibly missing or partial): every place the
 * profile does not fill, or fills with a key this build does not know, takes the default.
 */
export function resolveAppearance(profile: LookProfile | undefined | null, agentId: string, options: ResolveOptions = {}): Appearance {
  const look: Appearance = { ...(options.fallback ?? defaultAppearance(agentId)) };
  if (!profile) return look;
  if (typeof profile.characterKey === 'string') {
    const key = options.catalog?.get(profile.characterKey)?.assetKey ?? profile.characterKey;
    if (lookupAsset(key, 'character')) look.character = key;
    else options.onUnknown?.(key, 'character');
  }
  const equipment = profile.equipment && typeof profile.equipment === 'object' ? profile.equipment : {};
  for (const slot of LOOK_SLOTS) {
    const item = equipment[slot];
    if (!item) continue;
    const key = typeof item.assetKey === 'string' ? item.assetKey : '';
    if (lookupAsset(key, slot)) look[slot] = key;
    else options.onUnknown?.(key, slot);
  }
  return look;
}

/** Looks of a team: defaults over all `ids` (see defaultAppearances), then each member's profile on top. */
export function resolveAppearances(
  ids: readonly string[],
  profiles: ReadonlyMap<string, LookProfile>,
  options: Omit<ResolveOptions, 'fallback'> = {},
): Map<string, Appearance> {
  const defaults = defaultAppearances(ids);
  const out = new Map<string, Appearance>();
  for (const [id, fallback] of defaults) out.set(id, resolveAppearance(profiles.get(id), id, { ...options, fallback }));
  return out;
}

/** The model file of a resolved look (falls back to the id's preferred model if the key is somehow unknown). */
export function characterModelOf(look: Appearance, agentId: string): CharacterModel {
  const entry = lookupAsset(look.character, 'character');
  return entry?.kind === 'model' ? entry.model : CHARACTER_MODELS[stableHash(agentId) % FIRST_CHARACTERS];
}

/** Colour (#rrggbb) of a top or bottom key; null when the key is not a colour of that slot. */
export function paletteColor(key: string | null, slot: 'top' | 'bottom'): string | null {
  const entry = lookupAsset(key, slot);
  return entry?.kind === 'palette' ? entry.color : null;
}

/** What a top or bottom key is made of; null when the key is not cloth of that slot. */
export function clothOf(key: string | null, slot: 'top' | 'bottom'): Cloth | null {
  const entry = lookupAsset(key, slot);
  if (entry?.kind !== 'palette') return null;
  return { color: entry.color, ...(entry.pattern ? { pattern: entry.pattern } : {}), ...(entry.accent ? { accent: entry.accent } : {}) };
}

// ---- Test and demo data -------------------------------------------------------------------------

type DemoProfile = Omit<WorldMemberProfile, 'equipment'> & LookProfile;

/**
 * Test and demo only: looks set on `window.__AO_OFFICE3D_LOOKS__` before the view opens (the same kind
 * of page global as `__AO_OFFICE3D_TEAM__`). Accepts an array of
 * `{ agentId, characterKey?, aid?, equipment?: { <slot>: assetKey | { assetKey } } }`; anything else is
 * ignored. Nothing is stored or sent; without the global this returns null.
 */
export function looksOverride(globalObject: unknown): DemoProfile[] | null {
  const raw = (globalObject as { __AO_OFFICE3D_LOOKS__?: unknown } | undefined)?.__AO_OFFICE3D_LOOKS__;
  if (!Array.isArray(raw)) return null;
  const out: DemoProfile[] = [];
  for (const row of raw.slice(0, 64)) {
    if (!row || typeof row !== 'object') continue;
    const r = row as Record<string, unknown>;
    if (typeof r.agentId !== 'string' || !r.agentId) continue;
    const equipment: LookProfile['equipment'] = {};
    const eq = r.equipment && typeof r.equipment === 'object' ? (r.equipment as Record<string, unknown>) : {};
    for (const slot of LOOK_SLOTS) {
      const v = eq[slot];
      const assetKey = typeof v === 'string' ? v : v && typeof v === 'object' && typeof (v as { assetKey?: unknown }).assetKey === 'string'
        ? (v as { assetKey: string }).assetKey : null;
      if (assetKey) equipment[slot] = { ownedId: `demo-${r.agentId}-${slot}`, itemId: assetKey, assetKey };
    }
    out.push({
      agentId: r.agentId, displayName: null, characterKey: typeof r.characterKey === 'string' ? r.characterKey : null,
      tonePreset: 'default', toneText: '', catchphrase: '', equipment, revision: 0, updatedAt: null, known: true,
      ...(isMemberAid(r.aid) ? { aid: r.aid } : {}),
    });
  }
  return out;
}
