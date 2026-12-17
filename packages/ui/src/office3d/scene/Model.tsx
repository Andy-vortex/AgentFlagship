import { useEffect, useMemo, useState } from 'react';
import { useThree } from '@react-three/fiber';
import type * as THREE from 'three';
import type { LoadedModel } from './modelCache';
import { useSceneRuntime } from './sceneContext';

/** Loads one built-in model through the scene's cache; resolves to null while loading or on failure. */
export function useLoadedModel(path: string): LoadedModel | null {
  const runtime = useSceneRuntime();
  const invalidate = useThree(s => s.invalidate);
  const [model, setModel] = useState<LoadedModel | null>(null);
  useEffect(() => {
    let alive = true;
    runtime.models.load(path).then(
      m => {
        if (!alive) return;
        setModel(m);
        invalidate();
      },
      () => {
        // A missing model leaves its place empty; the rest of the room still renders.
      },
    );
    return () => {
      alive = false;
    };
  }, [path, runtime, invalidate]);
  return model;
}

interface ModelProps {
  path: string;
  position?: [number, number, number];
  /** Radians around y. */
  rotationY?: number;
  scale?: number;
}

/** A static piece of furniture, its footprint centred on `position`, standing on the floor. */
export function Model({ path, position = [0, 0, 0], rotationY = 0, scale = 1 }: ModelProps) {
  const model = useLoadedModel(path);
  // Clones share geometry and materials with the cached original; the cache disposes them.
  const clone = useMemo<THREE.Object3D | null>(() => (model ? model.gltf.scene.clone(true) : null), [model]);
  if (!model || !clone) return null;
  return (
    <group position={position} rotation={[0, rotationY, 0]} scale={scale}>
      <primitive object={clone} position={model.offset.toArray()} />
    </group>
  );
}
