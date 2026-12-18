// Shared, non-React state of one mounted scene: the model cache, where each person is, and what is
// moving right now (the frame driver renders only while something moves).
import { createContext, useContext } from 'react';
import type * as THREE from 'three';
import type { ModelCache } from './modelCache';

export interface PersonHandle {
  group: THREE.Group;
  /** Height of the tag anchor above the person's feet, for the current pose. */
  anchorHeight: () => number;
}

export class SceneRuntime {
  readonly people = new Map<string, PersonHandle>();
  /** Ids of things that move right now (walking people, camera moves, damping). */
  private readonly moving = new Set<string>();
  /** True while looping animations (idle breathing, sitting) should advance. */
  animate = true;
  readonly models: ModelCache;
  reducedMotion: boolean;

  constructor(models: ModelCache, reducedMotion: boolean) {
    this.models = models;
    this.reducedMotion = reducedMotion;
  }

  setReducedMotion(on: boolean): void {
    this.reducedMotion = on;
  }

  setAnimate(on: boolean): void {
    this.animate = on;
  }

  setMoving(id: string, on: boolean): void {
    if (on) this.moving.add(id);
    else this.moving.delete(id);
  }

  get busy(): boolean {
    return this.moving.size > 0;
  }
}

export const SceneContext = createContext<SceneRuntime | null>(null);

export function useSceneRuntime(): SceneRuntime {
  const rt = useContext(SceneContext);
  if (!rt) throw new Error('SceneRuntime missing');
  return rt;
}
