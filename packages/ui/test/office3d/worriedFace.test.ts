import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { CHARACTER_MODELS } from '../../src/office3d/logic/profile.ts';
import { friendlyFace } from '../../src/office3d/scene/friendlyFaces.ts';
import { cutMesh } from '../../src/office3d/scene/meshCuts.ts';
import { sharedGeometryCount } from '../../src/office3d/scene/sharedGeometry.ts';
import { BROW_TRIANGLES, mouthCorners } from '../../src/office3d/scene/worriedFace.ts';

async function headOf(model: string): Promise<THREE.SkinnedMesh> {
  const buf = readFileSync(new URL(`../../public${model}`, import.meta.url));
  const loader = new GLTFLoader().register(() => ({ name: 'no-images', loadTexture: () => Promise.resolve(new THREE.Texture()) }));
  const gltf = await loader.parseAsync(buf.buffer.slice(buf.byteOffset, buf.byteOffset + buf.byteLength), '');
  // As scene/modelCache.ts hands it out.
  friendlyFace(model, gltf.scene);
  return gltf.scene.getObjectByName('head-mesh') as THREE.SkinnedMesh;
}

/** Mean height of the mouth near its middle minus that near its corners: a smile hangs down in the middle. */
function sag(g: THREE.BufferGeometry, corners: readonly number[]): number {
  const p = g.getAttribute('position');
  const mean = (list: number[]) => list.reduce((s, i) => s + p.getY(i), 0) / list.length;
  return mean(corners.filter(i => Math.abs(p.getX(i)) < 0.02)) - mean(corners.filter(i => Math.abs(p.getX(i)) > 0.03));
}

/** Every triangle of the face's own flat pieces looks forward. */
function facesForward(g: THREE.BufferGeometry, of: ReadonlySet<number>): boolean {
  const p = g.getAttribute('position');
  const index = g.index!;
  for (let t = 0; t < index.count; t += 3) {
    const c = [0, 1, 2].map(k => index.getX(t + k));
    if (!c.every(i => of.has(i))) continue;
    const [a, b, d] = c.map(i => new THREE.Vector3().fromBufferAttribute(p, i));
    if (b.sub(a).cross(d.sub(a)).z <= 0) return false;
  }
  return true;
}

test('a worried face on every character: the smile upside down, two brows, near and far, and the smile comes back', async () => {
  for (const model of CHARACTER_MODELS) {
    const head = await headOf(model);
    const born = head.geometry;
    const before = born.getAttribute('position').array.slice();
    const mouth = mouthCorners(born.getAttribute('position'), born.getAttribute('uv'));
    assert.ok(mouth.length >= 8, `${model}: a mouth`);
    const smile = sag(born, mouth);
    assert.ok(smile < -0.004, `${model} smiles: ${smile}`);
    for (const cuts of [{ worried: true }, { worried: true, far: true }, { worried: true, cover: { hat: true } }]) {
      const undo = cutMesh(head, cuts);
      const g = head.geometry;
      assert.notEqual(g, born);
      assert.ok(Math.abs(sag(g, mouth) + smile) < 1e-5, `${model}: the corners of the mouth are down`);
      const reach = (of: THREE.BufferGeometry) => { const y = mouth.map(i => of.getAttribute('position').getY(i)); return [Math.min(...y), Math.max(...y)]; };
      reach(g).forEach((y, i) => assert.ok(Math.abs(y - reach(born)[i]) < 1e-5, `${model}: the mouth is where it was: ${reach(g)}, born ${reach(born)}`));
      const from = born.getAttribute('position').count;
      assert.equal(g.getAttribute('position').count, from + 8);
      const brows = new Set(Array.from({ length: 8 }, (_, i) => from + i));
      const last = [...g.index!.array].slice(-BROW_TRIANGLES * 3);
      assert.ok(last.every(i => brows.has(i)));
      assert.ok(facesForward(g, brows) && facesForward(g, new Set(mouth)), `${model}: seen from the front`);
      const p = g.getAttribute('position');
      const inner = [...brows].filter(i => Math.abs(p.getX(i)) < 0.05).map(i => p.getY(i));
      const outer = [...brows].filter(i => Math.abs(p.getX(i)) > 0.05).map(i => p.getY(i));
      assert.ok(Math.max(...inner) > Math.max(...outer) + 0.015, 'the brows rise towards the middle');
      for (const a of Object.values(g.attributes)) assert.equal(a.count, from + 8);
      undo();
      assert.equal(head.geometry, born);
    }
    assert.deepEqual(born.getAttribute('position').array, before, 'the model itself is never changed');
  }
  assert.equal(sharedGeometryCount(), 0);
});

test('without anything left out only the brows are added', async () => {
  const head = await headOf(CHARACTER_MODELS[0]);
  const triangles = head.geometry.index!.count / 3;
  const undo = cutMesh(head, { worried: true });
  assert.equal(head.geometry.index!.count / 3, triangles + BROW_TRIANGLES);
  undo();
});
