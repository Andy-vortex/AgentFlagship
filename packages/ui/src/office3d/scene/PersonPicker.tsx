// Clicking and hovering people in the 3D office (block PICK1 / SWP1R2): one invisible raycast surface
// sharing logic/arrangePick.ts's box intersection via logic/personPick.ts. No geometry is uploaded and
// no draw call is added; its name (`hit:people`) matches ArrangePicker's `isSomebody` check so depth
// ordering between people and furniture keeps working without a third intersection path.
import { useEffect, useMemo, useRef } from 'react';
import { useThree, type ThreeEvent } from '@react-three/fiber';
import * as THREE from 'three';
import { CLICK_SLOP_PX, type Ray } from '../logic/arrangePick.ts';
import { pickPerson, type PersonPickTarget } from '../logic/personPick.ts';
import { measurePersonLocalBounds, projectBodyScreenRect } from './personBounds.ts';
import { useSceneRuntime } from './sceneContext';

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

export function PersonPicker({ onPick }: PersonPickerProps) {
  const runtime = useSceneRuntime();
  const camera = useThree(s => s.camera);
  const size = useThree(s => s.size);
  const viewRef = useRef({ camera, size });
  useEffect(() => {
    viewRef.current = { camera, size };
  }, [camera, size]);

  const targets = useMemo(() => (ray: Ray) => {
    const { camera: cam, size: viewSize } = viewRef.current;
    const screenPt = rayToScreen(ray, cam, viewSize);
    const list: PersonPickTarget[] = [];
    for (const [id, handle] of runtime.people) {
      const pos = handle.group.position;
      const body = handle.bodyBounds ? handle.bodyBounds() : measurePersonLocalBounds(handle.group);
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

  const raycast = useMemo(() => function (this: THREE.Mesh, caster: THREE.Raycaster, hits: THREE.Intersection[]) {
    const picked = pickPerson(caster.ray, targets(caster.ray));
    if (!picked) return;
    hits.push({
      distance: picked.distance,
      point: caster.ray.origin.clone().addScaledVector(caster.ray.direction, picked.distance),
      object: this,
    });
  }, [targets]);

  const handleClick = (e: ThreeEvent<MouseEvent>) => {
    if (e.delta > CLICK_SLOP_PX) return;
    const picked = pickPerson(e.ray, targets(e.ray));
    if (!picked) return;
    e.stopPropagation();
    onPick(picked.id);
  };

  const handleHover = (e: ThreeEvent<PointerEvent>) => {
    e.stopPropagation();
    document.body.style.cursor = 'pointer';
  };

  const handleOut = () => {
    document.body.style.cursor = '';
  };

  useEffect(() => () => { document.body.style.cursor = ''; }, []);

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
