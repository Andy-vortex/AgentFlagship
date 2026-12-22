// The React side of what a person wears, holds and keeps on the desk: reads the member's look and dresses
// the cloned character (scene/dress.ts does the work and owns the shared resources).
import { useEffect, useMemo, type MutableRefObject } from 'react';
import { useThree } from '@react-three/fiber';
import * as THREE from 'three';
import { useMemberLook } from '../hooks/useMemberProfile';
import { EMPTY_GEOMETRY, dressPerson, holdInHand, holdOrnament, loadAccessoryParts, type HeldItem } from './dress';
import { useSceneRuntime } from './sceneContext';

/**
 * The look of member `id` on its cloned character `root` (rendered inside Person). `held` receives what the
 * person has in the hand, for the frame loop to place.
 */
export function Accessories({ id, model, root, held }: { id: string; model: string; root: THREE.Object3D; held: MutableRefObject<HeldItem | null> }) {
  const look = useMemberLook(id);
  const { models } = useSceneRuntime();
  const invalidate = useThree(s => s.invalidate);
  const { top, bottom, head, face, hand } = look;
  useEffect(() => {
    let undo = dressPerson(root, model, { top, bottom, head, face });
    invalidate();
    let alive = true;
    void loadAccessoryParts({ face }, models).then(loaded => {
      if (!alive || Object.keys(loaded).length === 0) return;
      undo();
      undo = dressPerson(root, model, { top, bottom, head, face }, loaded);
      invalidate();
    });
    return () => {
      alive = false;
      undo();
      invalidate();
    };
  }, [root, model, top, bottom, head, face, models, invalidate]);
  useEffect(() => {
    const holding = holdInHand(root, model, hand);
    held.current = holding?.item ?? null;
    invalidate();
    return () => {
      held.current = null;
      holding?.undo();
      invalidate();
    };
  }, [root, model, hand, held, invalidate]);
  return null;
}

/**
 * A desk ornament, standing at `position` (on the desk top) and turned by `rotationY`. Where it stands is
 * the layout's decision; a key that is not a desk ornament draws nothing.
 */
export function DeskOrnament({ assetKey, position, rotationY = 0 }: { assetKey: string | null; position: [number, number, number]; rotationY?: number }) {
  const invalidate = useThree(s => s.invalidate);
  // A plain holder; the shared geometry and material are put in and taken out by the effect.
  const mesh = useMemo(() => {
    const m = new THREE.Mesh(EMPTY_GEOMETRY, []);
    m.name = 'ao-desk-ornament';
    m.castShadow = false;
    m.receiveShadow = true;
    m.visible = false;
    return m;
  }, []);
  useEffect(() => {
    const release = holdOrnament(mesh, assetKey);
    invalidate();
    return () => {
      release?.();
      invalidate();
    };
  }, [mesh, assetKey, invalidate]);
  // dispose={null}: what the mesh holds is shared and released above, never by React Three Fiber.
  return <primitive object={mesh} position={position} rotation={[0, rotationY, 0]} dispose={null} />;
}
