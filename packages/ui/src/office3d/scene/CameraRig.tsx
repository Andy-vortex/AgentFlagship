// One default three-quarter view; gentle orbit, pan and zoom within limits; soft moves to a person, a
// zone (keys 1–8) and back. Frames below the toolbar; at L5–L6 frames the main building when people would
// look too small (scene/cameraFit.ts). The limits and keyboard steps are plain numbers in logic/cameraControl.ts.
import { useEffect, useRef, useState } from 'react';
import { useFrame, useThree } from '@react-three/fiber';
import * as THREE from 'three';
import { OrbitControls } from 'three/examples/jsm/controls/OrbitControls.js';
import { FRAME_ORDER } from './frameOrder.ts';
import { easeInOutCubic } from '../logic/motion.ts';
import {
  DEFAULT_DIR as DIR, DEFAULT_TARGET, ORBIT_LIMITS, ORBIT_STEP, PAN_STEP,
  anglesOf, clampTarget, heldTarget, isNewCommand, orbitStep, panStep, zoneView, zoomStep,
  type CameraCommand, type CameraFocus,
} from '../logic/cameraControl.ts';
import type { CameraOrder } from '../hooks/useCameraOrders.ts';
import { cameraTurns } from '../logic/cameraTurns.ts';
import type { OfficePlan } from '../logic/officePlan.ts';
import { focusKey, frameLeftPx, frameView, homePose, personPose, type PersonFocus } from './cameraFit.ts';
import { useSceneRuntime } from './sceneContext';

/** Direction from the target to the camera: front right, above. */
const DEFAULT_DIR = new THREE.Vector3(DIR.x, DIR.y, DIR.z);
const MOVE_SECONDS = 0.8;
/** A key press (turn, move, zoom) is a short glide rather than the long move to a person or zone. */
const NUDGE_SECONDS = 0.25;
export interface RoomSize { halfW: number; halfD: number }

/** Corners of the room including its walls and the floating slab; the default view keeps all of them in frame. */
function roomCorners(room: RoomSize): THREE.Vector3[] {
  const out: THREE.Vector3[] = [];
  for (const x of [-room.halfW - 0.1, room.halfW + 0.1]) {
    for (const z of [-room.halfD - 0.1, room.halfD + 0.1]) {
      for (const y of [-0.2, 1.3]) out.push(new THREE.Vector3(x, y, z));
    }
  }
  return out;
}
/** Share of the view the room may use in the default pose (the rest is breathing room). */
const FILL = 0.88;
/** With a card or panel open the room may get at most this much smaller than in the full view. */
const MAX_SHRINK = 1.1;

function fitsAt(cam: THREE.PerspectiveCamera, target: THREE.Vector3, d: number, p: THREE.Vector3, corners: readonly THREE.Vector3[]): { ok: boolean; cx: number; cy: number } {
  cam.position.copy(target).addScaledVector(DEFAULT_DIR, d);
  cam.lookAt(target);
  cam.updateMatrixWorld();
  let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity;
  for (const c of corners) {
    p.copy(c).project(cam);
    minX = Math.min(minX, p.x); maxX = Math.max(maxX, p.x);
    minY = Math.min(minY, p.y); maxY = Math.max(maxY, p.y);
  }
  return { ok: minX >= -FILL && maxX <= FILL && minY >= -FILL && maxY <= FILL, cx: (minX + maxX) / 2, cy: (minY + maxY) / 2 };
}

/**
 * Default pose for a view of this aspect ratio: the room centred in the view and as large as fits
 * with a margin. A few rounds of "fit, then re-centre" settle within a pixel.
 */
export function defaultView(aspect: number, fovDeg: number, room: RoomSize): { target: THREE.Vector3; distance: number } {
  const corners = roomCorners(room);
  const cam = new THREE.PerspectiveCamera(fovDeg, Math.max(0.3, aspect), 0.1, 100);
  const p = new THREE.Vector3();
  const target = new THREE.Vector3(DEFAULT_TARGET.x, DEFAULT_TARGET.y, DEFAULT_TARGET.z);
  const right = new THREE.Vector3();
  const up = new THREE.Vector3();
  let distance = 10;
  for (let round = 0; round < 4; round++) {
    let lo = 3;
    let hi = 60;
    for (let i = 0; i < 24; i++) {
      const mid = (lo + hi) / 2;
      if (fitsAt(cam, target, mid, p, corners).ok) hi = mid;
      else lo = mid;
    }
    distance = hi;
    const { cx, cy } = fitsAt(cam, target, distance, p, corners);
    const halfH = distance * Math.tan(THREE.MathUtils.degToRad(fovDeg) / 2);
    right.setFromMatrixColumn(cam.matrixWorld, 0);
    up.setFromMatrixColumn(cam.matrixWorld, 1);
    target.addScaledVector(right, cx * halfH * cam.aspect).addScaledVector(up, cy * halfH);
  }
  return { target, distance };
}

/** Smallest gap in CSS pixels kept between the room and the left edge of the view when a panel is open. */
const EDGE_PX = 16;

/** The most the first frame of a move counts for. */
const FIRST_FRAME_SECONDS = 0.1;

/** Less than this is no move: the controls reckon the place anew in each frame, which rounds it. One pixel of a drag is more. */
const STILL = 1e-3;

interface Tween {
  fromTarget: THREE.Vector3; toTarget: THREE.Vector3; fromPos: THREE.Vector3; toPos: THREE.Vector3; t: number;
  seconds: number;
  /** Drawn at least once, so the time since the last frame is time this move has taken. */
  underway: boolean;
  /** What the camera shows once the move is done. */
  focus: CameraFocus;
  /** CameraReport.view of the view it was reckoned for. */
  view: string;
}

/** What the camera shows after a move, for the view's `data-camera-*` attributes and tests. */
export interface CameraReport {
  focus: CameraFocus;
  /** Where the middle of the picture is on the floor. */
  x: number;
  z: number;
  distance: number;
  /**
   * The view this was reckoned for: its size and the height the toolbar covers, as in `1440x900+58`. After a resize it stays
   * the old one until the camera has arrived for the new size, also when it then shows the same as before.
   */
  view: string;
}

interface CameraRigProps {
  /** Id of the person to look at (card open), or null for the default view. */
  focusId: string | null;
  /** Where that person is or goes to, and whether they are being dressed there (cameraFit.ts personPose). */
  focusAt?: PersonFocus | null;
  /** Incremented to go back to the default view. */
  resetToken: number;
  /**
   * Width in CSS pixels covered by a card or panel on the right. The room keeps (nearly) its scale and
   * moves into what is left.
   */
  insetRight: number;
  /** Height in CSS pixels covered by the toolbar at the top. */
  insetTop?: number;
  room: RoomSize & Pick<OfficePlan, 'level' | 'zones'>;
  /** A zone jump or a keyboard turn, move or zoom; a new `seq` runs it. */
  command?: CameraCommand | null;
  /** The numbers all of these were asked for with (logic/cameraTurns.ts): the last one asked for has the camera. */
  order?: CameraOrder;
  /** Called when a move has finished (at once with reduced motion) and when the user stops dragging. */
  onReport?: (report: CameraReport) => void;
}

const Y_AXIS = new THREE.Vector3(0, 1, 0);

export function CameraRig({ focusId, focusAt = null, resetToken, insetRight, insetTop = 0, room, command, order, onReport }: CameraRigProps) {
  const runtime = useSceneRuntime();
  const camera = useThree(s => s.camera) as THREE.PerspectiveCamera;
  const gl = useThree(s => s.gl);
  const size = useThree(s => s.size);
  const invalidate = useThree(s => s.invalidate);
  const tween = useRef<Tween | null>(null);
  const userMoved = useRef(false);
  const dragging = useRef(false);
  /** While the picture is pressed: how all was before. A press that moves nothing (a click) leaves the camera as it was; a glide it held up goes on. */
  const press = useRef<{ turn: number; moved: boolean; glide: Tween | null; target: THREE.Vector3; position: THREE.Vector3 } | null>(null);
  /** Where the target was before the hand had it: the hand takes it no further out of the room than that. */
  const from = useRef(new THREE.Vector3());
  /** The number of the command whose view the camera is at or on its way to; 0: somebody else had the camera since. */
  const sent = useRef(0);
  // A rebuilt scene (lost WebGL context, error boundary retry) mounts a new rig while the view still holds the last command: that
  // one counts as already done, so the camera starts from the default view.
  const [ownTurns] = useState(() => cameraTurns(command?.seq));
  const turns = order?.turns ?? ownTurns;
  const controlsRef = useRef<OrbitControls | null>(null);
  const report = useRef(onReport);
  useEffect(() => {
    report.current = onReport;
  }, [onReport]);
  const inset = Math.max(0, Math.min(insetRight, size.width * 0.5));
  const top = Math.max(0, Math.min(insetTop, size.height * 0.5));

  const viewNow = `${Math.round(size.width)}x${Math.round(size.height)}+${Math.round(top)}`;
  const tell = (controls: OrbitControls, focus: CameraFocus, view = viewNow) => {
    report.current?.({
      focus,
      view,
      x: Math.round(controls.target.x * 100) / 100,
      z: Math.round(controls.target.z * 100) / 100,
      distance: Math.round(camera.position.distanceTo(controls.target) * 100) / 100,
    });
  };

  /** World offset that moves the picture left by half the covered width. */
  const sideShift = (distance: number, px: number) => {
    const right = new THREE.Vector3().crossVectors(Y_AXIS, DEFAULT_DIR).normalize();
    const worldPerPx = (2 * distance * Math.tan(THREE.MathUtils.degToRad(camera.fov) / 2)) / Math.max(1, size.height);
    return right.multiplyScalar(px * worldPerPx);
  };

  const defaultPose = (controls: OrbitControls) => {
    const h = Math.max(1, size.height);
    const home = homePose(room, size.width, h, camera.fov, top);
    let { target, distance } = home;
    if (inset > 0) {
      // Keep the scale of the full view (at most a little smaller) and slide the frame into the free part.
      const narrow = frameView((size.width - inset) / h, camera.fov, home.frame, { coverTop: top / h });
      distance = Math.min(narrow.distance, home.distance * MAX_SHRINK);
      // Slide left by half the covered width, but never past the left edge of the view: a frame that still
      // does not fit runs under the (translucent) panel instead of being cut off on the left.
      const room0 = frameLeftPx(size.width / h, camera.fov, home.frame, home.target, distance, size.width);
      const shiftPx = Math.max(0, Math.min(inset / 2, room0 - EDGE_PX));
      target = home.target.clone().add(sideShift(distance, shiftPx));
    }
    controls.minDistance = home.range.min;
    controls.maxDistance = home.range.max;
    return { target, pos: target.clone().addScaledVector(DEFAULT_DIR, distance), distance, fullDistance: home.distance, range: home.range };
  };

  /** The target inside the room (logic/cameraControl.ts clampTarget). */
  const inRoom = (v: THREE.Vector3) => {
    const c = clampTarget(v, room);
    return new THREE.Vector3(c.x, c.y, c.z);
  };

  /** From where the camera is; with reduced motion it is there with its first frame. */
  const glideTo = (controls: OrbitControls, target: THREE.Vector3, pos: THREE.Vector3, focus: CameraFocus, seconds: number): Tween => ({
    fromTarget: controls.target.clone(), toTarget: target, fromPos: camera.position.clone(), toPos: pos, t: runtime.reducedMotion ? 1 : 0, seconds, underway: false, focus, view: viewNow,
  });

  const moveTo = (controls: OrbitControls, target: THREE.Vector3, pos: THREE.Vector3, focus: CameraFocus, seconds = MOVE_SECONDS) => {
    stopGliding(controls);
    if (runtime.reducedMotion) {
      tween.current = null;
      controls.target.copy(target);
      from.current.copy(target);
      camera.position.copy(pos);
      controls.update();
      invalidate();
      tell(controls, focus);
      return;
    }
    tween.current = glideTo(controls, target, pos, focus, seconds);
    runtime.setMoving('camera', true);
    invalidate();
  };

  /** What is left of a drag that was let go of (OrbitControls damping) does not push the camera off the way it is sent now. */
  const stopGliding = (controls: OrbitControls) => {
    if (!controls.enableDamping) return;
    const target = controls.target.clone();
    const position = camera.position.clone();
    controls.enableDamping = false;
    controls.update();
    controls.enableDamping = true;
    controls.target.copy(target);
    camera.position.copy(position);
  };

  /** Sends the camera there. What was asked for before the hand took hold (`held`) sets off when that lets go, unless it has turned the picture by then. */
  const send = (controls: OrbitControls, held: boolean, moved: boolean, target: THREE.Vector3, pos: THREE.Vector3, focus: CameraFocus, seconds = MOVE_SECONDS) => {
    if (press.current) press.current.moved = moved;
    if (held && press.current) {
      press.current.glide = glideTo(controls, target, pos, focus, seconds);
      return;
    }
    userMoved.current = moved;
    moveTo(controls, target, pos, focus, seconds);
  };

  // Orbit controls, limited to gentle turns, pans inside the room and zoom around the default view.
  useEffect(() => {
    const controls = new OrbitControls(camera, gl.domElement);
    // Right drag or Shift + drag moves along the floor; the frame loop keeps the target inside the room.
    controls.enablePan = true;
    controls.screenSpacePanning = false;
    controls.enableDamping = !runtime.reducedMotion;
    controls.dampingFactor = 0.09;
    controls.rotateSpeed = 0.5;
    controls.zoomSpeed = 0.6;
    controls.minPolarAngle = ORBIT_LIMITS.minPolar;
    controls.maxPolarAngle = ORBIT_LIMITS.maxPolar;
    controls.minAzimuthAngle = ORBIT_LIMITS.minAzimuth;
    controls.maxAzimuthAngle = ORBIT_LIMITS.maxAzimuth;
    controlsRef.current = controls;
    const pose = defaultPose(controls);
    controls.target.copy(pose.target);
    camera.position.copy(pose.pos);
    controls.update();
    from.current.copy(controls.target);
    invalidate();
    tell(controls, 'home');
    const start = () => {
      if (!dragging.current) {
        press.current = { turn: turns.hand(), moved: userMoved.current, glide: tween.current, target: controls.target.clone(), position: camera.position.clone() };
        from.current.copy(controls.target);
      }
      dragging.current = true;
      userMoved.current = true;
      tween.current = null;
      runtime.setMoving('camera', true);
      invalidate();
    };
    const end = () => {
      dragging.current = false;
      const before = press.current;
      press.current = null;
      if (before && before.target.distanceTo(controls.target) < STILL && before.position.distanceTo(camera.position) < STILL) {
        userMoved.current = before.moved;
        if (!tween.current && before.glide) tween.current = { ...before.glide, underway: false };
      } else {
        sent.current = 0;
        if (before) turns.carriedOut(before.turn);
        tell(controls, 'free');
      }
      invalidate();
    };
    const change = () => invalidate();
    controls.addEventListener('start', start);
    controls.addEventListener('end', end);
    controls.addEventListener('change', change);
    return () => {
      controls.removeEventListener('start', start);
      controls.removeEventListener('end', end);
      controls.removeEventListener('change', change);
      controls.dispose();
      controlsRef.current = null;
      runtime.setMoving('camera', false);
    };
    // defaultPose reads the size at creation; later sizes are handled by the effect below.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [camera, gl, runtime, turns, invalidate]);

  // Back to the framed default whenever the view size or the covered width changes, unless the user
  // moved the camera or a person is in focus.
  useEffect(() => {
    const controls = controlsRef.current;
    if (!controls || userMoved.current || focusId) return;
    const pose = defaultPose(controls);
    moveTo(controls, pose.target, pose.pos, 'home');
    // defaultPose and moveTo read size, inset and the room, which are the dependencies.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [size.width, size.height, inset, top, room.halfW, room.halfD, room.level]);

  /** Where the camera is going, if it is; for something the hand holds up, where it was going when that took hold. */
  const goal = (held: boolean) => tween.current ?? (held ? press.current?.glide : null);

  const goHome = (controls: OrbitControls, held: boolean) => {
    sent.current = 0;
    const pose = defaultPose(controls);
    send(controls, held, false, pose.target, pose.pos, 'home');
  };

  // Look at a person: closer, with the person in the part of the view the card leaves free.
  const goToPerson = (controls: OrbitControls, held: boolean, at: PersonFocus) => {
    // As the camera looks, or will when it is where it was going.
    const glide = goal(held);
    const dir = (glide ? glide.toPos.clone().sub(glide.toTarget) : camera.position.clone().sub(controls.target)).normalize();
    const fullDistance = defaultPose(controls).fullDistance;
    const { target, distance } = personPose(at, {
      dir, fovDeg: camera.fov, heightPx: size.height, insetPx: inset, fullDistance, minDistance: controls.minDistance, room,
    });
    sent.current = 0;
    send(controls, held, true, target, target.clone().addScaledVector(dir, distance), 'person');
  };

  // Zone keys and keyboard turns, moves and zoom. A press during a glide starts from where the glide was
  // going, so pressing a key three times turns three steps.
  const run = (controls: OrbitControls, held: boolean, { seq, move }: CameraCommand) => {
    if (move.kind === 'zone' && move.follows !== undefined && move.follows !== sent.current) return;
    sent.current = seq;
    const glide = goal(held);
    const fromTarget = glide ? glide.toTarget.clone() : controls.target.clone();
    const fromPos = glide ? glide.toPos.clone() : camera.position.clone();
    const range = defaultPose(controls).range;
    if (move.kind === 'zone') {
      const h = Math.max(1, size.height);
      const view = zoneView(move.bounds, { aspect: (size.width - inset) / h, fovDeg: camera.fov, range, coverTop: top / h });
      if (!view) return;
      const target = inRoom(new THREE.Vector3(view.target.x, view.target.y, view.target.z).add(sideShift(view.distance, inset / 2)));
      // The camera goes along with what it shows, but not from under the hand.
      send(controls, held || (move.follows !== undefined && dragging.current), true, target, target.clone().addScaledVector(DEFAULT_DIR, view.distance), move.focus ?? move.zone);
      return;
    }
    const offset = fromPos.clone().sub(fromTarget);
    if (move.kind === 'orbit') {
      const o = orbitStep(offset, move.azimuth * ORBIT_STEP, move.polar * ORBIT_STEP, ORBIT_LIMITS, range.max);
      send(controls, held, true, fromTarget, fromTarget.clone().add(new THREE.Vector3(o.x, o.y, o.z)), 'free', NUDGE_SECONDS);
    } else if (move.kind === 'pan') {
      const t = panStep(fromTarget, anglesOf(offset).azimuth, move.right * PAN_STEP, move.forward * PAN_STEP, room);
      const target = new THREE.Vector3(t.x, t.y, t.z);
      send(controls, held, true, target, target.clone().add(offset), 'free', NUDGE_SECONDS);
    } else {
      const distance = zoomStep(offset.length(), move.dir, range);
      const dir = offset.lengthSq() > 0 ? offset.clone().normalize() : DEFAULT_DIR.clone();
      send(controls, held, true, fromTarget, fromTarget.clone().addScaledVector(dir, distance), 'free', NUDGE_SECONDS);
    }
  };

  // Whatever sends the camera somewhere comes through here, in the order it was asked for (logic/cameraTurns.ts); what comes after
  // a later one was carried out is late, and nothing is done. `focus` changes for the same person when somebody whose card was
  // open comes to be dressed, for they stand somewhere else then (focusKey). Closing the card returns to the default view.
  const focus = focusKey(focusId, focusAt);
  const seq = command?.seq ?? 0;
  const seen = useRef<{ focus: string; id: string | null; reset: number } | null>(null);
  useEffect(() => {
    const controls = controlsRef.current;
    const unnumbered = Math.max(seq, turns.done);
    // A new rig looks at whoever is looked at, and goes home when that was asked for while there was none.
    const was = seen.current ?? { focus: '', id: null, reset: order && order.reset > turns.done ? -1 : resetToken };
    const focusTurn = seen.current ? order?.focus ?? unnumbered : Math.max(order?.focus ?? 0, turns.done);
    seen.current = { focus, id: focusId, reset: resetToken };
    if (!controls) return;
    const asked: Array<{ turn: number; go: (held: boolean) => void }> = [];
    if (focus && focusAt && focus !== was.focus) asked.push({ turn: focusTurn, go: held => goToPerson(controls, held, focusAt) });
    if (resetToken !== was.reset) asked.push({ turn: order?.reset ?? unnumbered, go: held => goHome(controls, held) });
    for (const c of command ? [...(command.behind ?? []), command] : []) if (isNewCommand(c, turns.done)) asked.push({ turn: c.seq, go: held => run(controls, held, c) });
    if (was.id && !focusId) asked.push({ turn: focusTurn, go: held => goHome(controls, held) });
    for (const { turn, go } of asked.sort((a, b) => a.turn - b.turn)) {
      if (turn < turns.done) continue;
      go(press.current !== null && turn < press.current.turn);
      turns.carriedOut(turn);
    }
    // Each runs once, with what the other values are at that moment.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [focus, focusId, resetToken, seq]);

  const scratch = useRef(new THREE.Vector3());
  useFrame((_, delta) => {
    const controls = controlsRef.current;
    if (!controls) return;
    // With reduced motion the view stops where the hand lets go (no gliding on).
    controls.enableDamping = !runtime.reducedMotion;
    const tw = tween.current;
    if (tw) {
      // By the clock, so a move ends in time however few frames there are; after a long gap (another tab, a machine that hung) it
      // is simply there. Only its first frame counts for little: the view draws on demand, and the time since the frame before it
      // may be the whole rest before the move.
      tw.t = Math.min(1, tw.t + (tw.underway ? delta : Math.min(delta, FIRST_FRAME_SECONDS)) / tw.seconds);
      tw.underway = true;
      const k = easeInOutCubic(tw.t);
      controls.target.lerpVectors(tw.fromTarget, tw.toTarget, k);
      camera.position.lerpVectors(tw.fromPos, tw.toPos, k);
      if (tw.t >= 1) {
        tween.current = null;
        from.current.copy(controls.target);
        tell(controls, tw.focus, tw.view);
      }
    }
    const changed = controls.update();
    if (!tw && (changed || dragging.current)) {
      // A drag (or the glide after it) never takes the room out of the picture: keep the target inside it
      // and move the camera along by the same amount. Where a move has ended is where it was sent: only the hand is held back.
      const t = controls.target;
      const c = heldTarget(t, from.current, room);
      if (c.x !== t.x || c.y !== t.y || c.z !== t.z) {
        const shift = scratch.current.set(c.x - t.x, c.y - t.y, c.z - t.z);
        t.add(shift);
        camera.position.add(shift);
        camera.lookAt(t);
      }
    }
    runtime.setMoving('camera', Boolean(tween.current) || dragging.current || changed);
  }, FRAME_ORDER.camera);

  return null;
}
