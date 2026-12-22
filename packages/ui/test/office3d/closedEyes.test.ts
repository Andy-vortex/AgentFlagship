import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { CHARACTER_MODELS } from '../../src/office3d/logic/profile.ts';
import { LID_TRIANGLES, eyeCorners } from '../../src/office3d/scene/closedEyes.ts';
import { cutMesh, type Cuts } from '../../src/office3d/scene/meshCuts.ts';
import { sharedGeometryCount } from '../../src/office3d/scene/sharedGeometry.ts';

async function headOf(model: string): Promise<THREE.SkinnedMesh> {
  const buf = readFileSync(new URL(`../../public${model}`, import.meta.url));
  const loader = new GLTFLoader().register(() => ({ name: 'no-images', loadTexture: () => Promise.resolve(new THREE.Texture()) }));
  const gltf = await loader.parseAsync(buf.buffer.slice(buf.byteOffset, buf.byteOffset + buf.byteLength), '');
  return gltf.scene.getObjectByName('head-mesh') as THREE.SkinnedMesh;
}

/** The triangles drawn between `corners`. */
function trianglesOf(g: THREE.BufferGeometry, corners: readonly number[]): THREE.Vector3[][] {
  const own = new Set(corners);
  const p = g.getAttribute('position');
  const out: THREE.Vector3[][] = [];
  for (let t = 0; t < g.index!.count; t += 3) {
    const c = [0, 1, 2].map(k => g.index!.getX(t + k));
    if (c.every(i => own.has(i))) out.push(c.map(i => new THREE.Vector3().fromBufferAttribute(p, i)));
  }
  return out;
}

/** Lowest and highest drawn point of the eye at `x`. */
function spanAt(triangles: THREE.Vector3[][], x: number): [number, number] {
  let low = Infinity;
  let high = -Infinity;
  for (const t of triangles) for (const [a, b] of [[t[0], t[1]], [t[1], t[2]], [t[2], t[0]]]) {
    if (a.x === b.x || (x - a.x) * (x - b.x) > 0) continue;
    const y = a.y + ((b.y - a.y) * (x - a.x)) / (b.x - a.x);
    low = Math.min(low, y);
    high = Math.max(high, y);
  }
  return [low, high];
}

test('asleep on every character: each eye is a thin line that hangs down in the middle, and it opens again', async () => {
  for (const model of CHARACTER_MODELS) {
    const head = await headOf(model);
    const born = head.geometry;
    const before = born.getAttribute('position').array.slice();
    for (const cuts of [{ asleep: true }, { asleep: true, far: true }, { asleep: true, worried: true }] as Cuts[]) {
      const awake = cutMesh(head, { far: cuts.far });
      const open = head.geometry;
      const shown = [1, -1].map(side => trianglesOf(open, eyeCorners(born.getAttribute('position'), born.getAttribute('uv'), side as 1 | -1)).length > 0);
      awake();
      // One character wears glasses one cannot see through: from far away the eyes behind them are left out already.
      assert.deepEqual(shown, model.includes('male-a') && !model.includes('female') && cuts.far ? [false, false] : [true, true], model);
      const undo = cutMesh(head, cuts);
      const g = head.geometry;
      for (const side of [1, -1] as const) {
        const corners = eyeCorners(born.getAttribute('position'), born.getAttribute('uv'), side);
        assert.equal(corners.length, 8, `${model}: an eye`);
        const [openLow, openHigh] = spanAt(trianglesOf(born, corners), side * 0.074);
        assert.ok(openHigh - openLow > 0.035, 'open by birth');
        const lid = trianglesOf(g, corners);
        assert.equal(lid.length, shown[side > 0 ? 0 : 1] ? LID_TRIANGLES : 0, `${model}: the closed eye`);
        if (lid.length === 0) continue;
        for (const [a, b, c] of lid) assert.ok(b.clone().sub(a).cross(c.clone().sub(a)).z > 0, 'seen from the front');
        const [low, high] = spanAt(lid, side * 0.074);
        assert.ok(high - low < 0.02 && high > low, `${model}: a line, not an eye: ${high - low}`);
        for (const out of [0.044, 0.104]) {
          const [endLow, endHigh] = spanAt(lid, side * out);
          assert.ok(endHigh - endLow < 0.02, 'a line at its ends too');
          assert.ok((endLow + endHigh) / 2 > (low + high) / 2 + 0.004, 'the middle hangs down, unlike a smiling eye');
        }
      }
      undo();
      assert.equal(head.geometry, born);
    }
    assert.deepEqual(born.getAttribute('position').array, before, 'the model itself is never changed');
  }
  assert.equal(sharedGeometryCount(), 0);
});

test('closed eyes cost no triangle', async () => {
  for (const model of CHARACTER_MODELS) {
    const head = await headOf(model);
    const triangles = head.geometry.index!.count;
    const undo = cutMesh(head, { asleep: true });
    assert.equal(head.geometry.index!.count, triangles);
    undo();
  }
});

test('the open eyes do not stay on the GPU behind closed ones, and nothing is freed for no reason', async () => {
  const head = await headOf(CHARACTER_MODELS[0]);
  let freed = 0;
  head.geometry.addEventListener('dispose', () => { freed += 1; });
  const wake = cutMesh(head, { asleep: true });
  assert.equal(freed, 1, 'asleep: the model as loaded is no longer shown');
  const calm = cutMesh(head, { worried: true });
  assert.equal(freed, 1, 'it was not shown before either');
  calm();
  wake();
  assert.equal(freed, 1, 'awake: it is shown again');
});
