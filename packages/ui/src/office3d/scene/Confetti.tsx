// Confetti for a company milestone (block U17): one instanced batch of small paper pieces, one draw call, gone
// after two seconds. Drawn with the shader program of the desk screens, which is always there: no program of its own.
// Only mounted without reduced motion and above the lowest quality step (Office3DView).
import { useEffect, useLayoutEffect, useMemo, useRef } from 'react';
import { useFrame, useThree } from '@react-three/fiber';
import * as THREE from 'three';
import { CONFETTI_SECONDS, confettiPieces, confettiPose, type ConfettiPose } from '../logic/celebration.ts';
import type { Bounds } from '../logic/officePlan.ts';
import { GLOW_ATTRIBUTE, screenMaterial } from './instancing.ts';
import { useSceneRuntime } from './sceneContext';

const noRaycast = () => undefined;
/** Paper is a little bright by itself, so the colours stay clear at night. */
const GLOW = 0.45;

export function Confetti({ area, seed, onDone }: { area: Bounds; seed: number; onDone: () => void }) {
  const runtime = useSceneRuntime();
  const invalidate = useThree(s => s.invalidate);
  const camera = useThree(s => s.camera);
  const material = useMemo(() => screenMaterial(), []);
  useEffect(() => () => material.dispose(), [material]);
  const mesh = useRef<THREE.InstancedMesh>(null);
  const elapsed = useRef(0);
  // By the numbers, not the object: the office is planned anew at every change of a member, and a shower over the same
  // area must go on, not start over.
  const { minX, maxX, minZ, maxZ } = area;
  const pieces = useMemo(() => confettiPieces({ minX, maxX, minZ, maxZ }, seed), [minX, maxX, minZ, maxZ, seed]);
  // Made here and not as JSX: React would take the attribute off again as `undefined`, and disposing of the geometry
  // after that throws, which closes the whole 3D view at the end of the shower.
  const geometry = useMemo(() => {
    const g = new THREE.PlaneGeometry(0.06, 0.1);
    g.setAttribute(GLOW_ATTRIBUTE, new THREE.InstancedBufferAttribute(new Float32Array(pieces.length).fill(GLOW), 1));
    return g;
  }, [pieces.length]);
  useEffect(() => () => geometry.dispose(), [geometry]);
  const scratch = useRef<{ pose: ConfettiPose; node: THREE.Object3D; normal: THREE.Vector3 } | null>(null);

  const draw = (seconds: number) => {
    const m = mesh.current;
    if (!m) return;
    scratch.current ??= { pose: { x: 0, y: 0, z: 0, turn: 0, tilt: 0, scale: 1 }, node: new THREE.Object3D(), normal: new THREE.Vector3() };
    const { pose, node, normal } = scratch.current;
    for (let i = 0; i < pieces.length; i++) {
      confettiPose(pieces[i], seconds, pose);
      node.position.set(pose.x, pose.y, pose.z);
      node.rotation.set(pose.tilt, pose.turn, 0);
      // Only front sides are drawn: a piece seen from behind is turned over, which looks the same.
      normal.set(0, 0, 1).applyQuaternion(node.quaternion);
      if (normal.dot(camera.position) < normal.dot(node.position)) node.rotateY(Math.PI);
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
    <instancedMesh ref={mesh} args={[geometry, material, pieces.length]} frustumCulled={false} raycast={noRaycast} />
  );
}
