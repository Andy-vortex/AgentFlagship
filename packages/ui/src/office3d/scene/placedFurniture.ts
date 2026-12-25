// What the user has put out in 「布置办公室」, as very few meshes: however many kinds of furniture stand in the
// room, each quarter of the room is one geometry, so one draw call per pass (up to 120 pieces of 30 kinds, each its
// own batch, took one per kind). A quarter out of the picture is not drawn. Built anew when a piece is put out,
// moved or taken away, which takes a few milliseconds. No React; test/office3d/placedFurniture.test.ts.
import * as THREE from 'three';
import { mergeGeometries } from 'three/examples/jsm/utils/BufferGeometryUtils.js';
import { placeMatrix, type PieceView } from './instancing.ts';
import { isPlant } from '../logic/plants.ts';
import type { PlantRange } from './sway.ts';
import { mergeUnseen } from './unseen.ts';

/** Which quarter of the room a piece stands in, 0..3 ((0, 0) is the middle of the main room). */
export function quarterOf(at: { x: number; z: number }): number {
  return (at.x < 0 ? 0 : 1) + (at.z < 0 ? 0 : 2);
}

/**
 * One geometry per quarter that has furniture. `baked` holds each model as one geometry with its colours in the
 * vertices (instancing.ts bakeModel); a model that is not there (still loading, or missing) is left out. Where the
 * plants are in it (scene/sway.ts) is noted in `userData.plants`.
 */
export function mergePieces(pieces: readonly PieceView[], baked: ReadonlyMap<string, THREE.BufferGeometry>): THREE.BufferGeometry[] {
  const quarters: THREE.BufferGeometry[][] = [[], [], [], []];
  const plants: PlantRange[][] = [[], [], [], []];
  const corners = [0, 0, 0, 0];
  for (const p of pieces) {
    const model = baked.get(p.model);
    if (!model) continue;
    const q = quarterOf(p.at);
    const count = model.getAttribute('position').count;
    if (isPlant(p.model)) plants[q].push({ start: corners[q], count, foot: p.at.y, seed: (p.at.x * 3.1 + p.at.z * 1.7) % 6 });
    corners[q] += count;
    quarters[q].push(model.clone().applyMatrix4(placeMatrix(p.at.x, p.at.y, p.at.z, (p.at.rotationY * Math.PI) / 180, p.scale)));
  }
  return quarters.flatMap((q, k) => {
    if (q.length === 0) return [];
    const merged = mergeGeometries(q, false);
    if (!merged) throw new Error('office3d: furniture could not be merged');
    mergeUnseen(merged, q);
    merged.computeBoundingSphere();
    merged.userData.plants = plants[k];
    return [merged];
  });
}
