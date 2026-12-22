// Block U9: the pets as they are drawn: light enough, standing on the floor, moving by their joints, all in one mesh.
import assert from 'node:assert/strict';
import test from 'node:test';
import * as THREE from 'three';
import { PET_KINDS, petAt, type PetAct, type PetGoal, type PetKind, type PetMotion } from '../../src/office3d/logic/pets.ts';
import { PetHerd } from '../../src/office3d/scene/petHerd.ts';
import { GLAD_SECONDS, gladness, openEyes, petPose, poseMatrices, type PoseInput } from '../../src/office3d/scene/petPose.ts';
import { PART, petGeometry, type PetBuild } from '../../src/office3d/scene/petShapes.ts';

const triangles = (b: PetBuild) => b.geometry.getAttribute('position').count / 3;
const WALKERS = PET_KINDS.filter(k => k !== 'goldfish' && k !== 'parrot');

/** The bounds of the posed pet, of some of its parts. */
function bounds(kind: PetKind, over: Partial<PoseInput>, parts?: readonly number[]): THREE.Box3 {
  const b = petGeometry(kind, 'near');
  const pose = petPose({ kind, act: 'stand', time: 0.7, seed: 1, glad: GLAD_SECONDS, gait: 0, ...over }, b.pivots, poseMatrices());
  const box = new THREE.Box3();
  const p = b.geometry.getAttribute('position');
  for (let i = 0; i < p.count; i++) if (b.parts[i] !== PART.heart && (!parts || parts.includes(b.parts[i]))) box.expandByPoint(new THREE.Vector3().fromBufferAttribute(p, i).applyMatrix4(pose[b.parts[i]]));
  return box;
}

test('at most 400 triangles a pet (design 9.1), far away about half of that, corners and colours complete', () => {
  for (const kind of PET_KINDS) {
    const [near, far] = [petGeometry(kind, 'near'), petGeometry(kind, 'far')];
    assert.ok(triangles(near) <= 400, `${kind}: ${triangles(near)}`);
    assert.ok(triangles(far) <= 220 && triangles(far) < triangles(near) * 0.7, `${kind} far: ${triangles(far)}`);
    for (const b of [near, far]) {
      const { position, normal, color } = b.geometry.attributes;
      assert.equal(b.parts.length, position.count);
      assert.equal(normal.count, position.count);
      assert.equal(color.count, position.count);
      for (const v of normal.array) assert.ok(Number.isFinite(v));
    }
  }
});

test('every face of a round body looks outwards: nothing is inside out', () => {
  for (const kind of PET_KINDS) {
    const { geometry, parts } = petGeometry(kind, 'near');
    const { position, normal } = geometry.attributes as Record<string, THREE.BufferAttribute>;
    const [a, b, c, n] = [0, 1, 2, 3].map(() => new THREE.Vector3());
    for (let i = 0; i < position.count; i += 3) {
      if (parts[i] === PART.heart) continue;
      a.fromBufferAttribute(position, i);
      b.fromBufferAttribute(position, i + 1).sub(a);
      c.fromBufferAttribute(position, i + 2).sub(a);
      n.fromBufferAttribute(normal, i);
      assert.ok(b.cross(c).dot(n) > 0, `${kind}: triangle ${i / 3} of part ${parts[i]}`);
    }
  }
});

test('in every pose a pet is on the floor: neither through it nor in the air', () => {
  for (const kind of WALKERS) for (const act of ['stand', 'walk', 'sit', 'lie', 'nap'] as PetAct[]) for (const gait of [0, 0.25, 0.6]) {
    const { min, max } = bounds(kind, { act, gait });
    assert.ok(min.y > -0.035 && min.y < 0.03, `${kind} ${act}: lowest at ${min.y.toFixed(3)}`);
    assert.ok(max.y < 0.5 && max.y > 0.2, `${kind} ${act}: highest at ${max.y.toFixed(3)}`);
  }
  assert.ok(bounds('orange-cat', { act: 'lie' }).max.y < bounds('orange-cat', { act: 'stand' }).max.y - 0.03, 'lying is lower');
});

test('it blinks, sleeps with its eyes shut, wags and shows a heart only after it was stroked', () => {
  const open = Array.from({ length: 200 }, (_, i) => openEyes(i * 0.05, 2));
  assert.ok(open.some(o => o < 0.2) && open.filter(o => o === 1).length > 150);
  const height = (over: Partial<PoseInput>) => { const b = bounds('shiba', over, [PART.eyes]); return b.max.y - b.min.y; };
  assert.ok(height({ act: 'nap' }) < height({ act: 'lie' }) * 0.6);
  assert.equal(gladness(GLAD_SECONDS), 0);
  assert.ok(gladness(1) > 0.9);
  const heart = (glad: number) => petPose({ kind: 'corgi', act: 'sit', time: 1, seed: 1, glad, gait: 0 }, petGeometry('corgi', 'far').pivots, poseMatrices())[PART.heart].getMaxScaleOnAxis();
  assert.equal(heart(GLAD_SECONDS), 0);
  assert.ok(heart(1) > 0.9);
});

const goal = (x: number, act: PetAct): PetGoal => ({ x, y: 0, z: 1, heading: 0, act, why: 'home', name: 'at' });

test('four pets are one draw call with its shadow, whatever they do; far ones cost less; nothing is made anew', () => {
  const kinds: PetKind[] = ['orange-cat', 'shiba', 'goldfish', 'parrot'];
  const pets = kinds.map((kind, i) => ({ id: 'p' + i, kind }));
  const herd = new PetHerd(pets);
  assert.equal(herd.batch.meshes.length, 1);
  const mesh = herd.batch.meshes[0];
  assert.ok(mesh.castShadow && mesh.count === 1);
  const motions = new Map<string, PetMotion>(pets.map((p, i) => [p.id, petAt(goal(i, 'sit'))]));
  const homes = new Map(pets.slice(0, 2).map((p, i) => [p.id, { x: i, z: 1, heading: 0 }]));
  const write = (detail: 'near' | 'far', time = 0, still = true) => herd.write(motions, homes, () => detail, () => GLAD_SECONDS, time, 0.05, still);
  write('near');
  const array = mesh.geometry.getAttribute('position').array;
  const near = mesh.geometry.drawRange.count;
  // Everybody, two baskets included.
  const baskets = 2 * (5 * 14 * 2 + 14) * 3;
  assert.equal(near, kinds.reduce((n, k) => n + petGeometry(k, 'near').geometry.getAttribute('position').count, 0) + baskets);
  write('far', 1);
  assert.ok(mesh.geometry.drawRange.count < near * 0.75);
  assert.equal(mesh.geometry.getAttribute('position').array, array);
  // Where the third one is: around x = 2.
  let [least, most] = [Infinity, -Infinity];
  for (let i = 0; i < mesh.geometry.drawRange.count; i++) { least = Math.min(least, array[i * 3]); most = Math.max(most, array[i * 3]); }
  assert.ok(least > -0.4 && most < 3.4, `${least} ${most}`);
  let disposed = 0;
  mesh.geometry.addEventListener('dispose', () => { disposed++; });
  herd.dispose();
  assert.equal(disposed, 1);
});

test('one pose turns into the next in a moment, or at once with reduced motion', () => {
  const herd = new PetHerd([{ id: 'p', kind: 'corgi' }]);
  const motions = new Map([['p', petAt(goal(0, 'stand'))]]);
  const write = (still: boolean) => herd.write(motions, new Map(), () => 'near', () => GLAD_SECONDS, 0, 0.05, still);
  write(false);
  assert.equal(herd.settling, false, 'the first picture is the pose itself');
  motions.get('p')!.act = 'lie';
  write(false);
  assert.equal(herd.settling, true);
  for (let i = 0; i < 10; i++) write(false);
  assert.equal(herd.settling, false);
  motions.get('p')!.act = 'sit';
  write(true);
  assert.equal(herd.settling, false);
  herd.dispose();
});
