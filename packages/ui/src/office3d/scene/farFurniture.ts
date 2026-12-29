// The furniture people put out, seen from the usual distance: fewer triangles for the same corners. Whoever comes
// close sees the whole thing. Both versions are lists of the same corners in one geometry (scene/placedFurniture.ts
// makes one per quarter of the room), so this takes no draw call, no geometry and no texture, and a plant that moves
// moves in both. The shadow is always that of the whole thing. Pure but for the mesh hooks;
// test/office3d/farFurniture.test.ts.
import * as THREE from 'three';
import { Facing, faceBy, type Living } from './facing.ts';
import { colourCells } from './leanMesh.ts';
import { simplifiedIndex } from './simplify.ts';
import { DOWN_DEG } from './unseen.ts';

/** Area times squared distance (room units) a corner may cost at most: about a pixel in the usual view … */
export const FAR_ERROR = 1.1e-5;
/** … and less for a small thing: this share of the fourth power of its size (from corner to corner of its box). */
export const FAR_SHARE = 7e-6;
/** A quarter of the room is drawn in full while the camera is this near to a piece in it (room units) … */
export const FULL_WITHIN = 6;
/** … and stays so until a little further away, so nothing flickers at the limit. */
const STAY = 1.08;
const DOWN = -Math.cos((DOWN_DEG * Math.PI) / 180);

const known = new WeakMap<THREE.BufferGeometry, readonly number[]>();
/** The corners of the simple version of one baked model (position, normal, color; not changed), made once for each. */
export function farIndex(model: THREE.BufferGeometry): readonly number[] {
  const hit = known.get(model);
  if (hit) return hit;
  const { position, normal, color } = model.attributes;
  const total = Math.min(model.index ? model.index.count : position.count, model.drawRange.count);
  const shape = new THREE.BufferGeometry();
  shape.setAttribute('position', position);
  shape.setAttribute('normal', normal);
  shape.setAttribute('uv', colourCells(color));
  shape.setIndex(Array.from({ length: total }, (_, i) => (model.index ? model.index.getX(i) : i)));
  shape.computeBoundingBox();
  const size = shape.boundingBox!.min.distanceTo(shape.boundingBox!.max);
  const kept = simplifiedIndex(shape, 0, Math.min(FAR_ERROR, FAR_SHARE * size ** 4));
  const [a, b, c] = [new THREE.Vector3(), new THREE.Vector3(), new THREE.Vector3()];
  const out: number[] = [];
  for (let i = 0; i < kept.length; i += 3) {
    [a, b, c].forEach((v, k) => v.fromBufferAttribute(position, kept[i + k]));
    // The underside is never in the picture (unseen.ts), and the simple version throws no shadow.
    if (b.sub(a).cross(c.sub(a)).normalize().y >= DOWN) out.push(kept[i], kept[i + 1], kept[i + 2]);
  }
  known.set(model, out);
  return out;
}

export interface FarView {
  /** The simple version of all of it. */
  readonly index: readonly number[];
  /** Where the pieces stand. */
  readonly places: readonly THREE.Vector3[];
}

/**
 * Lets `mesh`, whose geometry is one of its own, draw `far` until the camera is near one of its pieces. Call it once the
 * geometry's own list is final (unseen.ts sorts it): the simple version goes in front of that. Of either, only what looks
 * at the camera is drawn (facing.ts); `living`: the corners that move.
 */
export function drawFarOrFull(mesh: THREE.InstancedMesh, far: FarView, living: readonly Living[] = []): void {
  const { geometry } = mesh;
  const own = geometry.index;
  if (!own) return;
  const simple = far.index.length;
  const full = Math.min(own.count, geometry.drawRange.count);
  geometry.setIndex([...far.index, ...own.array]);
  const [SIMPLE, FULL] = [0, 1];
  const stretches = [{ start: 0, count: simple }, { start: simple, count: full }];
  const facing = new Facing(mesh, stretches, living);
  faceBy(mesh, facing);
  let near = false;
  const whole = () => { const { start, count } = stretches[near ? FULL : SIMPLE]; geometry.setDrawRange(start, count); };
  whole();
  const eye = new THREE.Vector3();
  mesh.onBeforeRender = (_renderer, _scene, camera) => {
    eye.setFromMatrixPosition(camera.matrixWorld);
    const reach = FULL_WITHIN * (near ? STAY : 1);
    near = far.places.some(p => p.distanceTo(eye) < reach);
    facing.cut(near ? FULL : SIMPLE, camera);
  };
  mesh.onBeforeShadow = () => geometry.setDrawRange(simple, own.count);
  mesh.onAfterShadow = whole;
}
