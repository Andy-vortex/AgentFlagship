// scene/leanMesh.ts: furniture without the triangles nobody can see looks the same.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { FURNITURE_MODELS } from '../../src/office3d/logic/furniture.ts';
import { bakeModel } from '../../src/office3d/scene/instancing.ts';
import { leanGeometry } from '../../src/office3d/scene/leanMesh.ts';

const GLB = Object.values(FURNITURE_MODELS).filter(m => m.endsWith('.glb'));

async function baked(model: string): Promise<THREE.BufferGeometry> {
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

test('every model keeps its surface to a hair, its colours in place and its size, with fewer triangles', async () => {
  let [before, after] = [0, 0];
  for (const model of GLB) {
    const full = await baked(model);
    const all = faces(full);
    full.computeBoundingBox();
    const box = full.boundingBox!.clone();
    const lean = leanGeometry(full);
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
