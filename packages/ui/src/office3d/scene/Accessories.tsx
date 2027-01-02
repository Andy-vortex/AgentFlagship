// The React side of what a person wears, holds and keeps on the desk: reads the member's look and dresses
// the cloned character (scene/dress.ts does the work and owns the shared resources).
import { useCallback, useEffect, useLayoutEffect, useMemo } from 'react';
import { useThree } from '@react-three/fiber';
import * as THREE from 'three';
import { useMemberAid, useMemberLook } from '../hooks/useMemberProfile';
import type { Detail } from '../logic/detail.ts';
import { chestOf } from './chestBadge';
import { EMPTY_GEOMETRY, dressMounted, giveAid, holdInHand, holdOrnament, shownHeadwear, type HeldItem, type WornAid } from './dress';
import { useDetail } from './DetailDriver';
import { useSceneRuntime } from './sceneContext';

/**
 * The look of member `id` on its cloned character `root` (rendered inside Person). `onHold` (keep it
 * stable) is told what the person has in the hand, and `onAid` what aid they use, for the frame loop to place.
 */
export function Accessories({ id, model, root, onHold, onAid, onDress, hideHeadwear = false }: {
  id: string; model: string; root: THREE.Object3D; onHold: (item: HeldItem | null) => void; onAid: (aid: WornAid | null) => void; onDress?: () => void; hideHeadwear?: boolean;
}) {
  const look = useMemberLook(id);
  const aid = useMemberAid(id);
  const runtime = useSceneRuntime();
  const { models } = runtime;
  const detail = useDetail(id);
  const invalidate = useThree(s => s.invalidate);
  const { top, bottom, head, face, hand } = look;
  // First, while the body is still whole: where a position badge hangs.
  useLayoutEffect(() => {
    const chest = chestOf(root);
    if (!chest) return;
    runtime.chests.set(id, chest);
    invalidate();
    return () => {
      if (runtime.chests.get(id) === chest) runtime.chests.delete(id);
    };
  }, [root, id, runtime, invalidate]);
  // Before the next frame: a character drawn once as it came would leave its full geometry on the graphics card.
  const shownHead = shownHeadwear(head, hideHeadwear);
  const notifyDress = useCallback(() => {
    onDress?.();
    invalidate();
  }, [onDress, invalidate]);
  useLayoutEffect(() => {
    onDress?.();
    return dressMounted(root, model, { top, bottom, head: shownHead, face }, detail, models, notifyDress);
  }, [root, model, top, bottom, shownHead, face, detail, models, onDress, notifyDress]);
  useLayoutEffect(() => {
    const holding = holdInHand(root, model, hand, detail);
    onHold(holding?.item ?? null);
    invalidate();
    return () => {
      onHold(null);
      holding?.undo();
      invalidate();
    };
  }, [root, model, hand, detail, onHold, invalidate]);
  // After the outfit (it adds what the body's material reads); on again whenever the outfit is.
  useLayoutEffect(() => {
    const worn = giveAid(root, model, aid);
    onAid(worn);
    invalidate();
    return () => {
      onAid(null);
      worn?.remove();
      invalidate();
    };
  }, [root, model, aid, onAid, invalidate]);
  return null;
}

/**
 * A desk ornament, standing at `position` (on the desk top) and turned by `rotationY`. Where it stands is
 * the layout's decision; a key that is not a desk ornament draws nothing.
 */
export function DeskOrnament({ assetKey, position, rotationY = 0, detail }: { assetKey: string | null; position: [number, number, number]; rotationY?: number; detail: Detail }) {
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
    const release = holdOrnament(mesh, assetKey, detail);
    invalidate();
    return () => {
      release?.();
      invalidate();
    };
  }, [mesh, assetKey, detail, invalidate]);
  // dispose={null}: what the mesh holds is shared and released above, never by React Three Fiber.
  return <primitive object={mesh} position={position} rotation={[0, rotationY, 0]} dispose={null} />;
}
