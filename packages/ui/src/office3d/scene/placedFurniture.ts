// What the user has put out in 「布置办公室」, as very few meshes: however many kinds of furniture stand in the
// room, each quarter of the room is one geometry, so one draw call per pass (up to 120 pieces of 30 kinds, each its
// own batch, took one per kind). A quarter out of the picture is not drawn. Built anew when a piece is put out,
// moved or taken away, which takes a few milliseconds. No React; test/office3d/placedFurniture.test.ts.
import * as THREE from 'three';
import { mergeGeometries } from 'three/examples/jsm/utils/BufferGeometryUtils.js';
import { drawFarOrFull, farIndex, type FarView } from './farFurniture.ts';
import { bakedBatch, placeMatrix, type InstanceBatch, type PieceView } from './instancing.ts';
import { isPlant } from '../logic/plants.ts';
import type { PlantRange } from './sway.ts';
import { mergeUnseen } from './unseen.ts';

/** What the simple version of each quarter is made of (farFurniture.ts), in the order of its pieces. */
export function farViewOf(merged: THREE.BufferGeometry): FarView {
  return merged.userData.far as FarView;
}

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
  const far = quarters.map(() => ({ index: [] as number[], places: [] as THREE.Vector3[]}));
  const plants: PlantRange[][] = [[], [], [], []];
  const corners = [0, 0, 0, 0];
  for (const p of pieces) {
    const model = baked.get(p.model);
    if (!model) continue;
    const q = quarterOf(p.at);
    const count = model.getAttribute('position').count;
    for (const i of farIndex(model)) far[q].index.push(corners[q] + i);
    far[q].places.push(new THREE.Vector3(p.at.x, p.at.y, p.at.z));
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
    merged.userData.far = far[k] satisfies FarView;
    merged.userData.plants = plants[k];
    return [merged];
  });
}

/**
 * What the room draws of one quarter: its simple version until the camera is near one of its pieces. One instance: a
 * plain mesh would need shader programs of its own beside those of the instanced furniture.
 */
export function quarterBatch(merged: THREE.BufferGeometry): InstanceBatch {
  const batch = bakedBatch(merged, 1, true);
  drawFarOrFull(batch.meshes[0], farViewOf(merged), merged.userData.plants as readonly PlantRange[]);
  return batch;
}
