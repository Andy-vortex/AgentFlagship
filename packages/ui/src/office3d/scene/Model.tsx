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

/** The same for several models: those loaded so far, by path. `paths` must stay the same array while nothing changes. */
export function useLoadedModels(paths: readonly string[]): ReadonlyMap<string, LoadedModel> {
  const runtime = useSceneRuntime();
  const [models, setModels] = useState<ReadonlyMap<string, LoadedModel>>(new Map());
  useEffect(() => {
    let alive = true;
    for (const path of paths) {
      runtime.models.load(path).then(m => {
        if (alive) setModels(before => (before.get(path) === m ? before : new Map(before).set(path, m)));
      }, () => {
        // Left out, as above.
      });
    }
    return () => {
      alive = false;
    };
  }, [paths, runtime]);
  return models;
}
