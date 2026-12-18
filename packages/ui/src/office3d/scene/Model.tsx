import { useEffect, useState } from 'react';
import { useThree } from '@react-three/fiber';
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
