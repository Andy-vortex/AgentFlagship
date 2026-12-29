import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { clone as cloneSkinned } from 'three/examples/jsm/utils/SkeletonUtils.js';
import { SEAT_Y, walkPath, type Spot } from '../../src/office3d/logic/layout.ts';
import { walkDuration } from '../../src/office3d/logic/motion.ts';
import { CHARACTER_MODELS, statureOf } from '../../src/office3d/logic/profile.ts';
import { CHAIR_BACK, chairParts } from '../../src/office3d/scene/instancing.ts';
import {
  CLIPS, EMOTES, MAX_STEP_SECONDS, TypingArms, TYPING_AMPLITUDE, WORK_LEAN, baseClip, emoteForPhaseChange, onEmote, personSeed,
  advanceMotion, playEmote, restingAt, shareSkeletons, startWalk, stepMotion, typingSwing, workLean,
  type Emote, type MotionState,
} from '../../src/office3d/scene/personMotion.ts';

const sofa: Spot = { x: -2.9, z: 0.5, kind: 'lounge', rotationY: 0, pose: 'sit', way: [{ x: -2.9, z: 0.8 }, { x: -1.2, z: 0.8 }] };
const coffee: Spot = { x: -2.96, z: -1.49, kind: 'coffee', rotationY: 0.95, pose: 'stand', way: [{ x: -1.2, z: -1.49 }] };

function run(state: MotionState, target: Spot, seconds: number, dt = 1 / 60): { state: MotionState; arrivedAt: number | null; settledAt: number | null } {
  let s = state;
  let arrivedAt: number | null = null;
  let settledAt: number | null = null;
  for (let t = 0; t < seconds; t += dt) {
    const step = stepMotion(s, target, dt);
    s = step.state;
    if (step.arrived && arrivedAt === null) arrivedAt = t + dt;
    if (step.settled && settledAt === null) settledAt = t + dt;
  }
  return { state: s, arrivedAt, settledAt };
}

test('a walk follows walkPath and arrives after walkDuration, then turns to the place and settles', () => {
  const start = restingAt(sofa);
  assert.equal(start.y, SEAT_Y);
  const walk = startWalk(start, sofa, coffee);
  assert.deepEqual(walk.path, walkPath({ x: sofa.x, z: sofa.z, way: sofa.way }, coffee));
  assert.equal(walk.duration, walkDuration(walk.length));
  const r = run({ ...start, walk }, coffee, walk.duration + 3);
  assert.ok(r.arrivedAt !== null && Math.abs(r.arrivedAt - walk.duration) < 0.05, String(r.arrivedAt));
  assert.deepEqual(r.state.pos, { x: coffee.x, z: coffee.z });
  assert.equal(r.state.walk, null);
  assert.ok(r.settledAt !== null && r.settledAt > r.arrivedAt!);
  assert.equal(r.state.heading, coffee.rotationY, 'faces the place once settled');
  assert.equal(r.state.y, 0, 'standing');
});

test('every point of a walk is on its route, and the walker faces where they go', () => {
  const start = restingAt(sofa);
  const walk = startWalk(start, sofa, coffee);
  let s: MotionState = { ...start, walk };
  const onRoute = (x: number, z: number) => walk.path.some((a, i) => {
    const b = walk.path[i + 1];
    if (!b) return false;
    const cross = (b.x - a.x) * (z - a.z) - (b.z - a.z) * (x - a.x);
    const within = x >= Math.min(a.x, b.x) - 1e-6 && x <= Math.max(a.x, b.x) + 1e-6 && z >= Math.min(a.z, b.z) - 1e-6 && z <= Math.max(a.z, b.z) + 1e-6;
    return Math.abs(cross) < 1e-6 && within;
  });
  while (s.walk) {
    const step = stepMotion(s, coffee, 1 / 30);
    s = step.state;
    assert.ok(onRoute(s.pos.x, s.pos.z), `${s.pos.x},${s.pos.z}`);
  }
});

test('a new target mid-walk heads for the corridor first; a slow frame never jumps more than one step', () => {
  const start = restingAt(sofa);
  let s: MotionState = { ...start, walk: startWalk(start, sofa, coffee) };
  s = run(s, coffee, 1).state;
  const back = startWalk(s, coffee, sofa);
  assert.deepEqual(back.path[0], { x: Math.round(s.pos.x * 1000) / 1000, z: Math.round(s.pos.z * 1000) / 1000 });
  const before = { ...s, walk: back };
  const slow = stepMotion(before, sofa, 5).state;
  assert.ok(Math.abs(slow.walk!.elapsed - MAX_STEP_SECONDS) < 1e-9);
  assert.ok(stepMotion(before, sofa, -1).state.walk!.elapsed === 0, 'no negative time');
});

test('sitting down: the feet go to seat height, and a settled person reports settled', () => {
  const standing: MotionState = { pos: { x: sofa.x, z: sofa.z }, heading: 1, y: 0, walk: null };
  const r = run(standing, sofa, 5);
  assert.equal(r.state.y, SEAT_Y);
  assert.equal(r.state.heading, sofa.rotationY);
  assert.equal(stepMotion(r.state, sofa, 1 / 60).settled, true);
  assert.equal(baseClip(false, 'sit'), CLIPS.sit);
  assert.equal(baseClip(false, 'stand'), CLIPS.idle);
  assert.equal(baseClip(true, 'sit'), CLIPS.walk);
});

test('typing arms: small dips only, arms out of step, a pause now and then, different per person', () => {
  const seed = personSeed('codex');
  assert.ok(seed >= 0 && seed < 1);
  assert.notEqual(personSeed('codex'), personSeed('claude'));
  let paused = 0;
  let apart = 0;
  for (let t = 0; t < 20; t += 0.01) {
    const { left, right } = typingSwing(t, seed);
    assert.ok(left <= 0 && left >= -TYPING_AMPLITUDE - 1e-12 && right <= 0 && right >= -TYPING_AMPLITUDE - 1e-12);
    if (left === 0 && right === 0) paused++;
    if (Math.abs(left - right) > TYPING_AMPLITUDE / 2) apart++;
  }
  assert.ok(paused > 0, 'pauses');
  assert.ok(apart > 100, 'arms out of step');
  assert.deepEqual(typingSwing(3.3, seed), typingSwing(3.3, seed), 'pure');
  for (let t = 0; t < 10; t += 0.05) assert.ok(workLean(t) >= 0 && workLean(t) <= WORK_LEAN + 1e-12);
});

test('emotes: playEmote reaches the listeners of that member only and says whether anyone took it', () => {
  const got: string[] = [];
  assert.equal(playEmote('nobody', CLIPS.yes), false, 'nobody drawn');
  const off = onEmote('codex', e => { got.push('codex:' + e); return true; });
  const offRefused = onEmote('claude', () => false);
  assert.equal(playEmote('codex', CLIPS.yes), true);
  assert.equal(playEmote('claude', CLIPS.no), false, 'refused (reduced motion)');
  assert.equal(playEmote('codex', 'wave' as Emote), false, 'only the four emotes');
  off();
  offRefused();
  assert.equal(playEmote('codex', CLIPS.no), false, 'unsubscribed');
  assert.deepEqual(got, ['codex:emote-yes']);
  assert.deepEqual([...EMOTES], ['emote-yes', 'emote-no', 'interact-right', 'pick-up', 'jump']);
});

test('a head shake when a member enters rework or fails, nothing otherwise', () => {
  assert.equal(emoteForPhaseChange(undefined, 'reworking'), CLIPS.no);
  assert.equal(emoteForPhaseChange('reviewing', 'failed'), CLIPS.no);
  assert.equal(emoteForPhaseChange('reworking', 'reworking'), null);
  assert.equal(emoteForPhaseChange(undefined, 'reviewing'), null);
  assert.equal(emoteForPhaseChange('failed', undefined), null);
});

async function loadClips(name: string): Promise<THREE.AnimationClip[]> {
  return (await loadGltf(name)).animations;
}

async function loadCharacter(name: string): Promise<THREE.Object3D> {
  return (await loadGltf(name)).scene;
}

async function loadGltf(name: string) {
  const buf = readFileSync(new URL(`../../public/models/characters/${name}.glb`, import.meta.url));
  const array = buf.buffer.slice(buf.byteOffset, buf.byteOffset + buf.byteLength);
  // The colour texture is not needed here (and Node has no image decoder): every texture loads as an empty one.
  const loader = new GLTFLoader().register(() => ({ name: 'no-images', loadTexture: () => Promise.resolve(new THREE.Texture()) }));
  return loader.parseAsync(array, '');
}

test('one skeleton per person: body and head of every character share it after cloning', async () => {
  for (const name of ['character-male-a', 'character-female-a', 'character-male-d', 'character-female-d']) {
    const scene = await loadCharacter(name);
    const root = cloneSkinned(scene);
    const meshes: THREE.SkinnedMesh[] = [];
    root.traverse(o => { if ((o as THREE.SkinnedMesh).isSkinnedMesh) meshes.push(o as THREE.SkinnedMesh); });
    assert.equal(meshes.length, 2, name);
    assert.notEqual(meshes[0].skeleton, meshes[1].skeleton, 'the clone starts with two');
    const kept = shareSkeletons(root);
    assert.equal(kept.length, 1, name);
    assert.equal(meshes[0].skeleton, meshes[1].skeleton);
    assert.ok(kept[0].bones.every(b => root.getObjectByName(b.name) === b), 'the clone’s own bones');
    assert.ok(['arm-left', 'arm-right', 'head'].every(n => kept[0].bones.some(b => b.name === n)));
    // The original keeps its own skeletons.
    const originals = new Set<THREE.Skeleton>();
    scene.traverse(o => { if ((o as THREE.SkinnedMesh).isSkinnedMesh) originals.add((o as THREE.SkinnedMesh).skeleton); });
    assert.ok(![...originals].includes(kept[0]));
  }
});

/** World position of the vertex of `bone` farthest from its pivot (the hand), after skinning. */
function handOf(root: THREE.Object3D, bone: THREE.Bone): THREE.Vector3 {
  root.updateMatrixWorld(true);
  const pivot = new THREE.Vector3().setFromMatrixPosition(bone.matrixWorld);
  let best = -1;
  let far = new THREE.Vector3();
  root.traverse(o => {
    const mesh = o as THREE.SkinnedMesh;
    if (!mesh.isSkinnedMesh) return;
    const index = mesh.skeleton.bones.indexOf(bone);
    const { position, skinIndex, skinWeight } = mesh.geometry.attributes;
    for (let i = 0; i < position.count; i++) {
      if (skinIndex.getX(i) !== index || skinWeight.getX(i) < 0.9) continue;
      const v = mesh.applyBoneTransform(i, new THREE.Vector3().fromBufferAttribute(position, i));
      const d = v.distanceTo(pivot);
      if (d > best) { best = d; far = v; }
    }
  });
  return far;
}

test('typing lowers both hands of a seated character a little, without building up over frames', async () => {
  for (const name of ['character-male-a', 'character-female-b']) {
    const scene = await loadCharacter(name);
    const root = cloneSkinned(scene);
    shareSkeletons(root);
    const mixer = new THREE.AnimationMixer(root);
    const clips = (await loadClips(name));
    mixer.clipAction(clips.find(c => c.name === CLIPS.sit)!).play();
    mixer.update(0.3);
    const left = root.getObjectByName('arm-left') as THREE.Bone;
    const right = root.getObjectByName('arm-right') as THREE.Bone;
    const before = { left: handOf(root, left), right: handOf(root, right) };
    const arms = new TypingArms(left, right);
    const dip = { left: -TYPING_AMPLITUDE, right: -TYPING_AMPLITUDE };
    arms.apply(dip);
    const after = { left: handOf(root, left), right: handOf(root, right) };
    // Frame after frame the same swing gives the same pose (the still sitting clip does not rewrite the arms).
    for (let i = 0; i < 5; i++) {
      arms.reset();
      mixer.update(1 / 60);
      arms.apply(dip);
    }
    assert.ok(handOf(root, left).distanceTo(after.left) < 1e-6 && handOf(root, right).distanceTo(after.right) < 1e-6, 'no build-up over frames');
    for (const side of ['left', 'right'] as const) {
      const drop = before[side].y - after[side].y;
      assert.ok(drop > 0.01 && drop < 0.06, `${name} ${side} hand drops ${drop}`);
    }
    arms.reset();
    mixer.update(0);
    assert.ok(handOf(root, left).distanceTo(before.left) < 1e-6 && handOf(root, right).distanceTo(before.right) < 1e-6, 'reset puts the clip pose back');
  }
});

test('skeletons over different bones are not merged', () => {
  const bonesA = [new THREE.Bone(), new THREE.Bone()];
  const bonesB = [new THREE.Bone(), new THREE.Bone()];
  const root = new THREE.Group();
  const geometry = new THREE.BufferGeometry();
  const material = new THREE.MeshBasicMaterial();
  const a = new THREE.SkinnedMesh(geometry, material);
  const b = new THREE.SkinnedMesh(geometry, material);
  const c = new THREE.SkinnedMesh(geometry, material);
  a.bind(new THREE.Skeleton(bonesA));
  b.bind(new THREE.Skeleton(bonesB));
  const shifted = new THREE.Skeleton(bonesA, [new THREE.Matrix4().makeTranslation(1, 0, 0), new THREE.Matrix4()]);
  c.bind(shifted, new THREE.Matrix4());
  root.add(a, b, c);
  assert.equal(shareSkeletons(root).length, 3);
});

test('the frame loop step (advanceMotion) moves exactly like stepMotion, in place, with one shared result', () => {
  const start = restingAt(coffee);
  const pure = { ...start, pos: { ...start.pos } } as MotionState;
  const live = { ...start, pos: { ...start.pos } } as MotionState;
  pure.walk = startWalk(pure, coffee, sofa);
  live.walk = startWalk(live, coffee, sofa);
  const pos = live.pos;
  let s: MotionState = pure;
  let first: object | null = null;
  for (let i = 0; i < 400; i++) {
    const dt = i % 7 === 0 ? 0.2 : 1 / 60;
    const a = stepMotion(s, sofa, dt);
    const b = advanceMotion(live, sofa, dt);
    first ??= b;
    assert.equal(b, first, 'the same result object every frame');
    s = a.state;
    assert.deepEqual([b.arrived, b.settled], [a.arrived, a.settled], 'frame ' + i);
    assert.deepEqual([live.pos.x, live.pos.z, live.heading, live.y, live.walk === null], [s.pos.x, s.pos.z, s.heading, s.y, s.walk === null], 'frame ' + i);
  }
  assert.equal(live.pos, pos, 'pos changed in place');
  assert.equal(live.walk, null, 'arrived');
});

test('typing arms reuse their saved rotations: no new quaternion per frame', () => {
  const left = new THREE.Object3D();
  const right = new THREE.Object3D();
  const arms = new TypingArms(left, right);
  arms.apply({ left: -0.1, right: -0.1 });
  const saved = (arms as unknown as { saved: Map<THREE.Object3D, THREE.Quaternion> }).saved;
  const kept = [saved.get(left), saved.get(right)];
  for (let i = 0; i < 10; i++) arms.apply({ left: -0.05 * i, right: -0.02 * i });
  assert.deepEqual([saved.get(left), saved.get(right)], kept, 'the same objects');
  arms.reset();
  assert.ok(left.quaternion.equals(new THREE.Quaternion()) && right.quaternion.equals(new THREE.Quaternion()), 'reset restores the rest pose');
});

test('nobody comes out through the back of the chair, sitting still or leaning towards the screen', async () => {
  const back = chairParts()[1].geometry;
  back.computeBoundingBox();
  const { min, max } = back.boundingBox!;
  assert.ok(Math.abs(min.z + CHAIR_BACK.at + CHAIR_BACK.thick / 2) < 1e-6);
  let deepest = 0;
  for (const model of CHARACTER_MODELS) {
    const { scene, animations } = await loadGltf(model.split('/').pop()!.replace('.glb', ''));
    const box = new THREE.Box3().setFromObject(scene);
    const middle = box.getCenter(new THREE.Vector3());
    const holder = new THREE.Group().add(scene);
    scene.position.set(-middle.x, -box.min.y, -middle.z);
    scene.scale.set(...statureOf(model));
    const mixer = new THREE.AnimationMixer(scene);
    mixer.clipAction(animations.find(a => a.name === 'sit')!).play();
    for (const lean of [0, WORK_LEAN / 2, WORK_LEAN]) {
      mixer.setTime(0);
      holder.rotation.x = lean;
      holder.updateMatrixWorld(true);
      const v = new THREE.Vector3();
      scene.traverse(o => {
        const mesh = o as THREE.SkinnedMesh;
        if (!mesh.isSkinnedMesh) return;
        mesh.skeleton.update();
        for (let i = 0; i < mesh.geometry.getAttribute('position').count; i++) {
          mesh.getVertexPosition(i, v).applyMatrix4(mesh.matrixWorld);
          v.y += SEAT_Y;
          if (v.y < min.y || v.y > max.y || Math.abs(v.x) > max.x) continue;
          deepest = Math.min(deepest, v.z);
          assert.ok(v.z > min.z + 0.01, `${model} leaning ${lean}: ${v.toArray()}`);
        }
      });
    }
  }
  assert.ok(deepest < -0.2, 'the widest hair does reach back this far: ' + deepest);
});
