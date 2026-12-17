// Soft easing for walks and camera moves: no overshoot, no springs.

/** Smooth start and stop, monotonic, exactly 0 at 0 and 1 at 1. */
export function easeInOutSine(t: number): number {
  const c = clamp01(t);
  return (1 - Math.cos(Math.PI * c)) / 2;
}

export function easeInOutCubic(t: number): number {
  const c = clamp01(t);
  return c < 0.5 ? 4 * c * c * c : 1 - Math.pow(-2 * c + 2, 3) / 2;
}

export function clamp01(t: number): number {
  return t <= 0 ? 0 : t >= 1 ? 1 : t;
}

/** Walking speed in world units per second (a person is about 0.75 tall). */
export const WALK_SPEED = 0.9;

/** Duration of a walk of `length`, with a floor so very short steps do not look like a jump. */
export function walkDuration(length: number): number {
  return Math.max(0.6, length / WALK_SPEED);
}

/** Shortest signed angle from `a` to `b`, in (-PI, PI]. */
export function angleDelta(a: number, b: number): number {
  let d = (b - a) % (Math.PI * 2);
  if (d > Math.PI) d -= Math.PI * 2;
  if (d <= -Math.PI) d += Math.PI * 2;
  return d;
}

/**
 * Frame-rate independent approach of `current` to `target` (exponential smoothing, never overshoots).
 * `rate` is how much of the remaining distance is covered per second, in (0, 1).
 */
export function approach(current: number, target: number, rate: number, dt: number): number {
  const k = 1 - Math.pow(1 - rate, Math.max(0, dt));
  return current + (target - current) * k;
}
