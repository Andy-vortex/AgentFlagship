// The two faces that are made friendlier when their models are loaded (scene/friendlyFaces.ts), on the real files.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { CHARACTER_MODELS } from '../../src/office3d/logic/profile.ts';
import { friendlyFace } from '../../src/office3d/scene/friendlyFaces.ts';

async function load(model: string): Promise<THREE.Object3D> {
  const file = readFileSync(new URL('../../public' + model, import.meta.url));
  const loader = new GLTFLoader().register(() => ({ name: 'no-images', loadTexture: () => Promise.resolve(new THREE.Texture()) }));
  return (await loader.parseAsync(file.buffer.slice(file.byteOffset, file.byteOffset + file.byteLength) as ArrayBuffer, '')).scene;
}
const head = (scene: THREE.Object3D) => (scene.getObjectByName('head-mesh') as THREE.Mesh).geometry;
const flat = (g: THREE.BufferGeometry) => [...g.getAttribute('position').array, ...g.index!.array];
/** The corners on the front of the face within a box. */
const corners = (g: THREE.BufferGeometry, x: [number, number], y: [number, number]) => {
  const p = g.getAttribute('position');
  return Array.from({ length: p.count }, (_, i) => new THREE.Vector3().fromBufferAttribute(p, i))
    .filter(v => v.z > 0.12 && v.x >= x[0] && v.x <= x[1] && v.y >= y[0] && v.y <= y[1]);
};
const area = (g: THREE.BufferGeometry, inside: (v: THREE.Vector3) => boolean) => {
  const [p, index] = [g.getAttribute('position'), g.index!];
  let forward = 0;
  for (let t = 0; t < index.count; t += 3) {
    const [a, b, c] = [0, 1, 2].map(k => new THREE.Vector3().fromBufferAttribute(p, index.getX(t + k)));
    if ([a, b, c].every(inside)) forward += b.sub(a).cross(c.sub(a)).z;
  }
  return forward;
};

test('the alien smiles: the corners of the mouth are above its middle, and it is still seen from the front', async () => {
  const model = CHARACTER_MODELS.find(m => m.endsWith('alien.glb'))!;
  const scene = await load(model);
  const mouthOf = () => corners(head(scene), [-0.047, 0.047], [0.4, 0.437]);
  const shape = () => {
    const mouth = mouthOf();
    const mean = (vs: THREE.Vector3[]) => vs.reduce((s, v) => s + v.y, 0) / vs.length;
    return mean(mouth.filter(v => Math.abs(v.x) > 0.035)) - mean(mouth.filter(v => Math.abs(v.x) < 0.02));
  };
  const inMouth = (v: THREE.Vector3) => v.z > 0.12 && Math.abs(v.x) < 0.047 && v.y > 0.4 && v.y < 0.437;
  assert.ok(shape() < -0.003, `as it came: ${shape()}`);
  const [count, before] = [head(scene).index!.count, area(head(scene), inMouth)];
  friendlyFace(model, scene);
  assert.ok(shape() > 0.003, `now: ${shape()}`);
  assert.equal(head(scene).index!.count, count);
  assert.ok(before > 0 && Math.abs(area(head(scene), inMouth) - before) < 1e-6, 'as large, and facing forward');
});

test('the eyes of male-f are as high on the inside as on the outside, and both the same', async () => {
  const model = CHARACTER_MODELS.find(m => m.endsWith('character-male-f.glb'))!;
  const scene = await load(model);
  const slant = (side: 1 | -1) => {
    const eye = corners(head(scene), side > 0 ? [0.04, 0.105] : [-0.105, -0.04], [0.448, 0.51]);
    const mid = eye.reduce((s, v) => s + Math.abs(v.x), 0) / eye.length;
    const top = (outer: boolean) => Math.max(...eye.filter(v => (Math.abs(v.x) > mid + 0.01) === outer && Math.abs(Math.abs(v.x) - mid) > 0.01).map(v => v.y));
    return top(true) - top(false);
  };
  assert.ok(slant(1) > 0.015 && slant(-1) > 0.015, `as it came: ${slant(1)}, ${slant(-1)}`);
  friendlyFace(model, scene);
  assert.ok(Math.abs(slant(1)) < 1e-4 && Math.abs(slant(-1)) < 1e-4, `now: ${slant(1)}, ${slant(-1)}`);
});

test('everybody else is as the file has them, and the model cache asks for every model', async () => {
  for (const model of CHARACTER_MODELS) {
    if (/alien|character-male-f/.test(model)) continue;
    const scene = await load(model);
    const before = flat(head(scene));
    friendlyFace(model, scene);
    assert.deepEqual(flat(head(scene)), before, model);
  }
  const cache = readFileSync(new URL('../../src/office3d/scene/modelCache.ts', import.meta.url), 'utf8');
  assert.match(cache, /^\s*friendlyFace\(path, gltf\.scene\);$/m);
});
