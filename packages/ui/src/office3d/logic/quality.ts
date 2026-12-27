// Automatic render quality: chosen once from the device, lowered when frames are slow. No user switch.

export interface Quality {
  /** Device pixel ratio the canvas renders at. */
  dpr: number;
  /** Size of the sun's shadow map; 0 = no shadows. */
  shadowMapSize: number;
  /** Step on the ladder below; 0 is the best. */
  level: number;
}

const LADDER: readonly Omit<Quality, 'level' | 'dpr'>[] = [
  { shadowMapSize: 2048 },
  { shadowMapSize: 1024 },
  { shadowMapSize: 1024 },
  { shadowMapSize: 0 },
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
 * Steps down one level when they are slow; never steps back up during a session, so the picture
 * does not flip between two levels.
 */
export function nextQuality(current: Quality, averageFrameMs: number, devicePixelRatio: number): Quality {
  if (!(averageFrameMs > SLOW_FRAME_MS) || current.level >= LADDER.length - 1) return current;
  const level = current.level + 1;
  return { level, dpr: dprFor(level, devicePixelRatio), ...LADDER[level] };
}

/** The quality can go down a step for an office left alone (logic/framePace.ts), but not to the last one: that takes the walks, too. */
export const canBeCheaper = (current: Quality): boolean => current.level < LADDER.length - 2;

/** One step down because the pictures of an office left alone take too long; the last step is only for a slow walk (nextQuality). */
export function cheaperQuality(current: Quality, devicePixelRatio: number): Quality {
  return canBeCheaper(current) ? nextQuality(current, Infinity, devicePixelRatio) : current;
}

/**
 * Benchmark mode only, read again on BENCH_CHANGE_EVENT (logic/demoTeam.ts): a step of the ladder above on
 * `window.__AO_OFFICE3D_QUALITY__`, for scripts/verify-office3d-perf.mjs to go down and up with one view open. null: not set.
 */
export function qualityOverride(globalObject: unknown, devicePixelRatio: number): Quality | null {
  const v = (globalObject as { __AO_OFFICE3D_QUALITY__?: unknown } | undefined)?.__AO_OFFICE3D_QUALITY__;
  return typeof v === 'number' && Number.isInteger(v) && v >= 0 && v < LADDER.length ? { level: v, dpr: dprFor(v, devicePixelRatio), ...LADDER[v] } : null;
}
