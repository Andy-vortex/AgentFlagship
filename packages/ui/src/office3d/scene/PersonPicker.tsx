// Clicking and hovering people in the 3D office (block PICK1 / SWP1R2): one invisible raycast surface
// sharing logic/arrangePick.ts's box intersection via logic/personPick.ts. No geometry is uploaded and
// no draw call is added; its name (`hit:people`) matches ArrangePicker's `isSomebody` check so depth
// ordering between people and furniture keeps working without a third intersection path.
import { useCallback, useEffect, useMemo, useRef } from 'react';
import { useFrame, useThree, type ThreeEvent } from '@react-three/fiber';
import * as THREE from 'three';
import { CLICK_SLOP_PX, arrangeSession, pickAlong, type ArrangeSession, type Ray } from '../logic/arrangePick.ts';
import { FramePickGate, pickPerson, type PersonPickTarget } from '../logic/personPick.ts';
import { measurePersonLocalBounds, projectBodyScreenRect } from './personBounds.ts';
import { useSceneRuntime, type PersonHandle } from './sceneContext';

interface PersonPickerProps {
  onPick: (id: string) => void;
}

const scratchRayPoint = new THREE.Vector3();

function rayToScreen(ray: Ray, camera: THREE.Camera, size: { width: number; height: number }): { x: number; y: number } | null {
  if (size.width <= 0 || size.height <= 0) return null;
  camera.updateMatrixWorld();
  scratchRayPoint.set(
    ray.origin.x + ray.direction.x,
    ray.origin.y + ray.direction.y,
    ray.origin.z + ray.direction.z,
  ).project(camera);
  if (!Number.isFinite(scratchRayPoint.x) || !Number.isFinite(scratchRayPoint.y)) return null;
  return {
    x: ((scratchRayPoint.x + 1) / 2) * size.width,
    y: ((1 - scratchRayPoint.y) / 2) * size.height,
  };
}

const q4 = (n: number) => Math.round(n * 1e4);

export function PersonPicker({ onPick }: PersonPickerProps) {
  const runtime = useSceneRuntime();
  const camera = useThree(s => s.camera);
  const size = useThree(s => s.size);
  const gl = useThree(s => s.gl);
  const get = useThree(s => s.get);
  const invalidate = useThree(s => s.invalidate);
  const viewRef = useRef({ camera, size });
  useEffect(() => {
    viewRef.current = { camera, size };
  }, [camera, size]);

  const gateRef = useRef(new FramePickGate());
  const frameRef = useRef(0);
  const cursorOwnedRef = useRef(false);
  const sceneVersionRef = useRef(0);
  const prevCamWorldRef = useRef(new THREE.Matrix4());
  const prevCamProjRef = useRef(new THREE.Matrix4());
  const prevArrangeRef = useRef<ArrangeSession | null>(null);
  const handleIdsRef = useRef(new WeakMap<PersonHandle, number>());
  const nextHandleIdRef = useRef(1);

  const setPointerCursor = useCallback((on: boolean) => {
    if (on) {
      document.body.style.cursor = 'pointer';
      cursorOwnedRef.current = true;
    } else if (cursorOwnedRef.current) {
      document.body.style.cursor = '';
      cursorOwnedRef.current = false;
    }
  }, []);

  // Cancel any queued hover ray and release our cursor if the pointer leaves the canvas before the next frame.
  useEffect(() => {
    const targets = new Set<EventTarget>();
    const connected = get().events.connected as EventTarget | null | undefined;
    if (connected && typeof connected.addEventListener === 'function') targets.add(connected);
    if (gl.domElement && typeof gl.domElement.addEventListener === 'function') targets.add(gl.domElement);
    if (targets.size === 0) return;
    const onLeave = () => {
      gateRef.current.clearPending();
      setPointerCursor(false);
    };
    for (const target of targets) {
      target.addEventListener('pointerleave', onLeave);
      target.addEventListener('pointercancel', onLeave);
    }
    return () => {
      for (const target of targets) {
        target.removeEventListener('pointerleave', onLeave);
        target.removeEventListener('pointercancel', onLeave);
      }
    };
  }, [get, gl, setPointerCursor]);

  const sceneKey = useCallback((cam: THREE.Camera, viewSize: { width: number; height: number }): string => {
    if (!cam.matrixWorld.equals(prevCamWorldRef.current)) {
      prevCamWorldRef.current.copy(cam.matrixWorld);
      sceneVersionRef.current += 1;
    }
    if (!cam.projectionMatrix.equals(prevCamProjRef.current)) {
      prevCamProjRef.current.copy(cam.projectionMatrix);
      sceneVersionRef.current += 1;
    }
    const arrange = arrangeSession();
    if (arrange !== prevArrangeRef.current) {
      prevArrangeRef.current = arrange;
      sceneVersionRef.current += 1;
    }
    let peopleSig = '';
    const ids = handleIdsRef.current;
    for (const [id, handle] of runtime.people) {
      let hid = ids.get(handle);
      if (hid === undefined) {
        hid = nextHandleIdRef.current++;
        ids.set(handle, hid);
      }
      const p = handle.group.position;
      peopleSig += `${id}#${hid}:${q4(p.x)},${q4(p.y)},${q4(p.z)},${q4(handle.group.rotation.y)}:${handle.pose?.() ?? ''}:${handle.boundsVersion?.() ?? 0};`;
    }
    return `${sceneVersionRef.current}|m:${runtime.motionVersion}|v:${viewSize.width}x${viewSize.height}|${peopleSig}`;
  }, [runtime]);

  const targets = useMemo(() => (ray: Ray, exact: boolean) => {
    const { camera: cam, size: viewSize } = viewRef.current;
    const screenPt = rayToScreen(ray, cam, viewSize);
    const list: PersonPickTarget[] = [];
    for (const [id, handle] of runtime.people) {
      const pos = handle.group.position;
      const body = handle.bodyBounds ? handle.bodyBounds(exact) : measurePersonLocalBounds(handle.group);
      list.push({
        id,
        x: pos.x,
        y: pos.y,
        z: pos.z,
        turn: handle.group.rotation.y,
        body,
        containsScreen: screenPt && body?.vertices
          ? box => {
              const rect = projectBodyScreenRect(handle.group, body, box, cam, viewSize);
              return screenPt.x >= rect.left && screenPt.x <= rect.right
                && screenPt.y >= rect.top && screenPt.y <= rect.bottom;
            }
          : undefined,
      });
    }
    return list;
  }, [runtime]);

  const computeHoverPick = useMemo(() => (ray: Ray) => pickPerson(ray, targets(ray, false)), [targets]);
  const computeExactPick = useMemo(() => (ray: Ray) => pickPerson(ray, targets(ray, true)), [targets]);

  useFrame(({ camera: cam }) => {
    frameRef.current += 1;
    if (runtime.busy) sceneVersionRef.current += 1;
    if (!gateRef.current.hasPending) return;
    const { evaluated, ray, result } = gateRef.current.flush(
      { frame: frameRef.current, sceneKey: sceneKey(cam, viewRef.current.size) },
      computeHoverPick,
    );
    if (evaluated) {
      if (result) {
        setPointerCursor(true);
      } else if (cursorOwnedRef.current) {
        const arrange = arrangeSession();
        const overArrangePiece = arrange && ray ? pickAlong(ray, arrange.boxes).what.kind === 'piece' : false;
        if (overArrangePiece) cursorOwnedRef.current = false;
        else setPointerCursor(false);
      }
    }
  });

  const raycast = useMemo(() => function (this: THREE.Mesh, caster: THREE.Raycaster, hits: THREE.Intersection[]) {
    const { camera: cam, size: viewSize } = viewRef.current;
    const state = { frame: frameRef.current, sceneKey: sceneKey(cam, viewSize) };
    // R3F stores the active DOM event on `internal.lastEvent` before raycasting; only `pointermove` is
    // frame-paced, while every click / press / wheel / contextmenu evaluates synchronously against the live scene.
    const isHoverMove = get().internal.lastEvent.current?.type === 'pointermove';
    let picked;
    if (!isHoverMove) {
      picked = gateRef.current.evaluate(caster.ray, state, computeExactPick);
    } else {
      const { queued, result } = gateRef.current.queue(caster.ray, state);
      if (queued) invalidate();
      picked = result;
    }
    if (!picked) return;
    hits.push({
      distance: picked.distance,
      point: caster.ray.origin.clone().addScaledVector(caster.ray.direction, picked.distance),
      object: this,
    });
  }, [computeExactPick, get, invalidate, sceneKey]);

  const handleClick = (e: ThreeEvent<MouseEvent>) => {
    if (e.delta > CLICK_SLOP_PX) return;
    const { camera: cam, size: viewSize } = viewRef.current;
    const picked = gateRef.current.evaluate(
      e.ray,
      { frame: frameRef.current, sceneKey: sceneKey(cam, viewSize) },
      computeExactPick,
    );
    if (!picked) return;
    e.stopPropagation();
    onPick(picked.id);
  };

  const handleHover = (e: ThreeEvent<PointerEvent>) => {
    e.stopPropagation();
    setPointerCursor(true);
  };

  const handleOut = () => {
    setPointerCursor(false);
  };

  useEffect(() => () => { setPointerCursor(false); }, [setPointerCursor]);

  return (
    <mesh
      name="hit:people"
      visible={false}
      raycast={raycast}
      onClick={handleClick}
      onPointerMove={handleHover}
      onPointerOut={handleOut}
    />
  );
}
