// Automatic render quality: chosen from the device, lowered when frames are slow, and up again once they have been cheap
// for a while. No user switch.

export interface Quality {
  /** Device pixel ratio the canvas renders at. */
  dpr: number;
  /** Size of the sun's shadow map. Every step has shadows: without them people and furniture float. */
  shadowMapSize: number;
  /** Step on the ladder below; 0 is the best. */
  level: number;
}

const LADDER: readonly Omit<Quality, 'level' | 'dpr'>[] = [
  { shadowMapSize: 2048 },
  { shadowMapSize: 1024 },
  { shadowMapSize: 1024 },
  { shadowMapSize: 512 },
];

export interface DeviceHints {
  devicePixelRatio: number;
  hardwareConcurrency?: number;
  /** True when the browser reports a software renderer (for example SwiftShader). */
  softwareRenderer?: boolean;
}

function dprFor(level: number, device: number): number {
  const cap = level === 0 ? 2 : level === 1 ? 1.5 : 1;
  return Math.max(1, Math.min(cap, device || 1));
}

export function initialQuality(hints: DeviceHints): Quality {
  let level = 0;
  if ((hints.hardwareConcurrency ?? 8) <= 4) level = 1;
  if (hints.softwareRenderer) level = 2;
  return { level, dpr: dprFor(level, hints.devicePixelRatio), ...LADDER[level] };
}

/** Frame time above which the view steps down (about 30 frames per second). */
export const SLOW_FRAME_MS = 34;

/**
 * Called with the average time of recent frames that were actually rendered while something moved.
 * Steps down one level when they are slow. The way back up is dearerQuality.
 */
export function nextQuality(current: Quality, averageFrameMs: number, devicePixelRatio: number): Quality {
  if (!(averageFrameMs > SLOW_FRAME_MS) || current.level >= LADDER.length - 1) return current;
  const level = current.level + 1;
  return { level, dpr: dprFor(level, devicePixelRatio), ...LADDER[level] };
}

/** The last step: nobody walks, pets lie in their baskets and nothing falls outside the window. */
export const isSimplest = (q: Quality): boolean => q.level >= LADDER.length - 1;

/** The quality can go down a step for an office left alone (logic/framePace.ts), but not to the last one: that takes the walks, too. */
export const canBeCheaper = (current: Quality): boolean => current.level < LADDER.length - 2;

/** One step down because the pictures of an office left alone take too long; the last step is only for a slow walk (nextQuality). */
export function cheaperQuality(current: Quality, devicePixelRatio: number): Quality {
  return canBeCheaper(current) ? nextQuality(current, Infinity, devicePixelRatio) : current;
}

/** One step back up, not above the `best` this device began with; logic/framePace.ts says when, and never often. */
export function dearerQuality(current: Quality, best: Quality, devicePixelRatio: number): Quality {
  if (current.level <= best.level) return current;
  const level = current.level - 1;
  return { level, dpr: dprFor(level, devicePixelRatio), ...LADDER[level] };
}

/**
 * Test-only: a step of the ladder above on `window.__AO_OFFICE3D_QUALITY__`. Set before the view opens it is what the picture
 * starts with and stays at, however slow the machine is; it is read again on BENCH_CHANGE_EVENT (logic/demoTeam.ts), for a
 * script to go down and up with one view open. Unlike benchmark mode it draws no frame that nobody asked for. null: not set.
 */
export function qualityOverride(globalObject: unknown, devicePixelRatio: number): Quality | null {
  const v = (globalObject as { __AO_OFFICE3D_QUALITY__?: unknown } | undefined)?.__AO_OFFICE3D_QUALITY__;
  return typeof v === 'number' && Number.isInteger(v) && v >= 0 && v < LADDER.length ? { level: v, dpr: dprFor(v, devicePixelRatio), ...LADDER[v] } : null;
}
