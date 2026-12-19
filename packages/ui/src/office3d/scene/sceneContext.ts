// Shared, non-React state of one mounted scene: the model cache, where each person is, and what is
// moving right now (the frame driver renders only while something moves).
import { createContext, useContext } from 'react';
import type * as THREE from 'three';
import type { CameraFocus } from '../logic/cameraControl.ts';
import { ZONE_IDS, type ZoneId } from '../logic/officePlan.ts';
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

// ---------------------------------------------------------------------------------------------------
// Camera zone toolbar helpers (pure, tested in darkRoomAndToolbar.test.ts)

const ZONE_BUTTON_LABELS: Readonly<Record<ZoneId, string>> = Object.freeze({
  desks: '工位',
  board: '白板',
  meeting: '会议',
  lounge: '休息',
  shop: '商店区',
});

const ZONE_ARIA_TARGETS: Readonly<Record<ZoneId, string>> = Object.freeze({
  desks: '工位',
  board: '白板',
  meeting: '会议区',
  lounge: '休息区',
  shop: '商店区',
});

/** Button text for a camera zone shortcut (uses 「商店区」 so it never collides with the 「商店」 panel button). */
export function zoneButtonLabel(zone: ZoneId): string {
  return ZONE_BUTTON_LABELS[zone];
}

/** Accessible full-sentence label for a camera zone button. */
export function zoneButtonAriaLabel(zone: ZoneId): string {
  return `把镜头转到${ZONE_ARIA_TARGETS[zone]}`;
}

/** Short hover/focus explanation shown when a camera zone is not yet unlocked. */
export function zoneDisabledTip(zone: ZoneId): string {
  return `还没有${ZONE_ARIA_TARGETS[zone]}`;
}

/**
 * Which zone button is currently active: returns the zone only when the camera is focused on an
 * unlocked preset zone; returns null on 'home', 'person', 'free' (user moved the camera) or null/undefined.
 */
export function activeCameraZone(
  focus: CameraFocus | null | undefined,
  lockedZones?: ReadonlySet<ZoneId>,
): ZoneId | null {
  if (!focus) return null;
  if (!(ZONE_IDS as readonly string[]).includes(focus)) return null;
  const zone = focus as ZoneId;
  if (lockedZones?.has(zone)) return null;
  return zone;
}
