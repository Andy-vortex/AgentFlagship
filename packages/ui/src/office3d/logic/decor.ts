// Decor of the whole room (block U3): the registry of decor keys (assetKey) and what each one means, in four
// places: floor, wall, light and the view out of the windows. Pure (no three, no React, no canvas); the
// pictures are painted by scene/decorPaint.ts, the lamps are built by scene/decorParts.ts. Covered by
// test/office3d/decor.test.ts.
//
// Rules: a key this build does not know, or that belongs to another place, means "as built" for that place,
// never an error (a catalog newer than the UI still renders). Owning decor does not put it up: the room changes
// only with a choice (design 2.4), which the kernel keeps (`layout.decor`, hooks/useRoomDecor.ts). `officeDecorOf` is THE
// one place where the choice comes in.
import type { DecorSlot } from '@agent-office/shared/world';
import type { Office3DLightingMode } from '@agent-office/shared';
import { hexToRgb, luminance } from './contrast.ts';
import { mixHex, type LightState } from './lighting.ts';

export const DECOR_SLOTS = ['floor', 'wall', 'light', 'window'] as const satisfies readonly DecorSlot[];
// Fails to compile when shared adds a place this list lacks.
const SLOTS_COVER_ALL: Record<DecorSlot, true> = { floor: true, wall: true, light: true, window: true };
void SLOTS_COVER_ALL;

export type FloorPattern = 'planks' | 'carpet' | 'tiles' | 'checker' | 'herringbone' | 'terrazzo' | 'sand';
export type WallPattern = 'dots' | 'leaves' | 'clouds' | 'petals' | 'stripes' | 'brick' | 'panel' | 'chalk' | 'books' | 'plants' | 'snowflakes' | 'halloween';
export type LightFixture = 'none' | 'stars' | 'neon' | 'lanterns' | 'pendants';
/** Views of a time of the year (scene/seasonPaint.ts). */
export type SeasonWindowScene = 'fireworks' | 'full-moon' | 'blossom';
export type WindowScene = 'sky' | 'city' | 'sea' | 'forest' | 'rain' | 'snow' | 'stars' | SeasonWindowScene;

interface Entry<S extends DecorSlot> { key: string; slot: S; label: string }

export interface FloorDecor extends Entry<'floor'> {
  pattern: FloorPattern;
  /** The tones the floor is painted with, lightest first. */
  tones: readonly string[];
  /** Seams, grout or pile, a little darker than the tones. */
  line: string;
  roughness: number;
}

export interface WallDecor extends Entry<'wall'> {
  pattern: WallPattern;
  /** The main colour, then the colours of the pattern. */
  tones: readonly string[];
  /** Hue its main colour gets in the dark theme; without it the picture is only taken down (pink would turn brown). */
  night?: string;
}

export interface LightDecor extends Entry<'light'> {
  fixture: LightFixture;
  /** Colour of the lamps' light. */
  lamp: string;
  /** The soft light of the whole room is mixed this far towards `lamp`, 0..1. */
  wash: number;
  /** In automatic mode the lamps never go below this, so the choice shows by day too. */
  floor: number;
  /** Colours of the fixture's own shades and bulbs. */
  tones: readonly string[];
}

export interface WindowDecor extends Entry<'window'> {
  scene: WindowScene;
  /** What falls outside, drawn as one batch of points. */
  falling: null | 'rain' | 'snow';
}

export type DecorEntry = FloorDecor | WallDecor | LightDecor | WindowDecor;

const FLOORS: readonly FloorDecor[] = [
  { key: 'decor.floor-wood.oak', slot: 'floor', label: '原木地板', pattern: 'planks', tones: ['#e6bf8c', '#dcb27c', '#d2a56e'], line: '#b98a56', roughness: 0.8 },
  { key: 'decor.floor-wood.ash', slot: 'floor', label: '浅灰木地板', pattern: 'planks', tones: ['#dcd9d3', '#d0ccc5', '#c5c1ba'], line: '#a9a49c', roughness: 0.8 },
  { key: 'decor.floor-herringbone.honey', slot: 'floor', label: '人字拼地板', pattern: 'herringbone', tones: ['#e8c594', '#dcb380', '#cfa26d'], line: '#ad8150', roughness: 0.75 },
  { key: 'decor.floor-tile.white', slot: 'floor', label: '白色瓷砖', pattern: 'tiles', tones: ['#f6f5f1', '#efeeea', '#e9eceb'], line: '#cfd3d2', roughness: 0.45 },
  { key: 'decor.floor-checker.mono', slot: 'floor', label: '黑白格地板', pattern: 'checker', tones: ['#f3efe8', '#4a4b55'], line: '#8f8e92', roughness: 0.5 },
  { key: 'decor.floor-terrazzo.cream', slot: 'floor', label: '水磨石地板', pattern: 'terrazzo', tones: ['#f2ebe0', '#e8a598', '#8fb7a3', '#7f97b8', '#e6c178', '#b7aaa0'], line: '#ddd3c5', roughness: 0.5 },
  { key: 'decor.floor-carpet.slate', slot: 'floor', label: '灰蓝地毯', pattern: 'carpet', tones: ['#a9bacb', '#9fb1c4', '#b4c3d2'], line: '#8ea2b7', roughness: 1 },
  { key: 'decor.floor-carpet.grass', slot: 'floor', label: '草绿地毯', pattern: 'carpet', tones: ['#a8cf8e', '#9cc681', '#b6d99c'], line: '#85b26b', roughness: 1 },
  // Block SW-E, here and at the end of each list: of a time of the year.
  { key: 'decor.floor-sand.beach', slot: 'floor', label: '沙滩地板', pattern: 'sand', tones: ['#f3dfb4', '#ecd3a2', '#e3c58e'], line: '#c9a870', roughness: 1 },
];

const WALLS: readonly WallDecor[] = [
  { key: 'decor.wall-paint.cream', slot: 'wall', label: '奶油色墙面', pattern: 'dots', tones: ['#fbeed3', '#fffaf0', '#f3dcb2'], night: '#7d6a62' },
  { key: 'decor.wall-paint.mint', slot: 'wall', label: '薄荷绿墙面', pattern: 'leaves', tones: ['#c9ead9', '#f3fbf6', '#a3d6bd'] },
  { key: 'decor.wall-paint.sky', slot: 'wall', label: '天蓝墙面', pattern: 'clouds', tones: ['#bfe0f5', '#ffffff', '#a4cfec'] },
  { key: 'decor.wall-paint.sakura', slot: 'wall', label: '樱花粉墙面', pattern: 'petals', tones: ['#fbd9e2', '#fff5f7', '#f2a9bf'], night: '#8c5f9a' },
  { key: 'decor.wall-paint.fog', slot: 'wall', label: '雾灰墙面', pattern: 'stripes', tones: ['#d5dae1', '#e4e8ed', '#c0c7d1'] },
  { key: 'decor.wall-brick.red', slot: 'wall', label: '红砖墙', pattern: 'brick', tones: ['#c9745a', '#d68368', '#bb654d', '#dd937a'] },
  { key: 'decor.wall-panel.walnut', slot: 'wall', label: '胡桃木墙板', pattern: 'panel', tones: ['#9a6b48', '#a87955', '#87593a'] },
  { key: 'decor.wall-chalkboard.green', slot: 'wall', label: '黑板墙', pattern: 'chalk', tones: ['#3f6456', '#f4f1e6', '#f6c9d3', '#f7e19a', '#a9d8ef'] },
  { key: 'decor.wall-bookshelf.oak', slot: 'wall', label: '书墙', pattern: 'books', tones: ['#b98a5e', '#d8ab7a', '#8a6343'] },
  { key: 'decor.wall-plants.ivy', slot: 'wall', label: '绿植墙', pattern: 'plants', tones: ['#4f8a55', '#6fae6a', '#95c97f', '#3c6f47'] },
  { key: 'decor.wall-snowflake.blue', slot: 'wall', label: '雪花墙面', pattern: 'snowflakes', tones: ['#b9d3ec', '#f7fbff', '#8fb4d8'] },
  { key: 'decor.wall-halloween.lavender', slot: 'wall', label: '万圣夜墙面', pattern: 'halloween', tones: ['#c9b8e6', '#faf6ff', '#8d74bd', '#54407f', '#f2913a', '#ffe08a'] },
];

const LIGHTS: readonly LightDecor[] = [
  { key: 'decor.light-ambient.warm', slot: 'light', label: '暖光照明', fixture: 'none', lamp: '#ffb765', wash: 0.42, floor: 0.45, tones: [] },
  { key: 'decor.light-ambient.cool', slot: 'light', label: '冷白照明', fixture: 'none', lamp: '#cfe3ff', wash: 0.5, floor: 0.45, tones: [] },
  { key: 'decor.light-string.star', slot: 'light', label: '星星串灯', fixture: 'stars', lamp: '#ffd08a', wash: 0.1, floor: 0.5, tones: ['#ffd667', '#ff9fb2', '#8fdcc0', '#93c8f6'] },
  { key: 'decor.light-neon.edge', slot: 'light', label: '霓虹灯边', fixture: 'neon', lamp: '#f7a6e6', wash: 0.12, floor: 0.6, tones: ['#ff6fb5', '#57d5f2', '#a98bff'] },
  { key: 'decor.light-lantern.paper', slot: 'light', label: '纸灯笼', fixture: 'lanterns', lamp: '#ffc07a', wash: 0.12, floor: 0.5, tones: ['#ff8d6b', '#ffc56b', '#fff0cf', '#ff9fae'] },
  { key: 'decor.light-pendant.group', slot: 'light', label: '吊灯组', fixture: 'pendants', lamp: '#ffd29a', wash: 0.08, floor: 0.55, tones: ['#f4a58a', '#8fc7b4', '#f3cf73', '#93b4dc'] },
  { key: 'decor.light-lantern.new-year', slot: 'light', label: '新春红灯笼', fixture: 'lanterns', lamp: '#ff9f6b', wash: 0.16, floor: 0.6, tones: ['#e0402f', '#f3c14f', '#d2352f', '#ef5a3c'] },
  { key: 'decor.light-string.christmas', slot: 'light', label: '圣诞彩灯', fixture: 'stars', lamp: '#ffd9a0', wash: 0.1, floor: 0.6, tones: ['#ef4f45', '#4fbf74', '#ffd34d', '#fff6df'] },
];

const WINDOWS: readonly WindowDecor[] = [
  { key: 'decor.window-view.city', slot: 'window', label: '城市晴天', scene: 'city', falling: null },
  { key: 'decor.window-view.sea', slot: 'window', label: '海边', scene: 'sea', falling: null },
  { key: 'decor.window-view.forest', slot: 'window', label: '森林', scene: 'forest', falling: null },
  { key: 'decor.window-view.rain', slot: 'window', label: '雨天', scene: 'rain', falling: 'rain' },
  { key: 'decor.window-view.snow', slot: 'window', label: '雪景', scene: 'snow', falling: 'snow' },
  { key: 'decor.window-view.stars', slot: 'window', label: '星空', scene: 'stars', falling: null },
  { key: 'decor.window-view.fireworks', slot: 'window', label: '烟花夜', scene: 'fireworks', falling: null },
  { key: 'decor.window-view.full-moon', slot: 'window', label: '中秋满月', scene: 'full-moon', falling: null },
  { key: 'decor.window-view.blossom', slot: 'window', label: '樱花窗景', scene: 'blossom', falling: null },
];

/** Every decor key this build can draw, by key. Catalog items of category 'decor' carry these as assetKey. */
export const DECOR_REGISTRY: Readonly<Record<string, DecorEntry>> = Object.freeze(Object.fromEntries(
  [...FLOORS, ...WALLS, ...LIGHTS, ...WINDOWS].map(e => [e.key, Object.freeze(e)]),
));

/** The entry of `key` when this build knows it and it belongs to `slot`; otherwise null (as built). */
export function lookupDecor<S extends DecorSlot>(key: unknown, slot: S): Extract<DecorEntry, { slot: S }> | null {
  if (typeof key !== 'string' || !Object.prototype.hasOwnProperty.call(DECOR_REGISTRY, key)) return null;
  const entry = DECOR_REGISTRY[key];
  return entry.slot === slot ? (entry as Extract<DecorEntry, { slot: S }>) : null;
}

/** What is put up in the room; null in a place = as built. */
export interface OfficeDecor {
  floor: FloorDecor | null;
  wall: WallDecor | null;
  light: LightDecor | null;
  window: WindowDecor | null;
}

/** The room as built: nothing put up. */
export const DEFAULT_DECOR: Readonly<OfficeDecor> = Object.freeze({ floor: null, wall: null, light: null, window: null });

/** One decor key (assetKey) per place, from wherever the choice is kept; anything else in it is ignored. */
export type DecorChoice = Partial<Record<DecorSlot, unknown>>;

/**
 * THE one place that turns a choice into the room's decor: the keys of the kernel's `layout.decor`
 * (hooks/useRoomDecor.ts) come in here and nowhere else. Nothing chosen: DEFAULT_DECOR itself.
 */
export function officeDecorOf(choice: DecorChoice | null | undefined): OfficeDecor {
  if (!choice || typeof choice !== 'object') return DEFAULT_DECOR;
  const decor: OfficeDecor = {
    floor: lookupDecor(choice.floor, 'floor'), wall: lookupDecor(choice.wall, 'wall'),
    light: lookupDecor(choice.light, 'light'), window: lookupDecor(choice.window, 'window'),
  };
  return DECOR_SLOTS.some(s => decor[s]) ? decor : DEFAULT_DECOR;
}

/**
 * Test-only page switch, like __AO_OFFICE3D_LEVEL__: `{ floor?, wall?, light?, window? }` with decor keys on
 * window.__AO_OFFICE3D_DECOR__, else null. Only the page's own code can set it; it is never stored or sent.
 */
export function decorOverride(globalObject: unknown): DecorChoice | null {
  const v = (globalObject as { __AO_OFFICE3D_DECOR__?: unknown } | undefined)?.__AO_OFFICE3D_DECOR__;
  return v && typeof v === 'object' && !Array.isArray(v) ? (v as DecorChoice) : null;
}

// ---- Dark theme ---------------------------------------------------------------------------------------

/** Mean relative luminance of a floor in the dark theme (the floor as built has 0.021): clothes keep a contrast of 1.8. */
export const DARK_FLOOR_LUMINANCE = 0.0215;
/** No part of a dark floor is lighter than this. */
export const DARK_FLOOR_MAX = 0.045;
/** Relative luminance the main colour of a wall comes down to in the dark theme. */
export const DARK_WALL_LUMINANCE = 0.13;

const toLinear = (c: number) => (c <= 0.04045 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4));
const toSrgb = (l: number) => (l <= 0.0031308 ? l * 12.92 : 1.055 * Math.pow(l, 1 / 2.4) - 0.055);
const hex2 = (v: number) => Math.min(255, Math.max(0, Math.round(v * 255))).toString(16).padStart(2, '0');
const lum = (hex: string) => luminance(hexToRgb(hex));

/** The same hue at another relative luminance. */
function atLuminance(hex: string, target: number): string {
  const k = target / Math.max(1e-4, lum(hex));
  return '#' + hexToRgb(hex).map(c => hex2(toSrgb(Math.min(1, toLinear(c / 255) * k)))).join('');
}

/** The colours a floor is painted with. */
export interface FloorShades {
  tones: readonly string[];
  line: string;
  /** Glints on tiles, and the small diamond where they meet. */
  shine: string;
  accent: string;
  /** Half the gap between two tiles, in pixels of the picture. */
  seam: number;
}

/**
 * No floor is glossier than this in the dark theme. Pale tiles are painted as dark as any other floor there, but as smooth as by day they
 * show the lamps by night, and black clothes with their edge of light do not part from that light: 2.0 at the least, and no more
 * with the floor painted black. At 0.55 it is 2.9, from 0.6 on more than 3 (scripts/verify-office3d-outline.py).
 */
export const DARK_FLOOR_ROUGHNESS = 0.6;

/** How rough a floor is (null: as built) per theme: its own by day. */
export function floorRoughness(decor: FloorDecor | null, theme: 'light' | 'dark'): number {
  const own = decor?.roughness ?? 0.85;
  return theme === 'dark' ? Math.max(DARK_FLOOR_ROUGHNESS, own) : own;
}

const FLOOR_SHINE = '#ffffff';
const FLOOR_ACCENT = '#b9ccd6';

/** The tones that cover the floor, side by side in about equal parts (terrazzo: the ground, without its chips). */
export function floorGround(decor: FloorDecor, shades: Pick<FloorShades, 'tones'>): readonly string[] {
  return decor.pattern === 'terrazzo' ? shades.tones.slice(0, 1) : shades.tones;
}

/**
 * Colours of a floor per theme. Light: its own. Dark: all of it comes down to DARK_FLOOR_LUMINANCE on average, with
 * the small differences between boards or tiles drawn wider, so the pattern still shows in the dark.
 */
export function floorShades(decor: FloorDecor, theme: 'light' | 'dark'): FloorShades {
  if (theme === 'light') return { tones: decor.tones, line: decor.line, shine: FLOOR_SHINE, accent: FLOOR_ACCENT, seam: 2 };
  const ground = floorGround(decor, decor).map(lum);
  const mean = ground.reduce((a, c) => a + c, 0) / ground.length;
  const wider = decor.pattern === 'checker' ? 1 : decor.pattern === 'tiles' ? 16 : decor.pattern === 'carpet' ? 9 : 4;
  const share = (l: number) => Math.pow(l / mean, wider);
  const norm = ground.reduce((a, l) => a + share(l), 0) / ground.length;
  const dark = (l: number) => Math.min(DARK_FLOOR_MAX, (DARK_FLOOR_LUMINANCE * share(l)) / norm);
  return {
    tones: decor.tones.map((t, i) => atLuminance(t, decor.pattern === 'terrazzo' && i > 0 ? DARK_FLOOR_MAX : dark(lum(t)))),
    // White tiles are known by their grid: in the dark it is a little wider and lighter than they are.
    line: atLuminance(decor.line, decor.pattern === 'tiles' ? DARK_FLOOR_MAX : Math.max(0.004, dark(lum(decor.line)))),
    shine: atLuminance(FLOOR_SHINE, DARK_FLOOR_MAX), accent: atLuminance(FLOOR_ACCENT, DARK_FLOOR_MAX), seam: 4,
  };
}

/**
 * Colour (sRGB) a wall picture is multiplied by in the dark theme, so its main colour comes down to
 * DARK_WALL_LUMINANCE: grey, or for a wall with a `night` hue whatever turns its main colour into that hue. A
 * picture that is dark already is still taken down a little. White in the light theme.
 */
export function wallTint(entry: WallDecor, theme: 'light' | 'dark'): string {
  if (theme === 'light') return '#ffffff';
  if (entry.night) {
    const [from, to] = [hexToRgb(entry.tones[0]), hexToRgb(atLuminance(entry.night, DARK_WALL_LUMINANCE))];
    return '#' + to.map((c, i) => hex2(toSrgb(Math.min(1, toLinear(c / 255) / toLinear(from[i] / 255))))).join('');
  }
  const c = hex2(Math.floor(toSrgb(Math.min(0.7, DARK_WALL_LUMINANCE / lum(entry.tones[0]))) * 255) / 255);
  return `#${c}${c}${c}`;
}

// ---- Light ----------------------------------------------------------------------------------------------

/**
 * The light of the hour with the chosen lamps: the soft light leans towards the lamps' colour, and in automatic
 * mode the lamps stay on a little by day. A user who switched the lamps off or on keeps that.
 */
export function decorLight(light: LightState, mode: Office3DLightingMode, decor: LightDecor | null): LightState {
  if (!decor) return light;
  const wash = mode === 'off' ? 0 : decor.wash;
  return {
    ...light,
    fill: { ...light.fill, sky: mixHex(light.fill.sky, decor.lamp, wash), ground: mixHex(light.fill.ground, decor.lamp, wash) },
    lamps: mode === 'auto' ? Math.max(light.lamps, decor.floor) : light.lamps,
  };
}

/** Brightness of the fixture's own glowing parts at a lamp level: dull when off (duller in a dark room). */
export function fixtureGlow(lamps: number, theme: 'light' | 'dark'): number {
  const off = theme === 'dark' ? 0.3 : 0.7;
  return off + (1.25 - off) * Math.min(1, Math.max(0, lamps));
}

// ---- Where walls are ------------------------------------------------------------------------------------

export interface WallFace {
  /** 'z': the wall runs along x and faces +z; 'x': it runs along z and faces +x. */
  facing: 'x' | 'z';
  /** Position of the visible face on the facing axis. */
  at: number;
  from: number;
  to: number;
}

interface Rect { minX: number; maxX: number; minZ: number; maxZ: number }
interface NotchWall { kind: string; variant: number; x: number; z: number; width: number; depth: number }

/**
 * The full-height wall faces of the room (the same walls scene/instancing.ts shellParts builds): the back wall,
 * in one or more spans, the left wall, and the wall that closes the notch of an L-shaped floor.
 */
export function wallFaces(room: { halfW: number; halfD: number }, footprint: readonly Rect[], items: readonly NotchWall[], thickness: number): WallFace[] {
  const backZ = -room.halfD;
  const spans: Array<[number, number]> = [];
  const back = footprint.length > 0
    ? footprint.filter(r => Math.abs(r.minZ - backZ) < 1e-6).sort((a, b) => a.minX - b.minX)
    : [{ minX: -room.halfW, maxX: room.halfW }];
  for (const r of back) {
    const last = spans[spans.length - 1];
    if (last && r.minX <= last[1] + 1e-6) last[1] = Math.max(last[1], r.maxX);
    else spans.push([r.minX, r.maxX]);
  }
  return [
    ...spans.map(([from, to]): WallFace => ({ facing: 'z', at: backZ + thickness / 2, from, to })),
    { facing: 'x', at: -room.halfW + thickness / 2, from: -room.halfD, to: room.halfD },
    ...items.filter(i => i.kind === 'notchWall' && i.variant !== 0)
      .map((i): WallFace => ({ facing: 'z', at: i.z + i.depth / 2, from: i.x - i.width / 2, to: i.x + i.width / 2 })),
  ];
}
