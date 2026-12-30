// Camera limits and keyboard moves of the 3D office, as plain numbers (no three, no React).
// Covered by test/office3d/cameraControl.test.ts; scene/CameraRig.tsx applies the results.
//
// Coordinates are the room's: x to the right, z towards the viewer, y up. The camera always looks at a
// `target` from `target + direction × distance`; direction is given by azimuth (around y, 0 = from +z)
// and polar angle (from straight above).
import type { Bounds, ZoneId } from './officePlan.ts';

export interface Vec3 { x: number; y: number; z: number }
export interface RoomExtent { halfW: number; halfD: number }

const DEG = Math.PI / 180;

function normalize(v: Vec3): Vec3 {
  const l = Math.hypot(v.x, v.y, v.z);
  return { x: v.x / l, y: v.y / l, z: v.z / l };
}

const finite = (v: number): boolean => typeof v === 'number' && Number.isFinite(v);
const clamp = (v: number, lo: number, hi: number): number => Math.min(hi, Math.max(lo, v));

/** Direction from the target to the camera in the default three-quarter view: front right, above. */
export const DEFAULT_DIR: Readonly<Vec3> = Object.freeze(normalize({ x: 0.5, y: 0.56, z: 0.66 }));
export const DEFAULT_AZIMUTH = Math.atan2(DEFAULT_DIR.x, DEFAULT_DIR.z);
export const DEFAULT_POLAR = Math.acos(DEFAULT_DIR.y);
/** Where the camera looks when nothing better is known. */
export const DEFAULT_TARGET: Readonly<Vec3> = Object.freeze({ x: 0, y: 0.2, z: 0.1 });

/**
 * Turning limits (design 2.5): looking down 25°–70° above the floor, i.e. a polar angle of 20°–65°, and
 * at most 50° to either side of the default view.
 */
export const ORBIT_LIMITS = Object.freeze({
  minPolar: 20 * DEG,
  maxPolar: 65 * DEG,
  minAzimuth: DEFAULT_AZIMUTH - 50 * DEG,
  maxAzimuth: DEFAULT_AZIMUTH + 50 * DEG,
});
export type OrbitLimits = typeof ORBIT_LIMITS;

/** One press of an arrow key turns this much. */
export const ORBIT_STEP = 10 * DEG;
/** One press of Shift + arrow moves the target this far (room units). */
export const PAN_STEP = 0.6;
/** One press of + moves the camera to this share of its distance; - moves it back as much. */
export const ZOOM_STEP = 0.8;
/**
 * How far past the room's walls the target may go (design 2.5: panning stays inside the room). The target
 * is the middle of the picture, so with it on the room's floor the room never leaves the picture.
 */
export const PAN_MARGIN = 0;
/** Height range of the target: the floor to a little above the desks. */
const TARGET_Y = { min: 0, max: 1.2 };

export interface DistanceRange { min: number; max: number }

/**
 * Zoom limits for a view whose framed default distance is `fullDistance`: in to under half of it (at
 * most 3.5 units away), out to 1.35 times it.
 */
export function zoomRange(fullDistance: number): DistanceRange {
  const full = finite(fullDistance) && fullDistance > 0 ? fullDistance : 10;
  return { min: Math.min(3.5, full * 0.45), max: full * 1.35 };
}

/** A distance inside the range; a value that is not a number gives `fallback` (default: the middle). */
export function clampDistance(distance: number, range: DistanceRange, fallback?: number): number {
  const lo = Math.min(range.min, range.max);
  const hi = Math.max(range.min, range.max);
  const v = finite(distance) ? distance : finite(fallback ?? NaN) ? (fallback as number) : (lo + hi) / 2;
  return clamp(v, lo, hi);
}

/** The area the target may move in: the room plus PAN_MARGIN on every side. */
export function panBounds(room: RoomExtent, margin: number = PAN_MARGIN): Bounds {
  const w = finite(room.halfW) ? Math.abs(room.halfW) : 0;
  const d = finite(room.halfD) ? Math.abs(room.halfD) : 0;
  const m = finite(margin) ? Math.abs(margin) : PAN_MARGIN;
  return { minX: -w - m, maxX: w + m, minZ: -d - m, maxZ: d + m };
}

/**
 * The target kept inside panBounds and at a sensible height. A coordinate that is not a number is taken
 * from `fallback` (default: DEFAULT_TARGET), so NaN never reaches the camera.
 */
export function clampTarget(target: Vec3, room: RoomExtent, fallback: Vec3 = DEFAULT_TARGET): Vec3 {
  const b = panBounds(room);
  const pick = (v: number, f: number, d: number) => (finite(v) ? v : finite(f) ? f : d);
  return {
    x: clamp(pick(target.x, fallback.x, DEFAULT_TARGET.x), b.minX, b.maxX),
    y: clamp(pick(target.y, fallback.y, DEFAULT_TARGET.y), TARGET_Y.min, TARGET_Y.max),
    z: clamp(pick(target.z, fallback.z, DEFAULT_TARGET.z), b.minZ, b.maxZ),
  };
}

/**
 * The target after the hand had it, which began at `from`: inside the room, or no further out than it began. Where the view
 * itself looks may be a little outside (the whole room in a high window, below the toolbar): a hand that takes hold of the
 * picture there does not make it jump.
 */
export function heldTarget(target: Vec3, from: Vec3, room: RoomExtent): Vec3 {
  const inside = clampTarget(target, room);
  const keep = (v: number, c: number, f: number) => (v > c ? Math.max(c, Math.min(v, f)) : v < c ? Math.min(c, Math.max(v, f)) : c);
  return { x: keep(target.x, inside.x, from.x), y: keep(target.y, inside.y, from.y), z: keep(target.z, inside.z, from.z) };
}

/** Azimuth and polar angle of a camera offset (camera position minus target). */
export function anglesOf(offset: Vec3): { azimuth: number; polar: number; distance: number } {
  const distance = Math.hypot(offset.x, offset.y, offset.z);
  if (!finite(distance) || distance === 0) return { azimuth: DEFAULT_AZIMUTH, polar: DEFAULT_POLAR, distance: 0 };
  return { azimuth: Math.atan2(offset.x, offset.z), polar: Math.acos(clamp(offset.y / distance, -1, 1)), distance };
}

/** Offset of length `distance` in the direction given by the two angles. */
export function offsetFrom(azimuth: number, polar: number, distance: number): Vec3 {
  const s = Math.sin(polar);
  return { x: distance * s * Math.sin(azimuth), y: distance * Math.cos(polar), z: distance * s * Math.cos(azimuth) };
}

/**
 * Turns the camera around its target: `dAzimuth` and `dPolar` in radians, the result kept inside the
 * limits. The distance stays. An offset that is not usable gives the default direction at `fallbackDistance`.
 */
export function orbitStep(offset: Vec3, dAzimuth: number, dPolar: number, limits: OrbitLimits = ORBIT_LIMITS, fallbackDistance = 10): Vec3 {
  const a = anglesOf(offset);
  const usable = finite(offset.x) && finite(offset.y) && finite(offset.z) && a.distance > 0;
  const distance = usable ? a.distance : fallbackDistance;
  const azimuth = clamp((usable ? a.azimuth : DEFAULT_AZIMUTH) + (finite(dAzimuth) ? dAzimuth : 0), limits.minAzimuth, limits.maxAzimuth);
  const polar = clamp((usable ? a.polar : DEFAULT_POLAR) + (finite(dPolar) ? dPolar : 0), limits.minPolar, limits.maxPolar);
  return offsetFrom(azimuth, polar, distance);
}

/**
 * Moves the target along the floor as seen from a camera at this azimuth: `right` to the right of the
 * picture, `forward` into it, in room units. The result is kept inside the room (clampTarget).
 */
export function panStep(target: Vec3, azimuth: number, right: number, forward: number, room: RoomExtent): Vec3 {
  const az = finite(azimuth) ? azimuth : DEFAULT_AZIMUTH;
  const r = finite(right) ? right : 0;
  const f = finite(forward) ? forward : 0;
  // Camera right on the floor is (cos az, 0, -sin az); into the picture is (-sin az, 0, -cos az).
  const moved = {
    x: target.x + r * Math.cos(az) - f * Math.sin(az),
    y: target.y,
    z: target.z - r * Math.sin(az) - f * Math.cos(az),
  };
  return clampTarget(moved, room, target);
}

/** One zoom step: `dir` 1 moves closer, -1 further away; kept inside the range. */
export function zoomStep(distance: number, dir: 1 | -1, range: DistanceRange): number {
  const d = clampDistance(distance, range);
  return clampDistance(dir > 0 ? d * ZOOM_STEP : d / ZOOM_STEP, range);
}

/** Share of the picture a zone may fill when the camera jumps to it. */
const ZONE_FILL = 0.7;
/** Height of the things in a zone (people, the board) that should stay in the picture. */
const ZONE_HEIGHT = 1.3;

export interface ZoneViewOptions {
  /** Width / height of the free part of the view. */
  aspect: number;
  /** Vertical field of view in degrees. */
  fovDeg: number;
  range: DistanceRange;
  azimuth?: number;
  polar?: number;
  /** Share of the view's height (0–0.5) covered at the top by the toolbar: the zone is framed below it. */
  coverTop?: number;
}

/**
 * Where the camera looks for a zone key (1–8): at the middle of the zone, from the default direction, as
 * close as still shows the whole zone (within the zoom range). Null when the bounds are not usable.
 */
export function zoneView(bounds: Bounds, options: ZoneViewOptions): { target: Vec3; distance: number } | null {
  const { minX, maxX, minZ, maxZ } = bounds;
  if (![minX, maxX, minZ, maxZ].every(finite)) return null;
  const width = Math.abs(maxX - minX);
  const depth = Math.abs(maxZ - minZ);
  const az = finite(options.azimuth ?? NaN) ? (options.azimuth as number) : DEFAULT_AZIMUTH;
  const polar = finite(options.polar ?? NaN) ? (options.polar as number) : DEFAULT_POLAR;
  const aspect = finite(options.aspect) && options.aspect > 0 ? Math.max(0.3, options.aspect) : 1.5;
  const fov = finite(options.fovDeg) && options.fovDeg > 1 && options.fovDeg < 179 ? options.fovDeg : 30;
  const tanHalf = Math.tan((fov * DEG) / 2);
  // What the zone looks like from this direction: across the picture and up the picture.
  const across = width * Math.abs(Math.cos(az)) + depth * Math.abs(Math.sin(az));
  const along = width * Math.abs(Math.sin(az)) + depth * Math.abs(Math.cos(az));
  const up = along * Math.cos(polar) + ZONE_HEIGHT * Math.sin(polar);
  const top = finite(options.coverTop ?? NaN) ? clamp(options.coverTop as number, 0, 0.5) : 0;
  const needed = Math.max(across / (2 * tanHalf * aspect), up / (2 * tanHalf * (1 - top))) / ZONE_FILL;
  const distance = clampDistance(needed, options.range);
  // Look a little further into the picture so the middle of the zone lands in the middle of the part below
  // the toolbar (exact for a point at the target's height: its NDC y is -top).
  const s = (top * distance * tanHalf) / (Math.cos(polar) + top * tanHalf * Math.sin(polar));
  return {
    target: { x: (minX + maxX) / 2 - s * Math.sin(az), y: 0.3, z: (minZ + maxZ) / 2 - s * Math.cos(az) },
    distance,
  };
}

/** What the camera shows, as reported to the view (and its `data-camera-*` attributes). */
export type CameraFocus = ZoneId | 'home' | 'person' | 'free';

/** A keyboard or toolbar move for the camera. */
export type CameraMove =
  /**
   * `focus`: what is shown when that is not the zone itself. `follows`: the number of the move this one goes on with, because what
   * it shows is somewhere else now; nothing is done when the camera has been taken elsewhere since, by hand too.
   */
  | { kind: 'zone'; zone: ZoneId; bounds: Bounds; focus?: CameraFocus; follows?: number }
  | { kind: 'orbit'; azimuth: number; polar: number }
  | { kind: 'pan'; right: number; forward: number }
  | { kind: 'zoom'; dir: 1 | -1 };

/** A move with a number that changes every time, so the same move twice is two moves. */
export interface CameraCommand {
  seq: number;
  move: CameraMove;
  /** Those asked for just before, oldest first, when this one goes on from them: whichever have not been run yet come first. */
  behind?: readonly CameraCommand[];
}

/**
 * True when `command` has not been run yet. `lastSeq` is the seq of the last command run, or the seq the
 * rig found when it was mounted: a rig mounted again (scene rebuilt) does not replay the old command.
 */
export function isNewCommand(command: CameraCommand | null | undefined, lastSeq: number): boolean {
  if (!command || !Number.isFinite(command.seq)) return false;
  return !Number.isFinite(lastSeq) || command.seq > lastSeq;
}
