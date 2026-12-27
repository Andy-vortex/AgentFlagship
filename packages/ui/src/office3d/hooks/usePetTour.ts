// 「去看看」 of a pet: the camera goes to where it is or is going, and goes along when it turns out to be somewhere else: it gets
// a new goal while one is still being shown round, or it is taken home at once because the picture got simpler for a slow machine
// (scene/Pets.tsx `still`). It is over when the pet has been looked at and strolls on, and when the camera goes anywhere else.
import { useCallback, useEffect, useMemo, useRef } from 'react';
import type { CameraCommand, CameraMove } from '../logic/cameraControl.ts';
import type { Vec2 } from '../logic/layout.ts';
import type { PetAnchor } from '../scene/Pets';

/** So long one is shown round at least: the way there, and the words over a pet that is glad (ui/PetKeys.tsx). */
export const TOUR_MS = 3500;
/** Half as wide as what the camera shows around a pet. */
const AROUND = 0.7;
/** A pet this near to where the camera went is there. */
const THERE = 0.05;

export interface PetTourCamera {
  command: CameraCommand | null;
  resetToken: number;
  moveCamera: (move: CameraMove) => void;
}

export interface PetTour {
  /** To pet `id`, at `at` as far as is known. */
  go: (id: string, at: Vec2) => void;
  /** After every frame: where the pets are, and whether they are kept `still`, each where it wants to be at once. */
  look: (pets: readonly PetAnchor[], still: boolean) => void;
}

export function usePetTour(camera: PetTourCamera): PetTour {
  const now = useRef(camera);
  useEffect(() => { now.current = camera; });
  /** `seen`: the pet was at rest where the camera went. */
  const tour = useRef<{ pet: string; at: Vec2; seq: number; resetToken: number; until: number; seen: boolean } | null>(null);

  const aim = useCallback((pet: string, at: Vec2, until: number, follows?: number) => {
    const { command, resetToken, moveCamera } = now.current;
    tour.current = { pet, at: { x: at.x, z: at.z }, seq: (command?.seq ?? 0) + 1, resetToken, until, seen: false };
    moveCamera({
      kind: 'zone', zone: 'lounge', focus: 'free', bounds: { minX: at.x - AROUND, maxX: at.x + AROUND, minZ: at.z - AROUND, maxZ: at.z + AROUND },
      ...(follows === undefined ? {} : { follows }),
    });
  }, []);

  return useMemo(() => ({
    go: (id, at) => aim(id, at, performance.now() + TOUR_MS),
    look: (pets, still) => {
      const t = tour.current;
      if (!t) return;
      const { command, resetToken } = now.current;
      const seq = command?.seq ?? 0;
      if (seq > t.seq || resetToken !== t.resetToken) tour.current = null;
      const place = pets.find(p => p.id === t.pet)?.place;
      if (seq !== t.seq || !tour.current || !place) return;
      if (Math.hypot(place.x - t.at.x, place.z - t.at.z) <= THERE) t.seen ||= place.there;
      else if (still || !t.seen || performance.now() < t.until) aim(t.pet, place, t.until, t.seq);
      else tour.current = null;
    },
  }), [aim]);
}
