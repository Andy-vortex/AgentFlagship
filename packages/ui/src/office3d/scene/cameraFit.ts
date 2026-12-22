// Framing the default view of the 3D office (three only, no React): which part of the building the default
// view shows and the camera pose that fits it below the toolbar. Covered by test/office3d/cameraFit.test.ts;
// scene/CameraRig.tsx applies the results.
import * as THREE from 'three';
import { DEFAULT_DIR as DIR, DEFAULT_TARGET, clampTarget, zoomRange, type DistanceRange } from '../logic/cameraControl.ts';
import type { Bounds, OfficePlan } from '../logic/officePlan.ts';

const DIR3 = new THREE.Vector3(DIR.x, DIR.y, DIR.z);
/** Share of the free part of the view the framed part of the building may use. */
export const HOME_FILL = 0.94;
/** Heights kept in the picture: the underside of the slab to the top of the walls. */
export const FRAME_Y: Readonly<{ min: number; max: number }> = Object.freeze({ min: -0.1, max: 1.25 });
/** Height of a standing person (room units). */
export const PERSON_HEIGHT = 0.8;
/** The default view does not show a standing person smaller than this (CSS px) when a closer frame exists. */
export const MIN_PERSON_PX = 34;

export type FramedRoom = Pick<OfficePlan, 'halfW' | 'halfD' | 'level' | 'zones'>;

export interface FrameOptions {
  /** Share of the view (0–1) the framed part may use. */
  fill?: number;
  /** Share of the view's height (0–0.5) covered at the top (the toolbar); the frame sits below it. */
  coverTop?: number;
}

/** Somebody to look at: where they are, or are on their way to; `dressed`: being dressed, so from closer. */
export interface PersonFocus { x: number; z: number; dressed: boolean }

/**
 * When the camera has to move to a person anew: somebody else, or the same one comes to be dressed, goes somewhere else
 * while being dressed, or is done. Somebody whose card is open may wander about without the picture following.
 */
export function focusKey(id: string | null, at: PersonFocus | null): string {
  return !id ? '' : at?.dressed ? `${id} dressed at ${at.x},${at.z}` : id;
}

/** Room a person takes with their arms a little out, a hat, or a wheelchair (room units). */
export const PERSON_BOX = { half: 0.36, height: 1.05 } as const;
/** Share of the usual distance the camera goes in to somebody whose card is open, or who is being dressed. */
const PERSON_NEAR = { card: 0.6, dressed: 0.45 } as const;

export interface PersonView {
  /** From the target to the camera, length 1. */
  dir: THREE.Vector3;
  fovDeg: number;
  widthPx: number;
  heightPx: number;
  /** Covered by a card or panel on the right. */
  insetPx: number;
  /** Distance that shows the whole room, and the closest allowed. */
  fullDistance: number;
  minDistance: number;
  room: { halfW: number; halfD: number };
}

/** The pose that shows a whole person in the middle of what the card or panel leaves free. */
export function personPose(at: PersonFocus, v: PersonView): { target: THREE.Vector3; distance: number } {
  const perPx = (2 * Math.tan(THREE.MathUtils.degToRad(v.fovDeg) / 2)) / Math.max(1, v.heightPx);
  const free = Math.max(1, v.widthPx - v.insetPx);
  // In a narrow gap from farther away, so that nobody is cut off at its sides.
  const wide = (2.6 * PERSON_BOX.half) / (free * perPx);
  const distance = Math.max(v.minDistance, wide, v.fullDistance * (at.dressed ? PERSON_NEAR.dressed : PERSON_NEAR.card));
  const right = new THREE.Vector3(v.dir.z, 0, -v.dir.x).normalize();
  const aim = new THREE.Vector3(at.x, 0.45, at.z).addScaledVector(right, (v.insetPx / 2) * perPx * distance);
  const t = clampTarget(aim, v.room);
  return { target: new THREE.Vector3(t.x, t.y, t.z), distance };
}

/** The whole building as bounds in room coordinates. */
export function wholeRoom(room: { halfW: number; halfD: number }): Bounds {
  return { minX: -room.halfW, maxX: room.halfW, minZ: -room.halfD, maxZ: room.halfD };
}

/** The eight corners of `frame` between FRAME_Y.min and FRAME_Y.max. */
export function frameCorners(frame: Bounds): THREE.Vector3[] {
  const out: THREE.Vector3[] = [];
  for (const x of [frame.minX, frame.maxX]) {
    for (const z of [frame.minZ, frame.maxZ]) {
      for (const y of [FRAME_Y.min, FRAME_Y.max]) out.push(new THREE.Vector3(x, y, z));
    }
  }
  return out;
}

const clamp = (v: number, lo: number, hi: number): number => Math.min(hi, Math.max(lo, v));

/** Projected extent of the corners for a camera `distance` from `target` in the default direction. */
function extent(cam: THREE.PerspectiveCamera, target: THREE.Vector3, distance: number, corners: readonly THREE.Vector3[]) {
  const p = new THREE.Vector3();
  cam.position.copy(target).addScaledVector(DIR3, distance);
  cam.lookAt(target);
  cam.updateMatrixWorld();
  let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity;
  for (const c of corners) {
    p.copy(c).project(cam);
    minX = Math.min(minX, p.x); maxX = Math.max(maxX, p.x);
    minY = Math.min(minY, p.y); maxY = Math.max(maxY, p.y);
  }
  return { minX, maxX, minY, maxY };
}

/**
 * Camera pose from the default direction that shows `frame` as large as fits in the free part of a view of
 * this aspect (below `coverTop`), centred in it. A few rounds of "fit, then re-centre" settle within a pixel.
 */
export function frameView(aspect: number, fovDeg: number, frame: Bounds, options: FrameOptions = {}): { target: THREE.Vector3; distance: number } {
  const fill = clamp(options.fill ?? HOME_FILL, 0.1, 1);
  const top = clamp(Number.isFinite(options.coverTop) ? (options.coverTop as number) : 0, 0, 0.5);
  // The free part of the view in normalised device coordinates: y from -1 to 1 - 2 * top.
  const midY = -top;
  const halfY = 1 - top;
  const corners = frameCorners(frame);
  const cam = new THREE.PerspectiveCamera(fovDeg, Math.max(0.3, aspect), 0.1, 200);
  const target = new THREE.Vector3((frame.minX + frame.maxX) / 2, DEFAULT_TARGET.y, (frame.minZ + frame.maxZ) / 2);
  const right = new THREE.Vector3();
  const up = new THREE.Vector3();
  const fits = (d: number) => {
    const e = extent(cam, target, d, corners);
    return e.minX >= -fill && e.maxX <= fill && e.minY >= midY - fill * halfY && e.maxY <= midY + fill * halfY;
  };
  let distance = 10;
  for (let round = 0; round < 4; round++) {
    let lo = 1;
    let hi = 120;
    for (let i = 0; i < 26; i++) {
      const mid = (lo + hi) / 2;
      if (fits(mid)) hi = mid;
      else lo = mid;
    }
    distance = hi;
    const e = extent(cam, target, distance, corners);
    const halfH = distance * Math.tan(THREE.MathUtils.degToRad(fovDeg) / 2);
    right.setFromMatrixColumn(cam.matrixWorld, 0);
    up.setFromMatrixColumn(cam.matrixWorld, 1);
    target
      .addScaledVector(right, ((e.minX + e.maxX) / 2) * halfH * cam.aspect)
      .addScaledVector(up, ((e.minY + e.maxY) / 2 - midY) * halfH);
  }
  return { target, distance };
}

/** Height in CSS px of a standing person in the middle of a view `heightPx` tall, the camera `distance` away. */
export function personPx(distance: number, fovDeg: number, heightPx: number): number {
  const along = PERSON_HEIGHT * Math.sqrt(1 - DIR.y * DIR.y); // seen from above, a standing person is foreshortened
  return (along * heightPx) / (2 * distance * Math.tan(THREE.MathUtils.degToRad(fovDeg) / 2));
}

/**
 * What the default view frames: the whole building, unless that shows a standing person smaller than
 * MIN_PERSON_PX at L5–L6; then the main building without the column on the right (lobby, executive offices),
 * which the zone keys 7 and 8 and zooming out still reach.
 */
export function homeFrame(plan: FramedRoom, aspect: number, fovDeg: number, heightPx: number, coverTop = 0): Bounds {
  const whole = wholeRoom(plan);
  const lobby = plan.zones.lobby;
  if (plan.level < 5 || !lobby) return whole;
  if (personPx(frameView(aspect, fovDeg, whole, { coverTop }).distance, fovDeg, heightPx) >= MIN_PERSON_PX) return whole;
  return { ...whole, maxX: lobby.bounds.minX };
}

/** The default pose for a view `widthPx` × `heightPx` with `coverTopPx` covered at the top, and its zoom range. */
export function homePose(plan: FramedRoom, widthPx: number, heightPx: number, fovDeg: number, coverTopPx = 0):
  { frame: Bounds; target: THREE.Vector3; distance: number; range: DistanceRange } {
  const h = Math.max(1, heightPx);
  const aspect = Math.max(1, widthPx) / h;
  const coverTop = clamp(coverTopPx / h, 0, 0.5);
  const frame = homeFrame(plan, aspect, fovDeg, h, coverTop);
  const { target, distance } = frameView(aspect, fovDeg, frame, { coverTop });
  // Zooming out always reaches the whole building, even when the default view shows only part of it.
  const whole = frameView(aspect, fovDeg, wholeRoom(plan), { coverTop }).distance;
  return { frame, target, distance, range: zoomRange(Math.max(distance, whole)) };
}

/** Distance in CSS pixels from the left edge of the view to the leftmost corner of `frame` in this pose. */
export function frameLeftPx(aspect: number, fovDeg: number, frame: Bounds, target: THREE.Vector3, distance: number, widthPx: number): number {
  const cam = new THREE.PerspectiveCamera(fovDeg, Math.max(0.3, aspect), 0.1, 200);
  return ((extent(cam, target, distance, frameCorners(frame)).minX + 1) / 2) * widthPx;
}
