// What the user has put out in 「布置办公室」, as very few meshes: however many kinds of furniture stand in the
// room, each square of its floor is one geometry, so one draw call per pass (up to 120 pieces of 30 kinds, each its
// own batch, took one per kind). A square out of the picture is not drawn, and one far from the camera is drawn
// simpler (farFurniture.ts) whatever stands close by in another. Built anew when a piece is put out, moved or taken
// away, which takes a few milliseconds. No React; test/office3d/placedFurniture.test.ts.
import * as THREE from 'three';
import { mergeGeometries } from 'three/examples/jsm/utils/BufferGeometryUtils.js';
import { drawFarOrFull, farIndex, type FarView } from './farFurniture.ts';
import { bakedBatch, placeMatrix, type InstanceBatch, type PieceView } from './instancing.ts';
import { isPlant } from '../logic/plants.ts';
import type { PlantRange } from './sway.ts';
import { mergeUnseen } from './unseen.ts';

/** What the simple version of each square is made of (farFurniture.ts), in the order of its pieces. */
export function farViewOf(merged: THREE.BufferGeometry): FarView {
  return merged.userData.far as FarView;
}

/**
 * The side of a square of the floor (room units). One piece close to the camera has all of its square drawn in full, so
 * smaller squares save triangles and cost draw calls. Measured with scripts/verify-office3d-perf.mjs in the largest office
 * with 78 pieces, most triangles and most draw calls: quarters of the room 44,327 and 96; squares of 4: 44,327 and 101;
 * of 3: 43,570 and 103; of 2.5: 43,308 and 109; of 2: 43,353 and 112; every piece by itself 43,050 and 170 (too many).
 */
export const SQUARE = 2.5;

/** Which square of the floor a piece stands in: its column and row ((0, 0) is the middle of the main room, a corner of four squares). */
export function squareOf(at: { x: number; z: number }): string {
  return `${Math.floor(at.x / SQUARE)},${Math.floor(at.z / SQUARE)}`;
}

/** What is gathered for one square. */
interface Gathered { models: THREE.BufferGeometry[]; index: number[]; places: THREE.Vector3[]; plants: PlantRange[]; corners: number }

/**
 * One geometry per square that has furniture, in the order of their first pieces. `baked` holds each model as one geometry with its colours in the
 * vertices (instancing.ts bakeModel); a model that is not there (still loading, or missing) is left out. Where the
 * plants are in it (scene/sway.ts) is noted in `userData.plants`.
 */
export function mergePieces(pieces: readonly PieceView[], baked: ReadonlyMap<string, THREE.BufferGeometry>): THREE.BufferGeometry[] {
  const squares = new Map<string, Gathered>();
  for (const p of pieces) {
    const model = baked.get(p.model);
    if (!model) continue;
    const key = squareOf(p.at);
    const to = squares.get(key) ?? { models: [], index: [], places: [], plants: [], corners: 0 };
    squares.set(key, to);
    const count = model.getAttribute('position').count;
    for (const i of farIndex(model)) to.index.push(to.corners + i);
    to.places.push(new THREE.Vector3(p.at.x, p.at.y, p.at.z));
    if (isPlant(p.model)) to.plants.push({ start: to.corners, count, foot: p.at.y, seed: (p.at.x * 3.1 + p.at.z * 1.7) % 6 });
    to.corners += count;
    to.models.push(model.clone().applyMatrix4(placeMatrix(p.at.x, p.at.y, p.at.z, (p.at.rotationY * Math.PI) / 180, p.scale)));
  }
  return [...squares.values()].map(({ models, index, places, plants }) => {
    const merged = mergeGeometries(models, false);
    if (!merged) throw new Error('office3d: furniture could not be merged');
    mergeUnseen(merged, models);
    merged.computeBoundingSphere();
    merged.userData.far = { index, places } satisfies FarView;
    merged.userData.plants = plants;
    return merged;
  });
}

/**
 * What the room draws of one square: its simple version until the camera is near one of its pieces. One instance: a
 * plain mesh would need shader programs of its own beside those of the instanced furniture.
 */
export function quarterBatch(merged: THREE.BufferGeometry): InstanceBatch {
  const batch = bakedBatch(merged, 1, true);
  drawFarOrFull(batch.meshes[0], farViewOf(merged), merged.userData.plants as readonly PlantRange[]);
  return batch;
}
