// scene/unseen.ts (block K6): faces that point straight down are left to the shadow map.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { ORBIT_LIMITS } from '../../src/office3d/logic/cameraControl.ts';
import { FURNITURE_BY_ASSET_KEY } from '../../src/office3d/logic/catalogArt.ts';
import { FURNITURE_MODELS, isMadeModel } from '../../src/office3d/logic/furniture.ts';
import { bakeModel, bakedBatch, chairParts, partsBatch } from '../../src/office3d/scene/instancing.ts';
import { leanGeometry } from '../../src/office3d/scene/leanMesh.ts';
import { madeScene } from '../../src/office3d/scene/madeFurniture.ts';
import { mergePieces } from '../../src/office3d/scene/placedFurniture.ts';
import { DOWN_DEG, hideDownFaces, hideInsideFaces, wholeShadow } from '../../src/office3d/scene/unseen.ts';

const FOV = 30;

test('no angle of the camera shows a face within the limit: the flattest ray of the picture still goes down steeper', () => {
  const flattest = 90 - (ORBIT_LIMITS.maxPolar * 180) / Math.PI - FOV / 2;
  assert.ok(flattest > DOWN_DEG, `${flattest}° down at least, ${DOWN_DEG}° left out`);
  // And so for every direction: a normal at the limit against every ray at the flattest.
  const tilt = (DOWN_DEG * Math.PI) / 180;
  const ray = (flattest * Math.PI) / 180;
  for (let turn = 0; turn < 360; turn += 5) {
    const t = (turn * Math.PI) / 180;
    const normal = new THREE.Vector3(Math.sin(tilt), -Math.cos(tilt), 0);
    assert.ok(normal.dot(new THREE.Vector3(Math.cos(ray) * Math.cos(t), -Math.sin(ray), Math.cos(ray) * Math.sin(t))) > 0, `${turn}°: seen from behind only`);
  }
});

test('the picture draws everything but the underside, the shadow map all of it, and nothing is lost', () => {
  const corners = (g: THREE.BufferGeometry, from: number, to: number) => {
    const p = g.getAttribute('position');
    const triangles: string[] = [];
    for (let i = from; i < to; i += 3) triangles.push([0, 1, 2].map(k => { const v = g.index!.getX(i + k); return [p.getX(v), p.getY(v), p.getZ(v)].join(); }).join(' '));
    return triangles;
  };
  const box = new THREE.BoxGeometry(1, 0.1, 1);
  const before = corners(box, 0, 36);
  assert.equal(hideDownFaces(box), 2);
  assert.deepEqual([...corners(box, 0, 36)].sort(), [...before].sort(), 'the same twelve triangles');
  assert.equal(box.drawRange.count, 30);
  assert.ok(corners(box, 30, 36).every(t => t.split(' ').every(c => Number(c.split(',')[1]) < 0)), 'the two left out are the underside');
  assert.ok(!corners(box, 0, 30).some(t => t.split(' ').every(c => Number(c.split(',')[1]) < 0)));

  const mesh = new THREE.Mesh(box);
  wholeShadow(mesh);
  const call = (hook: 'onBeforeShadow' | 'onAfterShadow') => (mesh[hook] as unknown as (...a: unknown[]) => void)(null, mesh, null, null, box, null, null);
  call('onBeforeShadow');
  assert.equal(box.drawRange.count, Infinity, 'while the shadow is drawn');
  call('onAfterShadow');
  assert.equal(box.drawRange.count, 30, 'and the picture as before');
});

test('a second time changes nothing, and what has no underside is drawn whole', () => {
  const box = new THREE.BoxGeometry(1, 1, 1);
  hideDownFaces(box);
  const index = Array.from(box.index!.array);
  assert.equal(hideDownFaces(box), 2);
  assert.deepEqual(Array.from(box.index!.array), index);
  const plane = new THREE.PlaneGeometry(1, 1);
  assert.equal(hideDownFaces(plane), 0);
  assert.equal(plane.drawRange.count, Infinity);
});

test('the batches of the room do it: a chair is drawn without its undersides and casts its whole shadow', () => {
  const batch = partsBatch(chairParts(), 1);
  const cut = batch.meshes.filter(m => m.geometry.drawRange.count !== Infinity);
  assert.ok(cut.length > 0);
  for (const m of cut) {
    const all = m.geometry.index!.count;
    assert.ok(m.geometry.drawRange.count < all);
    (m.onBeforeShadow as unknown as (...a: unknown[]) => void)(null, m, null, null, m.geometry, null, null);
    assert.equal(m.geometry.drawRange.count, Infinity);
  }
  batch.dispose();
});

async function lean(model: string): Promise<THREE.BufferGeometry> {
  if (isMadeModel(model)) return leanGeometry(bakeModel(madeScene(model), new THREE.Vector3()), model);
  const file = readFileSync(new URL('../../public' + model, import.meta.url));
  const { scene } = await new GLTFLoader().parseAsync(file.buffer.slice(file.byteOffset, file.byteOffset + file.byteLength), '');
  return leanGeometry(bakeModel(scene, new THREE.Vector3()), model);
}

/**
 * Draws all of `g` as the camera sees it from `up` and `around` (degrees), faces turned away left out, on a grid of
 * `size` by `size` points: the points where a triangle that the picture leaves out would be in front.
 */
function holes(g: THREE.BufferGeometry, up: number, around: number, size: number): number {
  const [u, a] = [(up * Math.PI) / 180, (around * Math.PI) / 180];
  const back = new THREE.Vector3(Math.cos(u) * Math.cos(a), Math.sin(u), Math.cos(u) * Math.sin(a));
  const right = new THREE.Vector3(Math.sin(a), 0, -Math.cos(a));
  const top = back.clone().cross(right);
  g.computeBoundingSphere();
  const { center, radius } = g.boundingSphere!;
  const p = g.getAttribute('position');
  const v = new THREE.Vector3();
  const at = Array.from({ length: p.count }, (_, i) => {
    v.fromBufferAttribute(p, i).sub(center);
    return [(v.dot(right) / radius + 1) * size / 2, (v.dot(top) / radius + 1) * size / 2, v.dot(back) / radius];
  });
  const depth = new Float64Array(size * size).fill(-Infinity);
  const out = new Uint8Array(size * size);
  for (let i = 0; i < g.index!.count; i += 3) {
    const [q, r, s] = [0, 1, 2].map(k => at[g.index!.getX(i + k)]);
    const area = (r[0] - q[0]) * (s[1] - q[1]) - (r[1] - q[1]) * (s[0] - q[0]);
    if (area <= 1e-9) continue;
    const span = (k: 0 | 1) => [Math.max(0, Math.ceil(Math.min(q[k], r[k], s[k]))), Math.min(size - 1, Math.floor(Math.max(q[k], r[k], s[k])))];
    const [[x0, x1], [y0, y1]] = [span(0), span(1)];
    for (let y = y0; y <= y1; y++) for (let x = x0; x <= x1; x++) {
      const e = ((r[0] - q[0]) * (y - q[1]) - (r[1] - q[1]) * (x - q[0])) / area;
      const f = ((x - q[0]) * (s[1] - q[1]) - (y - q[1]) * (s[0] - q[0])) / area;
      if (e < 0 || f < 0 || e + f > 1) continue;
      const z = q[2] + f * (r[2] - q[2]) + e * (s[2] - q[2]);
      if (z <= depth[y * size + x] + 1e-6) continue;
      depth[y * size + x] = z;
      out[y * size + x] = i >= g.drawRange.count ? 1 : 0;
    }
  }
  return out.reduce((n, o) => n + o, 0);
}

test('no hole in any piece of furniture from any side: what is left out is never in front', async () => {
  const models = [...new Set([...Object.values(FURNITURE_MODELS), ...Object.values(FURNITURE_BY_ASSET_KEY)])];
  assert.ok(models.length >= 65);
  let inside = 0;
  for (const model of models) {
    const g = await lean(model);
    inside += g.drawRange.count === Infinity ? 0 : (g.index!.count - g.drawRange.count) / 3;
    hideDownFaces(g);
    for (const up of [11, 16, 23, 32, 47, 67]) for (let around = 5; around < 360; around += 22) {
      assert.equal(holes(g, up, around, 160), 0, `${model} from ${up}° up, ${around}° around`);
    }
  }
  assert.ok(inside > 500, `only ${inside} triangles inside`);
});

test('what is inside a box is left out, what looks out of an open one is not', () => {
  const crate = (lid: boolean) => {
    const outer = new THREE.BoxGeometry(1, 1, 1).toNonIndexed();
    const ball = new THREE.IcosahedronGeometry(0.2, 0);
    const from = outer.getAttribute('position');
    const all: number[] = [];
    for (let i = 0; i < from.count; i += 3) {
      const isTop = [0, 1, 2].every(k => from.getY(i + k) > 0);
      if (lid || !isTop) for (let k = 0; k < 3; k++) all.push(from.getX(i + k), from.getY(i + k), from.getZ(i + k));
    }
    all.push(...ball.getAttribute('position').array);
    const g = new THREE.BufferGeometry();
    g.setAttribute('position', new THREE.Float32BufferAttribute(all, 3));
    return g;
  };
  assert.equal(hideInsideFaces(crate(true)), 22, 'the ball in the closed box, and its underside');
  const open = crate(false);
  const left = hideInsideFaces(open);
  assert.ok(left < 22 - 6, `${left}: the ball is seen from above`);
  assert.equal(open.index?.count ?? open.getAttribute('position').count, (10 + 20) * 3, 'nothing is lost');
  // A lid that only has its inner side is not drawn from above, so it covers nothing.
  const lid = new THREE.PlaneGeometry(1, 1).rotateX(Math.PI / 2).translate(0, 0.5, 0).toNonIndexed().getAttribute('position');
  const under = new THREE.BufferGeometry();
  under.setAttribute('position', new THREE.Float32BufferAttribute([...lid.array, ...crate(false).getAttribute('position').array], 3));
  assert.equal(hideInsideFaces(under), left + 2, 'the same as without it, and the lid itself');
});

test('pieces merged into one mesh each keep what they left out, and the shadow has everything', async () => {
  const model = '/models/furniture/kitchenFridge.glb';
  const fridge = await lean(model);
  const [all, drawn] = [fridge.index!.count, fridge.drawRange.count];
  assert.ok(drawn < all);
  const piece = (id: string, x: number) => ({ id, model, at: { x, y: 0, z: 1, rotationY: 90 }, scale: 1 });
  const [merged] = mergePieces([piece('a', 1), piece('b', 2)], new Map([[model, fridge]]));
  assert.equal(merged.index!.count, all * 2);
  assert.equal(merged.drawRange.count, drawn * 2);
  const corner = (g: THREE.BufferGeometry, i: number) => new THREE.Vector3().fromBufferAttribute(g.getAttribute('position'), g.index!.getX(i)).y.toFixed(4);
  for (let i = 0; i < drawn; i++) assert.equal(corner(merged, drawn + i), corner(fridge, i), 'the second one, in its order');
  const { meshes: [mesh] } = bakedBatch(merged, 1, true);
  assert.ok(mesh.geometry.drawRange.count <= drawn * 2);
  (mesh.onBeforeShadow as unknown as (...a: unknown[]) => void)(null, mesh, null, null, mesh.geometry, null, null);
  assert.equal(mesh.geometry.drawRange.count, Infinity);
});
