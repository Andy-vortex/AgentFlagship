import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import * as THREE from 'three';
import * as assets from '../../../../scripts/assets-notices.mjs';
import { ModelCache } from '../../src/office3d/scene/modelCache.ts';
import { sharedTextureCount } from '../../src/office3d/scene/sharedTextures.ts';

const ORIGIN = 'http://127.0.0.1:1';
const FEMALE_A = '/models/characters/character-female-a.glb';
const MALE_A = '/models/characters/character-male-a.glb';

/** The browser parts the loader needs, over the shipped files: requests are counted, a picture is an empty bitmap. */
const requests: string[] = [];
let pictures = true;
/** What the loader reads of a response; without a body stream it takes the bytes at once. */
const answer = (bytes: Uint8Array<ArrayBuffer>) => ({ status: 200, arrayBuffer: () => Promise.resolve(bytes.buffer), blob: () => Promise.resolve(new Blob([bytes])) });
class FakeRequest {
  readonly url: string;
  constructor(url: string) { this.url = url; }
}
Object.assign(globalThis, {
  self: globalThis,
  Request: FakeRequest,
  createImageBitmap: () => Promise.resolve({ width: 512, height: 512, close: () => {} }),
  fetch: (input: string | FakeRequest) => {
    const url = typeof input === 'string' ? input : input.url;
    const name = url.replace(/^https?:\/\/[^/]+/, '').replace(/^\/models\//, '');
    requests.push(name);
    if (name.endsWith('.png')) return pictures ? Promise.resolve(answer(new Uint8Array(1))) : Promise.reject(new Error('offline'));
    const file = readFileSync(path.join(assets.MODELS_DIR, name));
    return Promise.resolve(answer(new Uint8Array(file)));
  },
});

function mapsOf(root: THREE.Object3D): Set<THREE.Texture> {
  const out = new Set<THREE.Texture>();
  root.traverse(o => {
    const map = ((o as THREE.Mesh).material as THREE.MeshStandardMaterial | undefined)?.map;
    if (map) out.add(map);
  });
  return out;
}
const freed = (texture: THREE.Texture) => {
  const count = { n: 0 };
  texture.addEventListener('dispose', () => count.n++);
  return count;
};
const settled = () => new Promise(r => setTimeout(r, 0));

test('all characters share one colour map, asked for once, and it goes with the last model', async () => {
  requests.length = 0;
  const cache = new ModelCache(ORIGIN);
  const [a, b] = await Promise.all([cache.load(FEMALE_A), cache.load(MALE_A)]);
  const maps = new Set([...mapsOf(a.gltf.scene), ...mapsOf(b.gltf.scene)]);
  assert.equal(maps.size, 1, 'one texture for both models');
  assert.equal(requests.filter(r => r.endsWith('colormap.png')).length, 1);
  assert.deepEqual(sharedTextureCount(), { textures: 1, users: 2 });
  const count = freed([...maps][0]);
  cache.dispose();
  await settled();
  assert.equal(count.n, 1, 'freed exactly once');
  assert.deepEqual(sharedTextureCount(), { textures: 0, users: 0 });
});

test('a model that goes leaves the texture to the one that stays, and a later scene loads it anew', async () => {
  const [first, second] = [new ModelCache(ORIGIN), new ModelCache(ORIGIN)];
  const [a, b] = [await first.load(FEMALE_A), await second.load(MALE_A)];
  const [map] = mapsOf(b.gltf.scene);
  assert.ok(mapsOf(a.gltf.scene).has(map));
  const count = freed(map);
  first.dispose();
  await settled();
  assert.equal(count.n, 0, 'the other model still wears it');
  assert.deepEqual(sharedTextureCount(), { textures: 1, users: 1 });
  second.dispose();
  second.dispose();
  await settled();
  assert.equal(count.n, 1);
  const third = new ModelCache(ORIGIN);
  const c = await third.load(FEMALE_A);
  assert.ok(!mapsOf(c.gltf.scene).has(map), 'a freed texture is not handed out again');
  third.dispose();
  await settled();
  assert.deepEqual(sharedTextureCount(), { textures: 0, users: 0 });
});

test('a scene that closes while models are loading, a picture that is missing: nothing is kept', async () => {
  const cache = new ModelCache(ORIGIN);
  const loading = cache.load(FEMALE_A);
  cache.dispose();
  await loading;
  await settled();
  assert.deepEqual(sharedTextureCount(), { textures: 0, users: 0 });

  pictures = false;
  const errors = console.error;
  console.error = () => {};
  const offline = new ModelCache(ORIGIN);
  await offline.load(FEMALE_A);
  pictures = true;
  const back = await offline.load(MALE_A);
  console.error = errors;
  assert.equal(mapsOf(back.gltf.scene).size, 1, 'asked for again after it failed once');
  offline.dispose();
  await settled();
  assert.deepEqual(sharedTextureCount(), { textures: 0, users: 0 });
});
