// A piece of furniture without the triangles nobody can see: the undersides it stands on, slivers without area, and
// the corners along flat boards and gentle rounds that change its outline by less than a hair. It looks the same and
// throws the same shadow; the twenty desks alone save about a thousand triangles, which is what lets a full room hold
// twice as many kinds of furniture. Pure; test/office3d/leanMesh.test.ts.
import * as THREE from 'three';
import { simplifiedIndex } from './simplify.ts';
import { hideInsideFaces } from './unseen.ts';
import { SEEN_INTO } from '../logic/furniture.ts';

/** A face this close to the lowest point of the model, looking straight down, lies on what the model stands on. */
const STANDS_ON = 0.02;
/** Area times squared distance (room units) a corner may cost at most: a millimetre on a table top. */
const MOST_ERROR = 1e-8;

/** Which colour each corner has, as the cell of a colour table simplify.ts reads from `uv` (up to 32 colours). */
export function colourCells(color: THREE.BufferAttribute | THREE.InterleavedBufferAttribute): THREE.BufferAttribute {
  const known = new Map<string, number>();
  const uv = new Float32Array(color.count * 2);
  for (let i = 0; i < color.count; i++) {
    const key = [color.getX(i), color.getY(i), color.getZ(i)].map(v => v.toFixed(3)).join();
    const cell = known.get(key) ?? known.size;
    known.set(key, cell);
    if (cell >= 32) throw new Error('office3d: a model with more than 32 colours');
    uv.set([((cell % 8) + 0.5) / 8, (Math.floor(cell / 8) + 0.5) / 4], i * 2);
  }
  return new THREE.BufferAttribute(uv, 2);
}

/** `geometry` (position, normal, color) with only the triangles and corners that show; frees the one given. What lies inside is left to the shadow, unless `model` is one with gaps. */
export function leanGeometry(geometry: THREE.BufferGeometry, model = ''): THREE.BufferGeometry {
  const { position, normal, color } = geometry.attributes;
  const from = geometry.index ?? new THREE.BufferAttribute(Uint32Array.from({ length: position.count }, (_, i) => i), 1);
  geometry.computeBoundingBox();
  const floor = geometry.boundingBox!.min.y + STANDS_ON;
  const [a, b, c] = [new THREE.Vector3(), new THREE.Vector3(), new THREE.Vector3()];
  const seen: number[] = [];
  for (let i = 0; i < from.count; i += 3) {
    const corners = [from.getX(i), from.getX(i + 1), from.getX(i + 2)];
    [a, b, c].forEach((v, k) => v.fromBufferAttribute(position, corners[k]));
    const under = a.y < floor && b.y < floor && c.y < floor;
    const facing = b.sub(a).cross(c.sub(a));
    if (facing.length() < 1e-10 || (under && facing.normalize().y < -0.95)) continue;
    seen.push(...corners);
  }
  const shape = new THREE.BufferGeometry();
  shape.setAttribute('position', position);
  shape.setAttribute('normal', normal);
  shape.setAttribute('uv', colourCells(color));
  shape.setIndex(seen);
  const kept = simplifiedIndex(shape, 0, MOST_ERROR);
  const place = new Map<number, number>();
  for (const i of kept) if (!place.has(i)) place.set(i, place.size);
  const out = new THREE.BufferGeometry();
  for (const [name, attribute] of [['position', position], ['normal', normal], ['color', color]] as const) {
    const values = new Float32Array(place.size * 3);
    for (const [i, k] of place) values.set([attribute.getX(i), attribute.getY(i), attribute.getZ(i)], k * 3);
    out.setAttribute(name, new THREE.BufferAttribute(values, 3));
  }
  out.setIndex(Array.from(kept, i => place.get(i)!));
  geometry.dispose();
  if (!SEEN_INTO.has(model)) hideInsideFaces(out);
  return out;
}
