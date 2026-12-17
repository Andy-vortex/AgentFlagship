// One default three-quarter view; gentle orbit and zoom within limits; soft moves to a person and back.
import { useEffect, useRef } from 'react';
import { useFrame, useThree } from '@react-three/fiber';
import * as THREE from 'three';
import { OrbitControls } from 'three/examples/jsm/controls/OrbitControls.js';
import { easeInOutCubic } from '../logic/motion.ts';
import { ROOM } from '../logic/layout.ts';
import { useSceneRuntime } from './sceneContext';

const DEFAULT_TARGET = new THREE.Vector3(0, 0.2, 0.1);
/** Direction from the target to the camera: front right, above. */
const DEFAULT_DIR = new THREE.Vector3(0.5, 0.56, 0.66).normalize();
const AZIMUTH = Math.atan2(DEFAULT_DIR.x, DEFAULT_DIR.z);
const POLAR = Math.acos(DEFAULT_DIR.y);
const MOVE_SECONDS = 0.8;
/** Corners of the room including its walls and the floating slab; the default view keeps all of them in frame. */
const ROOM_CORNERS: readonly THREE.Vector3[] = (() => {
  const out: THREE.Vector3[] = [];
  for (const x of [-ROOM.halfW - 0.1, ROOM.halfW + 0.1]) {
    for (const z of [-ROOM.halfD - 0.1, ROOM.halfD + 0.1]) {
      for (const y of [-0.2, 1.3]) out.push(new THREE.Vector3(x, y, z));
    }
  }
  return out;
})();
/** Share of the view the room may use in the default pose (the rest is breathing room). */
const FILL = 0.9;

function fitsAt(cam: THREE.PerspectiveCamera, target: THREE.Vector3, d: number, p: THREE.Vector3): { ok: boolean; cx: number; cy: number } {
  cam.position.copy(target).addScaledVector(DEFAULT_DIR, d);
  cam.lookAt(target);
  cam.updateMatrixWorld();
  let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity;
  for (const c of ROOM_CORNERS) {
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
export function defaultView(aspect: number, fovDeg: number): { target: THREE.Vector3; distance: number } {
  const cam = new THREE.PerspectiveCamera(fovDeg, Math.max(0.3, aspect), 0.1, 100);
  const p = new THREE.Vector3();
  const target = DEFAULT_TARGET.clone();
  const right = new THREE.Vector3();
  const up = new THREE.Vector3();
  let distance = 10;
  for (let round = 0; round < 4; round++) {
    let lo = 3;
    let hi = 60;
    for (let i = 0; i < 24; i++) {
      const mid = (lo + hi) / 2;
      if (fitsAt(cam, target, mid, p).ok) hi = mid;
      else lo = mid;
    }
    distance = hi;
    const { cx, cy } = fitsAt(cam, target, distance, p);
    const halfH = distance * Math.tan(THREE.MathUtils.degToRad(fovDeg) / 2);
    right.setFromMatrixColumn(cam.matrixWorld, 0);
    up.setFromMatrixColumn(cam.matrixWorld, 1);
    target.addScaledVector(right, cx * halfH * cam.aspect).addScaledVector(up, cy * halfH);
  }
  return { target, distance };
}

interface Tween {
  fromTarget: THREE.Vector3; toTarget: THREE.Vector3; fromPos: THREE.Vector3; toPos: THREE.Vector3; t: number;
}

interface CameraRigProps {
  /** Id of the person to look at (card open), or null for the default view. */
  focusId: string | null;
  /** Incremented to go back to the default view. */
  resetToken: number;
  /** Width in CSS pixels covered by a card or panel on the right; the room is framed in what is left. */
  insetRight: number;
}

const Y_AXIS = new THREE.Vector3(0, 1, 0);

export function CameraRig({ focusId, resetToken, insetRight }: CameraRigProps) {
  const runtime = useSceneRuntime();
  const camera = useThree(s => s.camera) as THREE.PerspectiveCamera;
  const gl = useThree(s => s.gl);
  const size = useThree(s => s.size);
  const invalidate = useThree(s => s.invalidate);
  const tween = useRef<Tween | null>(null);
  const userMoved = useRef(false);
  const dragging = useRef(false);
  const controlsRef = useRef<OrbitControls | null>(null);
  const inset = Math.max(0, Math.min(insetRight, size.width * 0.5));

  /** World offset that moves the picture left by half the covered width. */
  const sideShift = (distance: number) => {
    const right = new THREE.Vector3().crossVectors(Y_AXIS, DEFAULT_DIR).normalize();
    const worldPerPx = (2 * distance * Math.tan(THREE.MathUtils.degToRad(camera.fov) / 2)) / Math.max(1, size.height);
    return right.multiplyScalar((inset / 2) * worldPerPx);
  };

  const defaultPose = (controls: OrbitControls) => {
    const { target, distance } = defaultView((size.width - inset) / Math.max(1, size.height), camera.fov);
    controls.minDistance = Math.min(4.5, distance * 0.5);
    controls.maxDistance = distance * 1.35;
    target.add(sideShift(distance));
    return { target, pos: target.clone().addScaledVector(DEFAULT_DIR, distance), distance };
  };

  const moveTo = (controls: OrbitControls, target: THREE.Vector3, pos: THREE.Vector3) => {
    if (runtime.reducedMotion) {
      tween.current = null;
      controls.target.copy(target);
      camera.position.copy(pos);
      controls.update();
      invalidate();
      return;
    }
    tween.current = { fromTarget: controls.target.clone(), toTarget: target, fromPos: camera.position.clone(), toPos: pos, t: 0 };
    runtime.setMoving('camera', true);
    invalidate();
  };

  // Orbit controls, limited to gentle turns and zoom around the default three-quarter view.
  useEffect(() => {
    const controls = new OrbitControls(camera, gl.domElement);
    controls.enablePan = false;
    controls.enableDamping = true;
    controls.dampingFactor = 0.09;
    controls.rotateSpeed = 0.5;
    controls.zoomSpeed = 0.6;
    controls.minPolarAngle = POLAR - 0.45;
    controls.maxPolarAngle = Math.min(Math.PI / 2 - 0.12, POLAR + 0.3);
    controls.minAzimuthAngle = AZIMUTH - 0.7;
    controls.maxAzimuthAngle = AZIMUTH + 0.7;
    controlsRef.current = controls;
    const pose = defaultPose(controls);
    controls.target.copy(pose.target);
    camera.position.copy(pose.pos);
    controls.update();
    invalidate();
    const start = () => {
      dragging.current = true;
      userMoved.current = true;
      tween.current = null;
      runtime.setMoving('camera', true);
      invalidate();
    };
    const end = () => {
      dragging.current = false;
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
  }, [camera, gl, runtime, invalidate]);

  // Back to the framed default whenever the view size or the covered width changes, unless the user
  // moved the camera or a person is in focus.
  useEffect(() => {
    const controls = controlsRef.current;
    if (!controls || userMoved.current || focusId) return;
    const pose = defaultPose(controls);
    moveTo(controls, pose.target, pose.pos);
    // defaultPose and moveTo read size and inset, which are the dependencies.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [size.width, size.height, inset]);

  // Look at a person: closer, with the person in the part of the view the card leaves free.
  useEffect(() => {
    const controls = controlsRef.current;
    if (!focusId || !controls) return;
    const person = runtime.people.get(focusId);
    if (!person) return;
    const p = person.group.position;
    const dir = camera.position.clone().sub(controls.target).normalize();
    const distance = defaultPose(controls).distance * 0.55;
    const right = new THREE.Vector3().crossVectors(Y_AXIS, dir).normalize();
    const worldPerPx = (2 * distance * Math.tan(THREE.MathUtils.degToRad(camera.fov) / 2)) / Math.max(1, size.height);
    const target = new THREE.Vector3(p.x, 0.45, p.z).addScaledVector(right, (inset / 2) * worldPerPx);
    userMoved.current = true;
    moveTo(controls, target, target.clone().addScaledVector(dir, distance));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [focusId]);

  useEffect(() => {
    const controls = controlsRef.current;
    if (resetToken === 0 || !controls) return;
    userMoved.current = false;
    const pose = defaultPose(controls);
    moveTo(controls, pose.target, pose.pos);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [resetToken]);

  // Closing the card returns to the default view, unless the user had moved the camera before opening it.
  const focusedBefore = useRef<string | null>(null);
  useEffect(() => {
    const controls = controlsRef.current;
    const had = focusedBefore.current;
    focusedBefore.current = focusId;
    if (!controls || !had || focusId) return;
    userMoved.current = false;
    const pose = defaultPose(controls);
    moveTo(controls, pose.target, pose.pos);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [focusId]);

  useFrame((_, delta) => {
    const controls = controlsRef.current;
    if (!controls) return;
    const tw = tween.current;
    if (tw) {
      tw.t = Math.min(1, tw.t + Math.min(delta, 0.1) / MOVE_SECONDS);
      const k = easeInOutCubic(tw.t);
      controls.target.lerpVectors(tw.fromTarget, tw.toTarget, k);
      camera.position.lerpVectors(tw.fromPos, tw.toPos, k);
      if (tw.t >= 1) tween.current = null;
    }
    const changed = controls.update();
    runtime.setMoving('camera', Boolean(tween.current) || dragging.current || changed);
  });

  return null;
}
