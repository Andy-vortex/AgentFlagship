// Clicking a person in the 3D office (block PICK1 / SWP1R2): reuses the oriented-box ray intersection
// of logic/arrangePick.ts (`through`) so people and furniture share one raycast math.
//
// Two tiers:
//   1. Body hit: derived directly from each person's actual model bounds in group-local coordinates
//      (same visible skinned vertices as `pictureBox`, never hand-estimated constants). Whoever's body
//      the ray meets first wins — so a front-row person can never steal a click on a back-row person
//      outside the front-row person's visible model.
//   2. Margin hit (`MARGIN_HIT`): coarse-finger touch tolerance. ONLY consulted when NO body box is
//      hit anywhere along the ray; picks the person closest to the click ray along their body axis.
//   3. Outside all margin boxes: nobody is picked.
import { through, type OrientedBox, type Ray } from './arrangePick.ts';

/** Exact model-derived bounds in a person group's local coordinate frame. */
export interface LocalBounds {
  minX: number;
  maxX: number;
  minY: number;
  maxY: number;
  minZ: number;
  maxZ: number;
}

/**
 * Tight body hit volume measured from the person's actual rendered meshes.
 * `bounds` is the exact local AABB; optional `vertices` caches the measured local-space vertex
 * coordinates so the screen projection can be evaluated on click without re-running skinning.
 */
export interface PersonBodyBounds {
  bounds: LocalBounds;
  vertices?: Float32Array;
}

export interface PersonPickTarget {
  id: string;
  /** Group world position (feet when standing; hip height SEAT_Y when sitting). */
  x: number;
  y: number;
  z: number;
  /** Facing angle around y (radians). */
  turn: number;
  /** Tight model-derived body bounds in group-local space; null if the model has no visible geometry yet. */
  body: PersonBodyBounds | null;
  /**
   * Optional screen-space containment check evaluated only after the 3D body box is hit, ensuring
   * the 3D box's perspective corners never extend outside the person's visible `personBox` on screen.
   */
  containsScreen?: (box: OrientedBox) => boolean;
}

export interface PersonPickResult {
  id: string;
  /** Distance along the ray where the picked box was entered (for depth ordering against furniture/pets). */
  distance: number;
  kind: 'body' | 'margin';
}

/**
 * Generous touch/margin box matching the original radius-0.3, height-0.95 (center y=0.45) hit zone.
 * Only used as Tier 2 fallback when the click ray misses EVERY person's Tier 1 body box.
 */
export const MARGIN_HIT = Object.freeze({
  halfX: 0.3,
  halfZ: 0.3,
  bottom: -0.025,
  top: 0.925,
});

/**
 * Lazy per-person cache for model-derived body bounds. Computes only when queried (on pointer pick),
 * never per-frame, and automatically invalidates whenever `key` (pose, clip, outfit, aid, geometry)
 * changes or `invalidate()` is called.
 */
export class PersonBoundsCache {
  private key: string | null = null;
  private value: PersonBodyBounds | null = null;

  get(key: string, measure: () => PersonBodyBounds | null): PersonBodyBounds | null {
    if (this.key === key && this.value !== null) return this.value;
    const measured = measure();
    if (measured !== null) {
      this.key = key;
      this.value = measured;
    } else {
      this.key = null;
      this.value = null;
    }
    return measured;
  }

  invalidate(): void {
    this.key = null;
    this.value = null;
  }
}

/** Re-measures moving/emoting bounds at most once every N frames during hover; exact (click) always measures fresh. */
export const MOVING_BOUNDS_STRIDE = 4;

export class MovingBoundsCache {
  private frame = -1;
  private value: PersonBodyBounds | null = null;
  private readonly stride: number;

  constructor(stride = MOVING_BOUNDS_STRIDE) {
    this.stride = stride;
  }

  get(frame: number, exact: boolean, measure: () => PersonBodyBounds | null): PersonBodyBounds | null {
    if (exact) {
      const measured = measure();
      this.frame = measured !== null ? frame : -1;
      this.value = measured;
      return measured;
    }
    if (this.value !== null && this.frame >= 0 && frame >= this.frame && frame - this.frame < this.stride) {
      return this.value;
    }
    const measured = measure();
    this.frame = measured !== null ? frame : -1;
    this.value = measured;
    return measured;
  }

  invalidate(): void {
    this.frame = -1;
    this.value = null;
  }
}

function quantizeRay(ray: Ray): string {
  const q = (n: number) => Math.round(n * 1e5);
  return `${q(ray.origin.x)},${q(ray.origin.y)},${q(ray.origin.z)}|${q(ray.direction.x)},${q(ray.direction.y)},${q(ray.direction.z)}`;
}

export interface PickGateState {
  frame: number;
  /**
   * Monotonic/structural scene key capturing everything that can change a pick result:
   * any motion since the last evaluation, camera world/projection matrices, viewport size,
   * arrange-mode session, and every person's presence, position, facing, pose, and bounds version.
   */
  sceneKey: string;
}

/**
 * Frame-paced pick gate (PQ1 / PQ1R):
 * - Hover (`queue`): never evaluates synchronously on pointermove; stores only the latest ray of the
 *   current frame and skips queueing ONLY when both ray and `sceneKey` match the last evaluation.
 *   Whenever `sceneKey` changes, the hover cache is immediately invalidated so stale hits are never returned.
 * - Frame tick (`flush`): evaluates at most once per animation frame for the latest queued ray.
 * - Click (`evaluate`): ALWAYS computes fresh for the exact click ray against the live scene, never
 *   reusing any cached pick result.
 */
export class FramePickGate {
  private lastFrame = -1;
  private lastRayKey = '';
  private lastSceneKey = '';
  private lastResult: PersonPickResult | null = null;
  private pendingRay: Ray | null = null;

  /** True when a hover ray is waiting for the next animation frame. */
  get hasPending(): boolean {
    return this.pendingRay !== null;
  }

  /** Queues a hover ray for the next frame; returns `{ queued, result }` where `queued` is true only if new work is needed. */
  queue(ray: Ray, state: PickGateState): { queued: boolean; result: PersonPickResult | null } {
    const rayKey = quantizeRay(ray);
    if (rayKey === this.lastRayKey && state.sceneKey === this.lastSceneKey) {
      this.pendingRay = null;
      return { queued: false, result: this.lastResult };
    }
    if (state.sceneKey !== this.lastSceneKey) {
      this.lastRayKey = '';
      this.lastResult = null;
    }
    const hadPending = this.pendingRay !== null;
    this.pendingRay = {
      origin: { x: ray.origin.x, y: ray.origin.y, z: ray.origin.z },
      direction: { x: ray.direction.x, y: ray.direction.y, z: ray.direction.z },
    };
    return { queued: !hadPending, result: this.lastResult };
  }

  /** Evaluates the latest queued hover ray at most once per animation frame. */
  flush(state: PickGateState, compute: (r: Ray) => PersonPickResult | null): { evaluated: boolean; ray: Ray | null; result: PersonPickResult | null } {
    if (!this.pendingRay || state.frame === this.lastFrame) {
      return { evaluated: false, ray: null, result: this.lastResult };
    }
    const ray = this.pendingRay;
    this.pendingRay = null;
    const rayKey = quantizeRay(ray);
    if (rayKey === this.lastRayKey && state.sceneKey === this.lastSceneKey) {
      return { evaluated: false, ray: null, result: this.lastResult };
    }
    this.lastFrame = state.frame;
    this.lastRayKey = rayKey;
    this.lastSceneKey = state.sceneKey;
    this.lastResult = compute(ray);
    return { evaluated: true, ray, result: this.lastResult };
  }

  /** Synchronous fresh evaluation for click / pointerdown / pointerup: never uses cached results. */
  evaluate(ray: Ray, state: PickGateState, compute: (r: Ray) => PersonPickResult | null): PersonPickResult | null {
    const rayKey = quantizeRay(ray);
    this.pendingRay = null;
    this.lastFrame = state.frame;
    this.lastRayKey = rayKey;
    this.lastSceneKey = state.sceneKey;
    this.lastResult = compute(ray);
    return this.lastResult;
  }

  /** Drops any queued hover ray (e.g. when the pointer leaves the canvas before the next frame). */
  clearPending(): void {
    this.pendingRay = null;
  }

  invalidate(): void {
    this.lastFrame = -1;
    this.lastRayKey = '';
    this.lastSceneKey = '';
    this.lastResult = null;
    this.pendingRay = null;
  }
}

/** Converts a group-local AABB into a world-space OrientedBox rotated by `p.turn` around the Y axis. */
export function localBoundsToOrientedBox(
  p: Pick<PersonPickTarget, 'x' | 'y' | 'z' | 'turn'>,
  b: LocalBounds,
): OrientedBox {
  const cx = (b.minX + b.maxX) / 2;
  const cz = (b.minZ + b.maxZ) / 2;
  const sin = Math.sin(p.turn);
  const cos = Math.cos(p.turn);
  return {
    x: p.x + cx * cos + cz * sin,
    z: p.z - cx * sin + cz * cos,
    bottom: p.y + b.minY,
    top: p.y + b.maxY,
    halfX: (b.maxX - b.minX) / 2,
    halfZ: (b.maxZ - b.minZ) / 2,
    turn: p.turn,
  };
}

/** Overall tight body box derived directly from the person's measured model bounds; null when unavailable. */
export function personBodyBox(p: PersonPickTarget): OrientedBox | null {
  return p.body ? localBoundsToOrientedBox(p, p.body.bounds) : null;
}

export function personMarginBox(p: Pick<PersonPickTarget, 'x' | 'y' | 'z' | 'turn'>): OrientedBox {
  return {
    x: p.x,
    z: p.z,
    bottom: p.y + MARGIN_HIT.bottom,
    top: p.y + MARGIN_HIT.top,
    halfX: MARGIN_HIT.halfX,
    halfZ: MARGIN_HIT.halfZ,
    turn: p.turn,
  };
}

/** Intersects `ray` with a person's tight body box (and optional screen-space projection bound). */
function hitPersonBody(ray: Ray, p: PersonPickTarget): number | null {
  const box = personBodyBox(p);
  if (!box) return null;
  const hit = through(ray, box);
  if (!hit) return null;
  if (p.containsScreen && !p.containsScreen(box)) return null;
  return hit.enter;
}

/**
 * Shortest 3D distance from the ray (restricted to its segment inside the margin box) to the person's
 * vertical body centerline. Used in Tier 2 so clicking empty space between two people picks the one
 * closest to the click rather than whoever is marginally nearer the camera.
 */
function distanceToBodyAxis(ray: Ray, p: PersonPickTarget, enter: number, leave: number): number {
  const body = personBodyBox(p);
  const ax = body ? body.x : p.x;
  const az = body ? body.z : p.z;
  const bottom = body ? body.bottom : p.y;
  const top = body ? body.top : p.y + 0.5;
  const { origin: o, direction: d } = ray;
  const horiz = d.x * d.x + d.z * d.z;
  let t = (enter + leave) / 2;
  if (horiz > 1e-9) {
    const raw = ((ax - o.x) * d.x + (az - o.z) * d.z) / horiz;
    t = Math.max(enter, Math.min(leave, raw));
  }
  const px = o.x + d.x * t;
  const py = o.y + d.y * t;
  const pz = o.z + d.z * t;
  const cy = Math.max(bottom, Math.min(top, py));
  return Math.hypot(px - ax, py - cy, pz - az);
}

/** Picks who a camera ray clicks: visible body first (nearest along ray), else nearest within the touch margin. */
export function pickPerson(ray: Ray, people: readonly PersonPickTarget[]): PersonPickResult | null {
  let bodyHit: { id: string; distance: number } | null = null;
  for (const p of people) {
    const enter = hitPersonBody(ray, p);
    if (enter !== null && (!bodyHit || enter < bodyHit.distance)) {
      bodyHit = { id: p.id, distance: enter };
    }
  }
  if (bodyHit) return { ...bodyHit, kind: 'body' };

  // Tier 2: coarse touch tolerance, only consulted when NO person's body box was hit.
  let marginHit: { id: string; distance: number; axisDist: number } | null = null;
  for (const p of people) {
    const hit = through(ray, personMarginBox(p));
    if (!hit) continue;
    const axisDist = distanceToBodyAxis(ray, p, hit.enter, hit.leave);
    if (
      !marginHit
      || axisDist < marginHit.axisDist - 1e-6
      || (Math.abs(axisDist - marginHit.axisDist) <= 1e-6 && hit.enter < marginHit.distance)
    ) {
      marginHit = { id: p.id, distance: hit.enter, axisDist };
    }
  }
  return marginHit ? { id: marginHit.id, distance: marginHit.distance, kind: 'margin' } : null;
}
