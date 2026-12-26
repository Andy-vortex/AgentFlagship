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

test('stroked, every pet is plainly glad: open eyes become two bows, round side up; the fish swim a lap', () => {
  for (const kind of PET_KINDS) {
    if (kind === 'goldfish') continue;
    const size = (part: number, glad: number) => { const b = bounds(kind, { act: 'sit', glad }, [part]); return b.isEmpty() ? 0 : b.max.x - b.min.x; };
    assert.ok(size(PART.eyes, GLAD_SECONDS) > 0.06 && size(PART.smile, GLAD_SECONDS) < 1e-6, `${kind}: open eyes at rest`);
    assert.ok(size(PART.eyes, 1) < 1e-6 && size(PART.smile, 1) > 0.06, `${kind}: smiling while stroked`);
    const asleep = (part: number) => bounds(kind, { act: 'nap' }, [part]).getSize(new THREE.Vector3()).x;
    assert.ok(asleep(PART.eyes) < 1e-6 && asleep(PART.smile) > 0.06, `${kind}: eyes shut, content, while asleep`);
    for (const detail of ['near', 'far'] as const) {
      // One bow: its middle is higher than its ends.
      const { geometry, parts } = petGeometry(kind, detail);
      const p = geometry.getAttribute('position');
      const right = [...parts.keys()].filter(i => parts[i] === PART.smile && p.getX(i) > 0).map(i => ({ x: p.getX(i), y: p.getY(i) })).sort((a, b) => a.x - b.x);
      const middle = right.filter(q => q.x > right[0].x + 1e-4 && q.x < right.at(-1)!.x - 1e-4);
      assert.ok(right.length > 0 && middle.every(q => q.y > right[0].y + 0.004 && q.y > right.at(-1)!.y + 0.004), `${kind} ${detail}`);
      // And in front of the open eyes, not behind the fur.
      assert.ok([...parts.keys()].some(i => parts[i] === PART.smile && p.getZ(i) > 0.05));
    }
  }
  const [near, m] = [petGeometry('goldfish', 'near'), poseMatrices()];
  let turned = 0;
  let last: number | null = null;
  for (let t = 0; t < GLAD_SECONDS; t += 0.05) {
    petPose({ kind: 'goldfish', act: 'stand', time: 0, seed: 1, glad: t, gait: 0 }, near.pivots, m);
    const at = new THREE.Vector3(0, 0.32, 0).applyMatrix4(m[PART.body]);
    const a = Math.atan2(at.z - 0.015, at.x);
    if (last !== null) turned += Math.abs(Math.atan2(Math.sin(a - last), Math.cos(a - last)));
    last = a;
  }
  assert.ok(turned > Math.PI * 2, `${turned}`);
});

test('a cat that sleeps lays its tail round itself: low, along its side and forward', () => {
  for (const kind of ['orange-cat', 'tuxedo-cat'] as const) {
    const [asleep, up] = [bounds(kind, { act: 'nap' }, [PART.tail]), bounds(kind, { act: 'stand' }, [PART.tail])];
    assert.ok(asleep.max.y < 0.13 && asleep.min.y > -0.01, `${kind}: ${asleep.min.y} .. ${asleep.max.y}`);
    assert.ok(up.max.y > 0.28);
    assert.ok(asleep.max.z > 0 && asleep.max.x > 0.07, `${kind}: forward beside the body`);
  }
});

test('the collar of the corgi stays clear of its chin, also when it lifts its head to be stroked', () => {
  const b = petGeometry('corgi', 'near');
  const p = b.geometry.getAttribute('position');
  const c = b.geometry.getAttribute('color');
  const blue = new THREE.Color('#3f7fbf');
  for (const over of [{ act: 'stand' }, { act: 'sit', glad: 1.2 }, { act: 'sit', glad: 1.45 }] as const) {
    const pose = petPose({ kind: 'corgi', time: 0.7, seed: 1, glad: GLAD_SECONDS, gait: 0, ...over }, b.pivots, poseMatrices());
    const at = [...b.parts.keys()].map(i => new THREE.Vector3().fromBufferAttribute(p, i).applyMatrix4(pose[b.parts[i]]));
    const collar = at.filter((_, i) => b.parts[i] === PART.body && Math.abs(c.getX(i) - blue.r) < 0.01 && Math.abs(c.getZ(i) - blue.b) < 0.01);
    assert.ok(collar.length > 0);
    const front = collar.reduce((m, v) => (v.z > m.z ? v : m));
    const chin = Math.min(...at.filter((v, i) => b.parts[i] === PART.head && Math.abs(v.x) < 0.05 && v.z > front.z - 0.05).map(v => v.y));
    assert.ok(front.y < chin - 0.04, `${over.act}: collar at ${front.y.toFixed(3)}, chin at ${chin.toFixed(3)}`);
  }
});

test('shiba and corgi are told apart by their shape from afar: a curl over the back against long ears on a long, low body', () => {
  const far = (kind: PetKind, parts?: readonly number[]) => {
    const b = petGeometry(kind, 'far');
    const p = b.geometry.getAttribute('position');
    const box = new THREE.Box3();
    for (let i = 0; i < p.count; i++) if (b.parts[i] !== PART.heart && (!parts || parts.includes(b.parts[i]))) box.expandByPoint(new THREE.Vector3().fromBufferAttribute(p, i));
    return box.getSize(new THREE.Vector3());
  };
  assert.ok(far('shiba', [PART.tail]).z > far('corgi', [PART.tail]).z * 1.8, 'tail');
  assert.ok(far('corgi', [PART.earL]).y > far('shiba', [PART.earL]).y * 1.4, 'ears');
  assert.ok(far('corgi', [PART.body]).z > far('shiba', [PART.body]).z * 1.15, 'body');
});
