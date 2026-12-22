// Light from the local time of this machine: soft daylight by day, warm light in the evening,
// warm lamp light at night. The room is never dark: a floor of soft ambient light always remains.
import type { Office3DLightingMode } from '@agent-office/shared';

export type DayPhase = 'day' | 'dusk' | 'evening' | 'night';
export type LightingTheme = 'light' | 'dark';

export interface LightingPreset {
  /** Multiplier on pendant/table lamp candela. */
  lampScale: number;
  /** Warm lamp point-light colour (sRGB). */
  lampColor: string;
}

export const LIGHTING_PRESET: Readonly<Record<LightingTheme, Readonly<LightingPreset>>> = Object.freeze({
  light: Object.freeze({ lampScale: 1, lampColor: '#ffc98a' }),
  dark: Object.freeze({ lampScale: 1.75, lampColor: '#ffc47c' }),
});

export function lightingPreset(theme: LightingTheme = 'light'): Readonly<LightingPreset> {
  return LIGHTING_PRESET[theme];
}

export interface LightState {
  phase: DayPhase;
  /** Sun (key light): intensity, colour, and height above the horizon in radians. */
  sun: { intensity: number; color: string; elevation: number };
  /** Sky / ground fill light. */
  fill: { intensity: number; sky: string; ground: string };
  /** 0 = lamps off, 1 = fully on. */
  lamps: number;
  /** Brightness of the daylight seen through the windows, 0..1. */
  windows: number;
}

interface Key { at: number; sun: number; sunColor: string; elevation: number; fill: number; sky: string; ground: string; windows: number }

const h = (hours: number, minutes = 0) => hours * 60 + minutes;

/**
 * Keyframes over a day in minutes; values between two keys are interpolated.
 *
 * Intensities are in three.js physical units (r155+): a diffuse surface reflects albedo x irradiance / pi,
 * so a near-white wall needs about 3 units of light falling on it to look near-white. The fill is a
 * hemisphere light whose ground colour is almost as bright as the sky, because vertical walls get half
 * of each and a light floor bounces light back up; the sun adds the soft key light and the short shadows.
 */
const KEYS: readonly Key[] = [
  { at: h(0), sun: 0, sunColor: '#ffd9a8', elevation: 0.35, fill: 1.75, sky: '#d6dbef', ground: '#d8c6ae', windows: 0 },
  { at: h(6, 0), sun: 0, sunColor: '#ffd9a8', elevation: 0.35, fill: 1.75, sky: '#d6dbef', ground: '#d8c6ae', windows: 0 },
  { at: h(7, 30), sun: 1.3, sunColor: '#fff1dc', elevation: 0.85, fill: 2.2, sky: '#f5f7fc', ground: '#f0e7da', windows: 1 },
  { at: h(12), sun: 1.6, sunColor: '#fffaf2', elevation: 1.05, fill: 2.35, sky: '#f8f9fd', ground: '#f2eadd', windows: 1 },
  { at: h(16, 30), sun: 1.45, sunColor: '#fff0da', elevation: 0.9, fill: 2.3, sky: '#f7f5f8', ground: '#f0e4d2', windows: 1 },
  { at: h(18, 0), sun: 0.9, sunColor: '#ffc690', elevation: 0.55, fill: 2.0, sky: '#f1e3d8', ground: '#e8d2b6', windows: 0.55 },
  { at: h(19, 30), sun: 0.1, sunColor: '#ffb27a', elevation: 0.4, fill: 1.75, sky: '#dcd8e6', ground: '#dcc4a6', windows: 0.08 },
  { at: h(22, 30), sun: 0, sunColor: '#ffd9a8', elevation: 0.35, fill: 1.75, sky: '#d6dbef', ground: '#d8c6ae', windows: 0 },
  { at: h(24), sun: 0, sunColor: '#ffd9a8', elevation: 0.35, fill: 1.75, sky: '#d6dbef', ground: '#d8c6ae', windows: 0 },
];

/** Dark-theme lighting keyframes: lit evening office with cool slate fill, neutral floor bounce, and warm lamps. */
const DARK_KEYS: readonly Key[] = [
  { at: h(0), sun: 0, sunColor: '#ffd4a3', elevation: 0.35, fill: 1.38, sky: '#b8c6de', ground: '#9e958b', windows: 0 },
  { at: h(6, 0), sun: 0, sunColor: '#ffd4a3', elevation: 0.35, fill: 1.38, sky: '#b8c6de', ground: '#9e958b', windows: 0 },
  { at: h(7, 30), sun: 0.95, sunColor: '#ffe3c4', elevation: 0.85, fill: 1.58, sky: '#cad6ea', ground: '#b0a79c', windows: 0.44 },
  { at: h(12), sun: 1.1, sunColor: '#ffebd4', elevation: 1.05, fill: 1.66, sky: '#d4deee', ground: '#b8afa3', windows: 0.5 },
  { at: h(16, 30), sun: 1.0, sunColor: '#ffdfb8', elevation: 0.9, fill: 1.6, sky: '#cdd5e5', ground: '#afa599', windows: 0.45 },
  { at: h(18, 0), sun: 0.68, sunColor: '#ffc892', elevation: 0.55, fill: 1.48, sky: '#c4cadc', ground: '#a69b90', windows: 0.25 },
  { at: h(19, 30), sun: 0.1, sunColor: '#ffb87e', elevation: 0.4, fill: 1.4, sky: '#bcc7de', ground: '#a0968c', windows: 0.06 },
  { at: h(22, 30), sun: 0, sunColor: '#ffd4a3', elevation: 0.35, fill: 1.38, sky: '#b8c6de', ground: '#9e958b', windows: 0 },
  { at: h(24), sun: 0, sunColor: '#ffd4a3', elevation: 0.35, fill: 1.38, sky: '#b8c6de', ground: '#9e958b', windows: 0 },
];

/** Minimum warm-lamp floor in dark-theme auto mode so desks and pendants glow softly like early evening. */
const DARK_AUTO_LAMP_FLOOR = 0.75;

/** Minutes since local midnight, in [0, 1440). */
export function localMinutes(date: Date): number {
  return date.getHours() * 60 + date.getMinutes() + date.getSeconds() / 60;
}

export function phaseAt(minutes: number): DayPhase {
  const m = wrap(minutes);
  if (m >= h(7, 30) && m < h(17)) return 'day';
  if (m >= h(17) && m < h(19)) return 'dusk';
  if (m >= h(19) && m < h(22, 30)) return 'evening';
  return 'night';
}

/**
 * Automatic lamps follow the comment on Office3DLightingMode: on from 17:30 to 18:30 (fading in),
 * off from 06:30 to 07:30 (fading out). `on` and `off` override the clock.
 */
export function lampLevel(minutes: number, mode: Office3DLightingMode): number {
  if (mode === 'on') return 1;
  if (mode === 'off') return 0;
  const m = wrap(minutes);
  if (m >= h(7, 30) && m < h(17, 30)) return 0;
  if (m >= h(17, 30) && m < h(18, 30)) return round((m - h(17, 30)) / 60);
  if (m >= h(6, 30) && m < h(7, 30)) return round(1 - (m - h(6, 30)) / 60);
  return 1;
}

export function lightAt(minutes: number, mode: Office3DLightingMode = 'auto', theme: LightingTheme = 'light'): LightState {
  const m = wrap(minutes);
  const keys = theme === 'dark' ? DARK_KEYS : KEYS;
  let i = 1;
  while (i < keys.length - 1 && keys[i].at <= m) i++;
  const a = keys[i - 1];
  const b = keys[i];
  const t = b.at === a.at ? 0 : (m - a.at) / (b.at - a.at);
  const baseLamps = lampLevel(m, mode);
  const lamps = theme === 'dark' && mode === 'auto' ? Math.max(DARK_AUTO_LAMP_FLOOR, baseLamps) : baseLamps;
  // With the lamps switched off at night the fill light is raised a little, so the room never goes dark.
  const dark = 1 - lerp(a.windows, b.windows, t);
  const fillBoost = (1 - lamps) * dark * (theme === 'dark' ? 0.25 : 0.45);
  return {
    phase: phaseAt(m),
    sun: { intensity: round(lerp(a.sun, b.sun, t)), color: mixHex(a.sunColor, b.sunColor, t), elevation: round(lerp(a.elevation, b.elevation, t)) },
    fill: { intensity: round(lerp(a.fill, b.fill, t) + fillBoost), sky: mixHex(a.sky, b.sky, t), ground: mixHex(a.ground, b.ground, t) },
    lamps,
    windows: round(lerp(a.windows, b.windows, t)),
  };
}

/** The sky seen through the windows: a gradient and how clearly the stars show, 0..1 (block U3). */
export interface SkyState { top: string; bottom: string; stars: number }

const SKY_KEYS: ReadonlyArray<SkyState & { at: number }> = [
  { at: h(0), top: '#18224a', bottom: '#3a4a7e', stars: 1 },
  { at: h(5, 0), top: '#1f2b58', bottom: '#5a5f95', stars: 0.8 },
  { at: h(6, 15), top: '#6f8fc9', bottom: '#f6b79b', stars: 0.1 },
  { at: h(7, 30), top: '#9fd0f3', bottom: '#fdeedd', stars: 0 },
  { at: h(12), top: '#97cdf4', bottom: '#eaf6fe', stars: 0 },
  { at: h(16, 30), top: '#9ccdf0', bottom: '#fdf1df', stars: 0 },
  { at: h(18, 0), top: '#8a8fd0', bottom: '#ffb98a', stars: 0 },
  { at: h(19, 15), top: '#3a3f7c', bottom: '#d98aa0', stars: 0.35 },
  { at: h(20, 30), top: '#1b2550', bottom: '#46518a', stars: 0.9 },
  { at: h(24), top: '#18224a', bottom: '#3a4a7e', stars: 1 },
];

/** The sky picture is painted again at most once per this many minutes. */
export const SKY_STEP = 10;

/** The sky at a minute of the day, in steps of SKY_STEP; the same for both themes. */
export function skyAt(minutes: number): SkyState {
  const m = Math.floor(wrap(minutes) / SKY_STEP) * SKY_STEP;
  let i = 1;
  while (i < SKY_KEYS.length - 1 && SKY_KEYS[i].at <= m) i++;
  const a = SKY_KEYS[i - 1];
  const b = SKY_KEYS[i];
  const t = (m - a.at) / (b.at - a.at);
  return { top: mixHex(a.top, b.top, t), bottom: mixHex(a.bottom, b.bottom, t), stars: round(lerp(a.stars, b.stars, t)) };
}

function wrap(minutes: number): number {
  const day = 24 * 60;
  return ((minutes % day) + day) % day;
}

function lerp(a: number, b: number, t: number): number {
  return a + (b - a) * t;
}

function round(v: number): number {
  return Math.round(v * 1000) / 1000;
}

export function mixHex(a: string, b: string, t: number): string {
  const pa = parseInt(a.slice(1), 16);
  const pb = parseInt(b.slice(1), 16);
  const ch = (p: number, s: number) => (p >> s) & 255;
  const c = (s: number) => Math.round(lerp(ch(pa, s), ch(pb, s), t));
  return '#' + [c(16), c(8), c(0)].map(v => v.toString(16).padStart(2, '0')).join('');
}

/**
 * Test-only clock override for screenshots: a number of minutes since midnight set on the top
 * window by the test driver (never read from the URL, storage or the kernel), so nothing a page or
 * a model writes can change it. Only the light uses it.
 */
export function clockOverride(globalObject: unknown): number | null {
  const v = (globalObject as { __AO_OFFICE3D_CLOCK__?: unknown } | undefined)?.__AO_OFFICE3D_CLOCK__;
  return typeof v === 'number' && Number.isFinite(v) && v >= 0 && v < 1440 ? v : null;
}
