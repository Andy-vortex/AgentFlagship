// Block K6: the furniture drawn by code is cheap enough for the room's budget, faces the front like the pack's
// models, never asks the server for a file, and is what a teddy bear, a meeting table and the milestones' gifts look like.
import assert from 'node:assert/strict';
import test from 'node:test';
import * as THREE from 'three';
import { MADE_MODELS, FURNITURE_MODELS, LEGACY_MODEL_IDS, drawnModel, isAllowedModelPath } from '../../src/office3d/logic/furniture.ts';
import { ModelCache } from '../../src/office3d/scene/modelCache.ts';
import { leanGeometry } from '../../src/office3d/scene/leanMesh.ts';
import { madeGeometry } from '../../src/office3d/scene/madeFurniture.ts';

const triangles = (g: THREE.BufferGeometry) => (g.index?.count ?? g.getAttribute('position').count) / 3;

/** Area of the faces of one colour that look to the front (+z) and to the back. */
function painted(g: THREE.BufferGeometry, wanted: (c: THREE.Color) => boolean): { front: number; back: number } {
  const [p, c] = [g.getAttribute('position'), g.getAttribute('color')];
  const out = { front: 0, back: 0 };
  for (let t = 0; t < triangles(g); t++) {
    const at = [0, 1, 2].map(k => (g.index ? g.index.getX(t * 3 + k) : t * 3 + k));
    if (!wanted(new THREE.Color().fromBufferAttribute(c, at[0]))) continue;
    const [a, b, d] = at.map(i => new THREE.Vector3().fromBufferAttribute(p, i));
    const n = b.sub(a).cross(d.sub(a)).multiplyScalar(0.5);
    out[n.z > 0 ? 'front' : 'back'] += Math.abs(n.z);
  }
  return out;
}

test('each piece drawn by code stands on the floor and has at most 700 triangles, all of them together 2,400', () => {
  let all = 0;
  for (const model of Object.values(MADE_MODELS)) {
    const g = leanGeometry(madeGeometry(model));
    g.computeBoundingBox();
    assert.ok(Math.abs(g.boundingBox!.min.y) < 0.006, model + ' stands on the floor: ' + g.boundingBox!.min.y);
    assert.ok(triangles(g) >= 100 && triangles(g) <= 700, `${model}: ${triangles(g)} triangles`);
    all += triangles(g);
  }
  assert.ok(all <= 2_400, `all together ${all}`);
});

test('faces and boards look to the front: the bear\'s and the statue\'s dark eyes, the certificate; the sign can be read from both sides', () => {
  const dark = (c: THREE.Color) => c.r < 0.08 && c.g < 0.06 && c.b < 0.06;
  for (const model of [MADE_MODELS.teddy, MADE_MODELS.statue, MADE_MODELS.plaque]) {
    const { front, back } = painted(madeGeometry(model), dark);
    assert.ok(front > 0 && front >= back, `${model}: ${front} to the front, ${back} to the back`);
  }
  const deepRed = (c: THREE.Color) => c.r > 0.2 && c.r < 0.35 && c.g < 0.05;
  const sign = painted(madeGeometry(MADE_MODELS.goldenSign), deepRed);
  assert.ok(sign.front > 0.14 && sign.back > 0.14, JSON.stringify(sign));
});

test('a piece drawn by code needs no file: it is not on the loader\'s list and comes without a request', async t => {
  const asked: unknown[] = [];
  t.mock.method(globalThis, 'fetch', (url: unknown) => { asked.push(url); return Promise.reject(new Error('no request expected')); });
  const cache = new ModelCache('http://127.0.0.1:3001');
  for (const model of Object.values(MADE_MODELS)) {
    assert.equal(isAllowedModelPath(model), false, model);
    const { gltf } = await cache.load(model);
    assert.ok(gltf.scene.children.length > 0, model);
  }
  cache.dispose();
  assert.deepEqual(asked, []);
});

test('the pack\'s bear is a mounted hunting trophy: a teddy bear is shown in its place', () => {
  assert.equal(drawnModel(LEGACY_MODEL_IDS.bear), MADE_MODELS.teddy);
  assert.equal(drawnModel(FURNITURE_MODELS.radio), FURNITURE_MODELS.radio);
});
