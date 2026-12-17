// One default three-quarter view; gentle orbit and zoom within limits; soft moves to a person and back.
import { useEffect, useRef } from 'react';
import { useFrame, useThree } from '@react-three/fiber';
import * as THREE from 'three';
import { OrbitControls } from 'three/examples/jsm/controls/OrbitControls.js';
import { easeInOutCubic } from '../logic/motion.ts';
import { useSceneRuntime } from './sceneContext';

const DEFAULT_TARGET = new THREE.Vector3(0, 0.2, 0.1);
/** Direction from the target to the camera: front right, above. */
const DEFAULT_DIR = new THREE.Vector3(0.5, 0.56, 0.66).normalize();
const AZIMUTH = Math.atan2(DEFAULT_DIR.x, DEFAULT_DIR.z);
const POLAR = Math.acos(DEFAULT_DIR.y);
/** The room should fit this many world units across and deep in the default view. */
const FIT_W = 9.2;
const FIT_H = 6.6;
const MOVE_SECONDS = 0.8;
const FOCUS_DISTANCE = 6.2;

/** Distance at which the whole room fits the view, for the current aspect ratio. */
export function fitDistance(aspect: number, fovDeg: number): number {
  const v = Math.tan(THREE.MathUtils.degToRad(fovDeg) / 2);
  const byHeight = FIT_H / 2 / v;
  const byWidth = FIT_W / 2 / (v * Math.max(0.3, aspect));
  return Math.max(byHeight, byWidth);
}

interface Tween {
  fromTarget: THREE.Vector3; toTarget: THREE.Vector3; fromPos: THREE.Vector3; toPos: THREE.Vector3; t: number;
}

interface CameraRigProps {
  /** Id of the person to look at (card open), or null for the default view. */
  focusId: string | null;
  /** Incremented to go back to the default view. */
  resetToken: number;
}

export function CameraRig({ focusId, resetToken }: CameraRigProps) {
  const runtime = useSceneRuntime();
  const camera = useThree(s => s.camera) as THREE.PerspectiveCamera;
  const gl = useThree(s => s.gl);
  const size = useThree(s => s.size);
  const invalidate = useThree(s => s.invalidate);
  const tween = useRef<Tween | null>(null);
  const userMoved = useRef(false);
  const dragging = useRef(false);

  const controlsRef = useRef<OrbitControls | null>(null);

  const defaultPose = (controls: OrbitControls) => {
    const dist = fitDistance(size.width / Math.max(1, size.height), camera.fov);
    controls.minDistance = Math.min(4.5, dist * 0.5);
    controls.maxDistance = dist * 1.35;
    return { target: DEFAULT_TARGET.clone(), pos: DEFAULT_TARGET.clone().addScaledVector(DEFAULT_DIR, dist) };
  };

  const moveTo = (controls: OrbitControls, target: THREE.Vector3, pos: THREE.Vector3) => {
    if (runtime.reducedMotion) {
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
    controls.target.copy(DEFAULT_TARGET);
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

  // Default view on first mount and whenever the view is resized while the user has not moved the camera.
  useEffect(() => {
    const controls = controlsRef.current;
    if (!controls || userMoved.current || focusId) return;
    const pose = defaultPose(controls);
    controls.target.copy(pose.target);
    camera.position.copy(pose.pos);
    controls.update();
    invalidate();
    // defaultPose reads size and camera; they are in the dependency list through size.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [size.width, size.height]);

  useEffect(() => {
    const controls = controlsRef.current;
    if (!focusId || !controls) return;
    const person = runtime.people.get(focusId);
    if (!person) return;
    const p = person.group.position;
    const dir = camera.position.clone().sub(controls.target).normalize();
    // Keep the person a little left of centre: the card opens on the right.
    const right = new THREE.Vector3().crossVectors(new THREE.Vector3(0, 1, 0), dir).normalize();
    const target = new THREE.Vector3(p.x, 0.4, p.z).addScaledVector(right, size.width > 640 ? 1.1 : 0);
    userMoved.current = true;
    moveTo(controls, target, target.clone().addScaledVector(dir, FOCUS_DISTANCE));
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
