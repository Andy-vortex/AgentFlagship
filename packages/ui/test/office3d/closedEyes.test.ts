import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { clone as cloneSkinned } from 'three/examples/jsm/utils/SkeletonUtils.js';
import { CHARACTER_MODELS } from '../../src/office3d/logic/profile.ts';
import { EYE_SIDES, eyeCorners, eyelids } from '../../src/office3d/scene/closedEyes.ts';
import { friendlyFace } from '../../src/office3d/scene/friendlyFaces.ts';
import { cutMesh, type Cuts } from '../../src/office3d/scene/meshCuts.ts';
import { shareSkeletons } from '../../src/office3d/scene/personMotion.ts';

async function sceneOf(model: string): Promise<THREE.Group> {
  const buf = readFileSync(new URL(`../../public${model}`, import.meta.url));
  const loader = new GLTFLoader().register(() => ({ name: 'no-images', loadTexture: () => Promise.resolve(new THREE.Texture()) }));
  const { scene } = await loader.parseAsync(buf.buffer.slice(buf.byteOffset, buf.byteOffset + buf.byteLength), '');
  // As scene/modelCache.ts hands it out.
  friendlyFace(model, scene);
  return scene;
}

/** Somebody made of the model, as Person.tsx does it. */
function person(scene: THREE.Group) {
  const root = cloneSkinned(scene);
  shareSkeletons(root);
  const eyes = eyelids(root);
  return { root, eyes, head: root.getObjectByName('head-mesh') as THREE.SkinnedMesh };
}

/** Every corner of the head where the skeleton puts it. */
function posed(p: { root: THREE.Object3D; head: THREE.SkinnedMesh }): THREE.Vector3[] {
  p.root.updateMatrixWorld(true);
  const at = p.head.geometry.getAttribute('position');
  return Array.from({ length: at.count }, (_, i) => p.head.applyBoneTransform(i, new THREE.Vector3().fromBufferAttribute(at, i)));
}

/** The triangles drawn between `corners`. */
function trianglesOf(g: THREE.BufferGeometry, points: readonly THREE.Vector3[], corners: readonly number[]): THREE.Vector3[][] {
  const own = new Set(corners);
  const out: THREE.Vector3[][] = [];
  for (let t = 0; t < g.index!.count; t += 3) {
    const c = [0, 1, 2].map(k => g.index!.getX(t + k));
    if (c.every(i => own.has(i))) out.push(c.map(i => points[i]));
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

const far = (a: THREE.Vector3[], b: THREE.Vector3[]) => Math.max(...a.map((v, i) => v.distanceTo(b[i])));

test('asleep on every character: each eye is a thin line that hangs down in the middle, and it opens again', async () => {
  for (const model of CHARACTER_MODELS) {
    const scene = await sceneOf(model);
    const born = posed({ root: scene, head: scene.getObjectByName('head-mesh') as THREE.SkinnedMesh });
    const bones = (scene.getObjectByName('head-mesh') as THREE.SkinnedMesh).skeleton;
    const p = person(scene);
    assert.deepEqual([bones.bones.length, bones.boneInverses.length], [7, 7], 'the model keeps its own skeleton');
    const open = posed(p);
    assert.ok(far(born, open) < 1e-6, `${model}: eyelids alone change nothing`);
    const { position, uv } = p.head.geometry.attributes;
    const eyes = EYE_SIDES.map(side => eyeCorners(position, uv, side)).filter(corners => corners.length > 0);
    assert.equal(eyes.length, model.includes('alien') ? 3 : 2, `${model}: its eyes`);
    for (const cuts of [{}, { far: true }, { worried: true }] as Cuts[]) {
      const undo = cutMesh(p.head, cuts);
      const before = posed(p);
      p.eyes(true);
      const closed = posed(p);
      eyes.forEach((corners, n) => {
        const number = model.includes('male-f') && !model.includes('female') ? 6 : 8;
        assert.equal(corners.length, number, `${model}: an eye`);
        const xs = corners.map(i => position.getX(i));
        // The middle hangs lowest; the outer half of a longer eye is its lashes.
        const middle = n === 2 ? 0 : (n === 0 ? 1 : -1) * 0.072;
        const half = Math.min(middle - Math.min(...xs), Math.max(...xs) - middle);
        const lid = trianglesOf(p.head.geometry, closed, corners);
        // Behind glasses one cannot see through, or a patch: from far away such an eye is left out.
        const hidden = /[/-]male-[ae]\.glb$/.test(model) && !model.includes('female') || (model.endsWith('/character-male-g.glb') && n === 0);
        if (cuts.far && hidden) return assert.equal(lid.length, 0);
        assert.equal(lid.length, number - 2, model);
        const [openLow, openHigh] = spanAt(trianglesOf(p.head.geometry, open, corners), middle);
        assert.ok(openHigh - openLow > 0.035, 'open by birth');
        for (const [a, b, c] of lid) assert.ok(b.clone().sub(a).cross(c.clone().sub(a)).z > 0, `${model}: seen from the front`);
        const [low, high] = spanAt(lid, middle);
        assert.ok(high > low && high - low < 0.02, `${model}: a line, not an eye: ${high - low}`);
        for (const end of [middle - half * 0.89, middle + half * 0.89]) {
          const [endLow, endHigh] = spanAt(lid, end);
          assert.ok(endHigh - endLow < (number === 6 ? 0.009 : 0.02), `${model}: a line at its ends too, and one with upright ends gets thin there: ${endHigh - endLow}`);
          assert.ok((endLow + endHigh) / 2 > (low + high) / 2 + 0.002, 'the middle hangs down, unlike a smiling eye');
        }
      });
      const own = new Set(eyes.flat());
      assert.ok(closed.every((v, i) => own.has(i) || v.distanceTo(before[i]) < 1e-6), 'nothing but the eyes moves');
      p.eyes(false);
      undo();
      assert.ok(far(open, posed(p)) < 1e-6, `${model}: awake again`);
    }
  }
});

test('one sleeps and the other does not: they show the same geometry, and the lids fit into the one bone texture', async () => {
  const scene = await sceneOf(CHARACTER_MODELS[1]);
  const a = person(scene);
  const b = person(scene);
  a.eyes(true);
  assert.ok(a.head.geometry === b.head.geometry, 'what is on the GPU does not depend on who sleeps');
  assert.ok(far(posed(a), posed(b)) > 0.01);
  for (const { root, head } of [a, b]) {
    const body = root.getObjectByName('body-mesh') as THREE.SkinnedMesh;
    assert.ok(head.skeleton === body.skeleton, 'one skeleton');
    assert.equal(head.skeleton.boneMatrices.length, head.skeleton.bones.length * 16);
    assert.equal(head.skeleton.boneInverses.length, head.skeleton.bones.length);
    head.skeleton.update();
    head.skeleton.computeBoneTexture();
    assert.equal(head.skeleton.boneTexture!.image.width, 8, 'the same size as without them');
  }
});
