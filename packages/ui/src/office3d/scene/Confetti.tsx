// Confetti for a company milestone (block U17): one instanced batch of small paper pieces, one draw call, gone
// after two seconds. Only mounted without reduced motion and above the lowest quality step (Office3DView).
import { useEffect, useLayoutEffect, useMemo, useRef } from 'react';
import { useFrame, useThree } from '@react-three/fiber';
import * as THREE from 'three';
import { CONFETTI_SECONDS, confettiPieces, confettiPose, type ConfettiPose } from '../logic/celebration.ts';
import type { Bounds } from '../logic/officePlan.ts';
import { useSceneRuntime } from './sceneContext';

const noRaycast = () => undefined;

export function Confetti({ area, seed, onDone }: { area: Bounds; seed: number; onDone: () => void }) {
  const runtime = useSceneRuntime();
  const invalidate = useThree(s => s.invalidate);
  const mesh = useRef<THREE.InstancedMesh>(null);
  const elapsed = useRef(0);
  // By the numbers, not the object: the office is planned anew at every change of a member, and a shower over the same
  // area must go on, not start over.
  const { minX, maxX, minZ, maxZ } = area;
  const pieces = useMemo(() => confettiPieces({ minX, maxX, minZ, maxZ }, seed), [minX, maxX, minZ, maxZ, seed]);
  const scratch = useRef<{ pose: ConfettiPose; node: THREE.Object3D } | null>(null);

  const draw = (seconds: number) => {
    const m = mesh.current;
    if (!m) return;
    scratch.current ??= { pose: { x: 0, y: 0, z: 0, turn: 0, tilt: 0, scale: 1 }, node: new THREE.Object3D() };
    const { pose, node } = scratch.current;
    for (let i = 0; i < pieces.length; i++) {
      confettiPose(pieces[i], seconds, pose);
      node.position.set(pose.x, pose.y, pose.z);
      node.rotation.set(pose.tilt, pose.turn, 0);
      node.scale.setScalar(pose.scale);
      node.updateMatrix();
      m.setMatrixAt(i, node.matrix);
    }
    m.instanceMatrix.needsUpdate = true;
  };

  useLayoutEffect(() => {
    const m = mesh.current;
    if (!m) return;
    const color = new THREE.Color();
    pieces.forEach((p, i) => m.setColorAt(i, color.set(p.color)));
    if (m.instanceColor) m.instanceColor.needsUpdate = true;
    elapsed.current = 0;
    draw(0);
    // draw reads the pieces of this render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pieces]);
  useEffect(() => {
    runtime.setMoving('confetti', true);
    invalidate();
    return () => {
      runtime.setMoving('confetti', false);
      invalidate();
    };
  }, [runtime, invalidate]);

  useFrame((_, delta) => {
    if (elapsed.current >= CONFETTI_SECONDS) return;
    elapsed.current += Math.min(delta, 0.1);
    draw(elapsed.current);
    if (elapsed.current >= CONFETTI_SECONDS) onDone();
  });

  return (
    <instancedMesh ref={mesh} args={[undefined, undefined, pieces.length]} frustumCulled={false} raycast={noRaycast}>
      <planeGeometry args={[0.06, 0.1]} />
      <meshBasicMaterial side={THREE.DoubleSide} />
    </instancedMesh>
  );
}
