// What the user has put out in 「布置办公室」, as very few meshes: however many kinds of furniture stand in the
// room, each quarter of the room is one geometry, so one draw call per pass (up to 120 pieces of 30 kinds, each its
// own batch, took one per kind). A quarter out of the picture is not drawn. Built anew when a piece is put out,
// moved or taken away, which takes a few milliseconds. No React; test/office3d/placedFurniture.test.ts.
import * as THREE from 'three';
import { mergeGeometries } from 'three/examples/jsm/utils/BufferGeometryUtils.js';
import { placeMatrix, type PieceView } from './instancing.ts';
import { mergeUnseen } from './unseen.ts';

/** Which quarter of the room a piece stands in, 0..3 ((0, 0) is the middle of the main room). */
export function quarterOf(at: { x: number; z: number }): number {
  return (at.x < 0 ? 0 : 1) + (at.z < 0 ? 0 : 2);
}

/**
 * One geometry per quarter that has furniture. `baked` holds each model as one geometry with its colours in the
 * vertices (instancing.ts bakeModel); a model that is not there (still loading, or missing) is left out.
 */
export function mergePieces(pieces: readonly PieceView[], baked: ReadonlyMap<string, THREE.BufferGeometry>): THREE.BufferGeometry[] {
  const quarters: THREE.BufferGeometry[][] = [[], [], [], []];
  for (const p of pieces) {
    const model = baked.get(p.model);
    if (!model) continue;
    quarters[quarterOf(p.at)].push(model.clone().applyMatrix4(placeMatrix(p.at.x, p.at.y, p.at.z, (p.at.rotationY * Math.PI) / 180, p.scale)));
  }
  return quarters.filter(q => q.length > 0).map(q => {
    const merged = mergeGeometries(q, false);
    if (!merged) throw new Error('office3d: furniture could not be merged');
    mergeUnseen(merged, q);
    merged.computeBoundingSphere();
    return merged;
  });
}
