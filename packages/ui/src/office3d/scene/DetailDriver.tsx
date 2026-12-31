// Watches how close the camera is to every person and desk ornament and says who is drawn in full
// (logic/detail.ts decides). Works only on frames where the camera or somebody moved. What it decides is what this very
// frame draws: it comes right after the camera (FRAME_ORDER), and everybody has changed before the next one has its turn.
import { useMemo, useRef, useSyncExternalStore } from 'react';
import { flushSync, useFrame, useThree } from '@react-three/fiber';
import * as THREE from 'three';
import { mostNear, nearIds, type Detail, type DetailPoint } from '../logic/detail.ts';
import type { OfficePlan } from '../logic/officePlan.ts';
import { FRAME_ORDER } from './frameOrder.ts';
import { homePose, personPx } from './cameraFit.ts';
import { useSceneRuntime } from './sceneContext';

const REACH = 0.3;
const frustum = new THREE.Frustum();
const matrix = new THREE.Matrix4();
const ball = new THREE.Sphere(new THREE.Vector3(), REACH);

/** The version of person `id` (or ornament `desk:<id>`) to draw now. */
export function useDetail(id: string): Detail {
  const runtime = useSceneRuntime();
  return useSyncExternalStore(runtime.onNear, () => (runtime.isNear(id) ? 'near' : 'far'));
}

export function DetailDriver({ plan, insetTop }: { plan: OfficePlan; insetTop: number }) {
  const runtime = useSceneRuntime();
  const { width, height } = useThree(s => s.size);
  const fov = (useThree(s => s.camera) as THREE.PerspectiveCamera).fov;
  const view = useMemo(() => ({ home: homePose(plan, width, height, fov, insetTop).distance, pxAtOne: personPx(1, fov, height) }), [plan, width, height, fov, insetTop]);
  const seen = useRef({ camera: new THREE.Vector3(Infinity, 0, 0), turn: new THREE.Quaternion(), view, count: -1, busy: false });
  const last = useRef({ people: new Set<string>(), ornaments: new Set<string>() });
  useFrame(({ camera }) => {
    const s = seen.current;
    const count = runtime.people.size + runtime.ornaments.size;
    // People walk after this in a frame, so where they stopped is known in the one after.
    const wasBusy = s.busy;
    s.busy = runtime.busy;
    if (!s.busy && !wasBusy && s.view === view && s.count === count && s.camera.distanceToSquared(camera.position) < 1e-8 && Math.abs(s.turn.dot(camera.quaternion)) > 1 - 1e-9) return;
    s.camera.copy(camera.position);
    s.turn.copy(camera.quaternion);
    s.view = view;
    s.count = count;
    camera.updateMatrixWorld();
    frustum.setFromProjectionMatrix(matrix.multiplyMatrices(camera.projectionMatrix, camera.matrixWorldInverse));
    /** A point on the floor or the desk; half a person around it counts as in the picture. */
    const point = (id: string, at: THREE.Vector3): DetailPoint => {
      ball.center.set(at.x, at.y + REACH, at.z);
      return { id, distance: camera.position.distanceTo(at), seen: frustum.intersectsSphere(ball) };
    };
    const most = mostNear(plan.level);
    const people: DetailPoint[] = [];
    for (const [id, p] of runtime.people) people.push(point(id, p.group.position));
    const ornaments: DetailPoint[] = [];
    for (const [id, p] of runtime.ornaments) ornaments.push(point(id, p as THREE.Vector3));
    last.current = { people: nearIds(people, view, last.current.people, most.people), ornaments: nearIds(ornaments, view, last.current.ornaments, most.ornaments) };
    // Without flushSync React would dress them after this frame is drawn.
    flushSync(() => runtime.setNear(new Set([...last.current.people, ...last.current.ornaments])));
  }, FRAME_ORDER.detail);
  return null;
}
