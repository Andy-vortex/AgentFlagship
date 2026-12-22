// scene/leanMesh.ts: furniture without the triangles nobody can see looks the same.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { FURNITURE_MODELS, MADE_MODELS, isMadeModel } from '../../src/office3d/logic/furniture.ts';
import { bakeModel } from '../../src/office3d/scene/instancing.ts';
import { leanGeometry } from '../../src/office3d/scene/leanMesh.ts';
import { madeScene } from '../../src/office3d/scene/madeFurniture.ts';

const GLB = Object.values(FURNITURE_MODELS).filter(m => m.endsWith('.glb'));

async function baked(model: string): Promise<THREE.BufferGeometry> {
  if (isMadeModel(model)) return bakeModel(madeScene(model), new THREE.Vector3());
  const file = readFileSync(new URL('../../public' + model, import.meta.url));
  const { scene } = await new GLTFLoader().parseAsync(file.buffer.slice(file.byteOffset, file.byteOffset + file.byteLength), '');
  return bakeModel(scene, new THREE.Vector3());
}

interface Face { t: THREE.Triangle; n: THREE.Vector3; color: string }
function faces(g: THREE.BufferGeometry): Face[] {
  const [p, c, index] = [g.getAttribute('position'), g.getAttribute('color'), g.index!];
  return Array.from({ length: index.count / 3 }, (_, i) => {
    const t = new THREE.Triangle(...([0, 1, 2].map(k => new THREE.Vector3().fromBufferAttribute(p, index.getX(i * 3 + k))) as [THREE.Vector3, THREE.Vector3, THREE.Vector3]));
    const k = index.getX(i * 3);
    return { t, n: t.getNormal(new THREE.Vector3()), color: [c.getX(k), c.getY(k), c.getZ(k)].map(v => v.toFixed(3)).join() };
  });
}

/** Cushions have no face on the floor, no sliver and no board: all their 50 triangles are kept, none more is allowed here. */
const NOTHING_TO_SPARE: ReadonlySet<string> = new Set([FURNITURE_MODELS.pillow, FURNITURE_MODELS.pillowBlue, FURNITURE_MODELS.pillowLong, FURNITURE_MODELS.pillowBlueLong]);

test('every model, from a file or drawn by code, keeps its surface to a hair, its colours in place and its size, with fewer triangles', async () => {
  let [before, after] = [0, 0];
  for (const model of [...GLB, ...Object.values(MADE_MODELS)]) {
    const full = await baked(model);
    const all = faces(full);
    full.computeBoundingBox();
    const box = full.boundingBox!.clone();
    const lean = leanGeometry(full, model);
    const kept = faces(lean);
    lean.computeBoundingBox();
    assert.ok(lean.boundingBox!.min.distanceTo(box.min) < 0.005 && lean.boundingBox!.max.distanceTo(box.max) < 0.005, `${model}: another size`);
    assert.ok(kept.length > 20 && (NOTHING_TO_SPARE.has(model) ? kept.length === all.length && all.length === 50 : kept.length < all.length), `${model}: ${all.length} -> ${kept.length}`);
    const at = new THREE.Vector3();
    const near = new THREE.Vector3();
    for (const f of all) {
      const under = [f.t.a, f.t.b, f.t.c].every(v => v.y < box.min.y + 0.02) && f.n.y < -0.95;
      if (under || f.t.getArea() < 2e-5) continue;
      f.t.getMidpoint(at);
      const far = Math.min(...kept.filter(k => k.color === f.color).map(k => k.t.closestPointToPoint(at, near).distanceTo(at)));
      // A board of 14 by 14 cm may be 4 mm off, a groove as wide as a pencil line a little more, nothing over 2 cm.
      assert.ok(far < 0.02 && f.t.getArea() * far * far < 3e-7, `${model}: nothing of its colour where ${at.toArray().map(v => v.toFixed(3))} was`);
    }
    // What code draws has little to spare to begin with: the saving is counted on the files.
    if (isMadeModel(model)) continue;
    before += all.length;
    after += kept.length;
  }
  assert.ok(after < before * 0.85, `${before} -> ${after}`);
});

test('the underside goes only where the thing stands: a table top keeps its own, which throws its shadow', async () => {
  const lean = faces(leanGeometry(await baked(FURNITURE_MODELS.tableCoffee)));
  const down = lean.filter(f => f.n.y < -0.95);
  assert.ok(down.some(f => f.t.a.y > 0.1), 'the underside of the top is there');
  assert.equal(down.filter(f => Math.max(f.t.a.y, f.t.b.y, f.t.c.y) < 0.02).length, 0);
});

/** What a camera on the way `up` / `around` (degrees) sees of the triangles `g` draws, on `size` by `size` points: how near, and which colour. */
function seenFrom(g: THREE.BufferGeometry, up: number, around: number, sphere: THREE.Sphere, size: number): { depth: Float64Array; color: string[] } {
  const [u, a] = [(up * Math.PI) / 180, (around * Math.PI) / 180];
  const back = new THREE.Vector3(Math.cos(u) * Math.cos(a), Math.sin(u), Math.cos(u) * Math.sin(a));
  const right = new THREE.Vector3(Math.sin(a), 0, -Math.cos(a));
  const top = back.clone().cross(right);
  const depth = new Float64Array(size * size).fill(-Infinity);
  const color = Array.from({ length: size * size }, () => '');
  const drawn = Math.min(g.index?.count ?? g.getAttribute('position').count, g.drawRange.count) / 3;
  for (const f of faces(g).slice(0, drawn)) {
    const [q, r, s] = [f.t.a, f.t.b, f.t.c].map(v => {
      const from = v.clone().sub(sphere.center);
      return [(from.dot(right) / sphere.radius + 1) * size / 2, (from.dot(top) / sphere.radius + 1) * size / 2, from.dot(back)];
    });
    const area = (r[0] - q[0]) * (s[1] - q[1]) - (r[1] - q[1]) * (s[0] - q[0]);
    if (area <= 1e-9) continue;
    const span = (k: 0 | 1) => [Math.max(0, Math.ceil(Math.min(q[k], r[k], s[k]))), Math.min(size - 1, Math.floor(Math.max(q[k], r[k], s[k])))];
    const [[x0, x1], [y0, y1]] = [span(0), span(1)];
    for (let y = y0; y <= y1; y++) for (let x = x0; x <= x1; x++) {
      const e = ((r[0] - q[0]) * (y - q[1]) - (r[1] - q[1]) * (x - q[0])) / area;
      const h = ((x - q[0]) * (s[1] - q[1]) - (y - q[1]) * (s[0] - q[0])) / area;
      if (e < 0 || h < 0 || e + h > 1) continue;
      const z = q[2] + h * (r[2] - q[2]) + e * (s[2] - q[2]);
      if (z <= depth[y * size + x]) continue;
      depth[y * size + x] = z;
      color[y * size + x] = f.color;
    }
  }
  return { depth, color };
}

/** Points where the two pictures differ (4 mm nearer or farther, or another colour) and all eight neighbours do too: more than an outline a hair away. */
function patches(one: ReturnType<typeof seenFrom>, other: ReturnType<typeof seenFrom>, size: number): number {
  const off = one.color.map((c, i) => c !== other.color[i] || (c !== '' && Math.abs(one.depth[i] - other.depth[i]) > 0.004));
  let n = 0;
  for (let y = 1; y < size - 1; y++) for (let x = 1; x < size - 1; x++) {
    if ([-1, 0, 1].every(j => [-1, 0, 1].every(i => off[(y + j) * size + x + i]))) n++;
  }
  return n;
}

test('what code draws looks the same from every side: no face that shows is missing', () => {
  const size = 320;
  for (const model of Object.values(MADE_MODELS)) {
    const full = bakeModel(madeScene(model), new THREE.Vector3());
    full.computeBoundingSphere();
    const sphere = full.boundingSphere!.clone();
    const sides = [12, 35, 65].flatMap(up => [10, 55, 100, 145, 190, 235, 280, 325].map(around => [up, around] as const));
    const before = sides.map(([up, around]) => seenFrom(full, up, around, sphere, size));
    const lean = leanGeometry(full, model);
    for (const [i, [up, around]] of sides.entries()) {
      assert.equal(patches(before[i], seenFrom(lean, up, around, sphere, size), size), 0, `${model} from ${up}° up, ${around}° around`);
    }
  }
});
