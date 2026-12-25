// Plants move a little in the air (block U9, design 3.6): what is above the pot leans one way and the other, each plant
// in its own time. The furniture's shader is not touched (a program of its own for plants would be one more than the
// office may have): an instanced plant leans by its matrix, one that is part of a quarter of the room by its own
// corners. Pure; test/office3d/sway.test.ts.
import * as THREE from 'three';

/** Sideways per unit of height, at the most (some two degrees). */
export const MOST_LEAN = 0.04;

/** How far a plant leans along x and z at a moment (seconds). */
export function lean(time: number, seed: number): { x: number; z: number } {
  return {
    x: MOST_LEAN * (0.7 * Math.sin(time * 1.15 + seed) + 0.3 * Math.sin(time * 2.3 + seed * 1.7)),
    z: MOST_LEAN * 0.6 * Math.sin(time * 0.9 + seed * 2.1),
  };
}

/** `matrix` with the plant leaning: its foot stays where it is. */
export function leaning(matrix: THREE.Matrix4, time: number, seed: number): THREE.Matrix4 {
  const l = lean(time, seed);
  return matrix.clone().multiply(new THREE.Matrix4().set(1, l.x, 0, 0, 0, 1, 0, 0, 0, l.z, 1, 0, 0, 0, 0, 1));
}

/** The corners of one plant inside a merged geometry. */
export interface PlantRange { start: number; count: number; foot: number; seed: number }

/** Leans the plants of a merged geometry; `rest` holds its corners as they stand. Only their part goes to the GPU again. */
export function leanRanges(position: THREE.BufferAttribute, rest: Float32Array, plants: readonly PlantRange[], time: number): void {
  position.clearUpdateRanges();
  for (const p of plants) {
    const l = lean(time, p.seed);
    for (let i = p.start; i < p.start + p.count; i++) {
      const h = rest[i * 3 + 1] - p.foot;
      position.array[i * 3] = rest[i * 3] + l.x * h;
      position.array[i * 3 + 2] = rest[i * 3 + 2] + l.z * h;
    }
    position.addUpdateRange(p.start * 3, p.count * 3);
  }
  position.needsUpdate = true;
}
