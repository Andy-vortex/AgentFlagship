import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { ACT_ONCE, actPose, scalePose, type Act } from '../../src/office3d/scene/acts.ts';
import {
  BEAT_NOD, GAZE_REACH, GAZE_YAW, GESTURES, GESTURE_SECONDS, LEAVE_SECONDS, GestureQueue, GestureRig, PASS_GAP_MS, PASS_PAIR_GAP_MS, PassingGreetings, QUEUE_MAX, STALE_SECONDS,
  beatNod, emptyPose, followGaze, gazeYaw, gesturePose, mirrorPose, onGesture, passing, playGesture, type Cue, type GesturePose,
} from '../../src/office3d/scene/gestures.ts';
import { STILL_SWEAT, SWEAT_SECONDS, hangSweat, sweatAt } from '../../src/office3d/scene/sweat.ts';

const ACTS: readonly Act[] = ['stretch', 'doze', 'nap', 'sip', 'read', 'play', 'run', 'lift', 'sway', 'water'];

function size(p: GesturePose): number {
  return p.left.w + p.right.w + Math.abs(p.headPitch) + Math.abs(p.headYaw) + Math.abs(p.headRoll) + Math.abs(p.torsoPitch) + Math.abs(p.torsoRoll)
    + Math.abs(p.recline) + p.crouch + Math.abs(p.lift) + p.look + p.turn;
}

async function character(name: string) {
  const buf = readFileSync(new URL(`../../public/models/characters/${name}.glb`, import.meta.url));
  // No image decoder in Node: every texture loads as an empty one.
  const loader = new GLTFLoader().register(() => ({ name: 'no-images', loadTexture: () => Promise.resolve(new THREE.Texture()) }));
  const gltf = await loader.parseAsync(buf.buffer.slice(buf.byteOffset, buf.byteOffset + buf.byteLength), '');
  return { gltf, bone: (n: string) => gltf.scene.getObjectByName(n) ?? null };
}

test('every gesture begins and ends at rest and never jumps in between', () => {
  const p = emptyPose();
  const q = emptyPose();
  for (const g of GESTURES) {
    const end = GESTURE_SECONDS[g];
    assert.equal(size(gesturePose(g, 0, p)), 0, g);
    assert.equal(size(gesturePose(g, end, p)), 0, g);
    assert.equal(size(gesturePose(g, -1, p)), 0, g);
    let most = 0;
    const step = 1 / 120;
    for (let t = 0; t <= end + step; t += step) {
      gesturePose(g, t, p);
      gesturePose(g, t + step, q);
      most = Math.max(most, size(p));
      for (const key of ['headPitch', 'headYaw', 'headRoll', 'torsoPitch', 'crouch', 'lift', 'look', 'turn', 'reach'] as const) {
        assert.ok(Math.abs(p[key] - q[key]) < 0.12, `${g} ${key} jumps at ${t.toFixed(3)}: ${p[key]} -> ${q[key]}`);
      }
      assert.ok(Math.abs(p.left.w - q.left.w) < 0.12 && Math.abs(p.right.w - q.right.w) < 0.12, `${g} arms at ${t.toFixed(3)}`);
    }
    assert.ok(most > 0.3, `${g} does something`);
  }
});

/** Whether the head turns to somebody during `g`, on top of its own pose. */
function emptyPoseLooks(g: (typeof GESTURES)[number]): boolean {
  const p = emptyPose();
  for (let t = 0; t < GESTURE_SECONDS[g]; t += 0.05) if (gesturePose(g, t, p).look > 0.05) return true;
  return false;
}

/** Closest an arm (a line from the shoulder to the hand) comes to the head, as a share of an ellipsoid as big as the head: below 1 is inside. */
function headClearance(bone: (n: string) => THREE.Object3D | null, head: THREE.Box3, inverse: THREE.Matrix4): number {
  const a = new THREE.Vector3();
  const half = head.getSize(new THREE.Vector3()).multiplyScalar(0.5);
  const middle = head.getCenter(new THREE.Vector3());
  const at = bone('head')!;
  at.updateWorldMatrix(true, false);
  const back = at.matrixWorld.clone().invert();
  let least = Infinity;
  for (const side of [1, -1]) {
    const arm = bone(side > 0 ? 'arm-left' : 'arm-right')!;
    arm.updateWorldMatrix(true, false);
    for (let k = 0.5; k <= 1.0001; k += 0.1) {
      a.set(0.285 * k * side, 0, 0).applyMatrix4(arm.matrixWorld).applyMatrix4(back).applyMatrix4(inverse);
      a.sub(middle).divide(half);
      least = Math.min(least, a.length());
    }
  }
  return least;
}

test('no hand goes into the head, in any gesture or act, for every kind of head, and the head never turns too far', async () => {
  for (const name of ['character-male-a', 'character-female-b', 'character-male-d', 'character-female-d']) {
    const { gltf, bone } = await character(name);
    const mesh = gltf.scene.getObjectByName('head-mesh') as THREE.SkinnedMesh;
    mesh.geometry.computeBoundingBox();
    const index = mesh.skeleton.bones.findIndex(b => b.name === 'head');
    const bind = mesh.skeleton.boneInverses[index].clone().invert();
    const mixer = new THREE.AnimationMixer(gltf.scene);
    const rig = new GestureRig(bone, gltf.animations);
    const p = emptyPose();
    const check = (what: string, seconds: number, pose: (t: number) => GesturePose, gaze: number) => {
      for (let t = 0; t <= seconds; t += 0.05) {
        rig.reset();
        mixer.update(0.05);
        rig.add(pose(t));
        rig.look(gaze, 0);
        const clear = headClearance(bone, mesh.geometry.boundingBox!, bind);
        assert.ok(clear >= 1, `${name} ${what} at ${t.toFixed(2)} s: hand inside the head (${clear.toFixed(2)})`);
        const e = new THREE.Euler().setFromQuaternion(bone('head')!.quaternion, 'YXZ');
        assert.ok(Math.abs(e.y) <= GAZE_YAW + 0.3 && Math.abs(e.x) <= 0.75, `${name} ${what} at ${t.toFixed(2)} s: neck ${e.y.toFixed(2)}, ${e.x.toFixed(2)}`);
      }
      rig.reset();
    };
    for (const clip of ['idle', 'sit']) {
      mixer.stopAllAction();
      mixer.clipAction(gltf.animations.find(a => a.name === clip)!).play();
      for (const g of GESTURES) {
        for (const mirrored of [false, true]) {
          check(`${clip} ${g}`, GESTURE_SECONDS[g], t => (mirrored ? mirrorPose(gesturePose(g, t, p)) : gesturePose(g, t, p)), emptyPoseLooks(g) ? GAZE_YAW : 0);
        }
      }
      for (const act of ACTS) check(`${clip} ${act}`, 16, t => actPose(act, t, 0.4, p), 0);
    }
  }
});

/** Highest point of either hand and of the top of the skull above the floor, over a gesture. */
async function reach(g: (typeof GESTURES)[number], what: (hand: number, body: number, p: GesturePose, t: number) => void) {
  const { gltf, bone } = await character('character-male-a');
  const rig = new GestureRig(bone, gltf.animations);
  const p = emptyPose();
  const v = new THREE.Vector3();
  for (let t = 0; t <= GESTURE_SECONDS[g]; t += 0.02) {
    rig.reset();
    rig.add(gesturePose(g, t, p));
    gltf.scene.updateMatrixWorld(true);
    const hand = Math.max(...[1, -1].map(s => v.set(0.285 * s, 0, 0).applyMatrix4(bone(s > 0 ? 'arm-left' : 'arm-right')!.matrixWorld).y));
    what(hand, p.lift, p, t);
  }
}

test('done: turned to the user, a hand high up beside the head and off the floor, seen from across the room', async () => {
  for (const g of ['pump', 'cheer'] as const) {
    let hand = 0;
    let lift = 0;
    let facing = 0;
    await reach(g, (h, l, p) => {
      hand = Math.max(hand, h + l);
      lift = Math.max(lift, l);
      if (h > 0.58 && p.turn > 0.9 && p.look > 0.9) facing += 0.02;
    });
    assert.ok(hand > 0.7, `${g}: the hand gets to ${hand.toFixed(2)}`);
    assert.ok(lift > 0.1, `${g}: ${lift.toFixed(2)} off the floor`);
    assert.ok(facing > 0.5, `${g}: up and turned to the user for ${facing.toFixed(2)} s`);
  }
});

test('sleeves: turned to the user, one hand strokes along the other arm, both arms in turn', () => {
  const p = emptyPose();
  const side = { left: 0, right: 0 };
  for (let t = 0; t < GESTURE_SECONDS.sleeves; t += 0.02) {
    gesturePose('sleeves', t, p);
    if (p.turn < 0.9) continue;
    // The held arm goes out to its own side, the hand on it comes across the chest.
    if (p.left.x > 0.7 && p.right.x > 0.6) side.left += 0.02;
    if (p.right.x < -0.7 && p.left.x < -0.6) side.right += 0.02;
  }
  assert.ok(side.left > 0.4 && side.right > 0.4, `${side.left.toFixed(2)} ${side.right.toFixed(2)}`);
  assert.ok(GESTURE_SECONDS.sleeves <= 2.4, 'not much longer than before (2.1 s)');
});

test('sorry is no wave: the head hangs first, then looks up, one hand stays at the head and hardly moves', () => {
  const p = emptyPose();
  const arm = (g: 'wave' | 'sorry') => {
    let low = Infinity;
    let high = -Infinity;
    let hung = 0;
    let looked = 0;
    for (let t = 0.6; t < 2; t += 0.02) {
      gesturePose(g, t, p);
      low = Math.min(low, Math.atan2(p.right.y, -p.right.x));
      high = Math.max(high, Math.atan2(p.right.y, -p.right.x));
      if (p.headPitch > 0.25 && p.look < 0.1) hung = Math.max(hung, t);
      if (p.look > 0.9 && looked === 0) looked = t;
    }
    return { swing: high - low, hung, looked };
  };
  const sorry = arm('sorry');
  assert.ok(sorry.hung > 0 && sorry.looked > sorry.hung, JSON.stringify(sorry));
  assert.ok(sorry.swing < arm('wave').swing / 2, `${sorry.swing} ${arm('wave').swing}`);
});

test('the rig leaves no trace: after reset every bone is where the clip put it', async () => {
  const { gltf, bone } = await character('character-male-a');
  const mixer = new THREE.AnimationMixer(gltf.scene);
  mixer.clipAction(gltf.animations.find(a => a.name === 'sit')!).play();
  mixer.update(0);
  const names = ['torso', 'head', 'arm-left', 'arm-right', 'leg-left', 'leg-right'];
  const before = names.map(n => bone(n)!.quaternion.toArray());
  const rig = new GestureRig(bone, gltf.animations);
  for (let i = 0; i < 40; i++) {
    rig.reset();
    mixer.update(1 / 60);
    rig.add(gesturePose('hop', 0.1 + i / 60, emptyPose()));
    rig.look(0.4, 0.1);
    rig.hold('left', 0.5);
  }
  assert.notDeepEqual(bone('head')!.quaternion.toArray(), before[1]);
  rig.reset();
  assert.deepEqual(names.map(n => bone(n)!.quaternion.toArray()), before);
  // Longer arms for a moment, and as long as they were again.
  rig.add(gesturePose('cheer', 0.8, emptyPose()));
  assert.ok(bone('arm-left')!.scale.x > 1.4 && bone('arm-right')!.scale.x > 1.4);
  rig.reset();
  for (const n of names) assert.deepEqual(bone(n)!.scale.toArray(), [1, 1, 1], n);
  // The folder arm is the `holding-*` clips' own.
  rig.hold('right', 1);
  const e = new THREE.Euler().setFromQuaternion(bone('arm-right')!.quaternion, 'YXZ');
  assert.ok(Math.abs(e.y - 1.05) < 0.01, `holding-right ${e.y}`);
});

test('looking: at most 35 degrees to either side, not at what is behind, and softly', () => {
  const me = { x: 1, z: 1 };
  assert.ok(Math.abs(GAZE_YAW - (35 * Math.PI) / 180) < 1e-12);
  assert.equal(gazeYaw(me, 0, { x: 1, z: 3 }), 0, 'straight ahead');
  assert.equal(gazeYaw(me, 0, { x: 4, z: 1 }), GAZE_YAW);
  assert.equal(gazeYaw(me, 0, { x: -2, z: 1 }), -GAZE_YAW);
  assert.ok(Math.abs(gazeYaw(me, 0, { x: 1.4, z: 3 })! - Math.atan2(0.4, 2)) < 1e-12);
  assert.equal(gazeYaw(me, 0, { x: 1.1, z: -2 }), null, 'behind');
  assert.ok(GAZE_REACH < Math.PI);
  assert.equal(gazeYaw(me, 0, me), null);
  let yaw = 0;
  let last = 0;
  for (let i = 0; i < 120; i++) {
    yaw = followGaze(yaw, GAZE_YAW, 1 / 60);
    assert.ok(yaw >= last && yaw <= GAZE_YAW && yaw - last < 0.1);
    last = yaw;
  }
  assert.equal(yaw, GAZE_YAW, 'arrives, so the frames may stop');
});

test('headphones: the head goes with the beat, only down and a little, with bars of rest, not everybody in step', () => {
  let rest = 0;
  let nod = 0;
  let apart = 0;
  for (let t = 0; t < 44; t += 0.02) {
    const v = beatNod(t, 0.2);
    assert.ok(v >= 0 && v <= BEAT_NOD + 1e-12);
    if (v === 0) rest++;
    if (v > BEAT_NOD * 0.8) nod++;
    if (Math.abs(v - beatNod(t, 0.7)) > BEAT_NOD / 2) apart++;
  }
  assert.ok(rest > 200 && nod > 100 && apart > 100, `${rest} ${nod} ${apart}`);
  // The top of the head is about 0.33 above the neck: it has to move far enough to be seen from the usual view.
  assert.ok(0.33 * Math.sin(BEAT_NOD) > 0.07 && BEAT_NOD < 0.35, String(BEAT_NOD));
});

test('passing: only somebody near and not behind; nobody greets twice in a row', () => {
  assert.equal(passing({ x: 0, z: 0 }, 0, { x: 0.5, z: 0.6 }), true);
  assert.equal(passing({ x: 0, z: 0 }, 0, { x: 0.2, z: -0.8 }), false, 'behind');
  assert.equal(passing({ x: 0, z: 0 }, 0, { x: 0, z: 1.5 }), false, 'far');
  const g = new PassingGreetings();
  assert.equal(g.take('a', 'b', 0), true);
  assert.equal(g.take('b', 'a', 100), false);
  assert.equal(g.take('a', 'c', 100), false, 'a has just nodded');
  assert.equal(g.take('a', 'c', PASS_GAP_MS), true);
  assert.equal(g.take('b', 'a', 2 * PASS_GAP_MS), false, 'the same two');
  assert.equal(g.take('b', 'a', PASS_PAIR_GAP_MS), true);
});

test('queue: one after the other, arms only when standing still, delays kept, old news dropped', () => {
  const q = new GestureQueue();
  assert.equal(q.add({ gesture: 'pump', delay: 0.5 }), true);
  assert.equal(q.add({ gesture: 'pump' }), false, 'twice is once');
  q.add({ gesture: 'nod' });
  assert.equal(q.step(0.1, true, false)?.cue.gesture, 'nod', 'a nod is fine while walking');
  let t = 0.1;
  while (q.step(0.1, true, false)) t += 0.1;
  assert.ok(Math.abs(t - GESTURE_SECONDS.nod) < 0.11, String(t));
  assert.equal(q.current, null, 'the fist waits for the end of the walk');
  assert.equal(q.step(0.1, false, true), null, 'and for the head shake');
  assert.equal(q.step(0.1, false, false)?.cue.gesture, 'pump');
  // Setting off breaks it off: the arms sink, a little less of it each time, and are not down from one picture to the next.
  const weights: number[] = [];
  while (q.step(0.05, true, false)) weights.push(q.current!.weight);
  assert.ok(weights.length >= 3 && weights.every((w, i) => w > 0 && w < (weights[i - 1] ?? 1)), weights.join());
  assert.ok(Math.abs((weights.length + 1) * 0.05 - LEAVE_SECONDS) <= 0.051, 'and it is over soon');
  assert.equal(q.busy, false);
  q.add({ gesture: 'nod' });
  assert.equal(q.step(0.1, true, false)?.weight, 1, 'the next one is all there');
  q.drop('nod');
  while (q.step(0.05, false, false)) assert.ok(q.current!.weight < 1);
  assert.equal(q.busy, false, 'broken off by hand');
  q.add({ gesture: 'sleeves', delay: 3 });
  q.drop('sleeves');
  assert.equal(q.busy, false, 'what waits is forgotten');
  q.add({ gesture: 'sleeves', delay: 1 });
  q.step(0.5, false, false);
  assert.equal(q.current, null, 'not before its delay');
  for (let i = 0; i <= STALE_SECONDS + 1; i++) q.step(1, true, false);
  assert.equal(q.busy, false, 'old news');
  for (const gesture of ['pump', 'wave', 'hop', 'stretch'] as const) q.add({ gesture });
  let n = 0;
  while (q.busy && n < 1000) { q.step(0.1, false, false); n++; }
  assert.ok(n * 0.1 < GESTURE_SECONDS.pump + GESTURE_SECONDS.wave + GESTURE_SECONDS.hop + 1, `only ${QUEUE_MAX} wait`);
});

test('arms get longer by half at the very most, in every gesture', () => {
  const p = emptyPose();
  let most = 0;
  for (const g of GESTURES) for (let t = 0; t <= GESTURE_SECONDS[g]; t += 0.01) most = Math.max(most, gesturePose(g, t, p).reach);
  assert.ok(most > 0.4 && most <= 0.5, String(most));
});

test('playGesture reaches the listeners of that member and says whether anyone took it', () => {
  const got: Cue[] = [];
  assert.equal(playGesture('nobody', { gesture: 'nod' }), false);
  const off = onGesture('codex', cue => { got.push(cue); return true; });
  const offRefused = onGesture('claude', () => false);
  assert.equal(playGesture('codex', { gesture: 'wave', at: 'user' }), true);
  assert.equal(playGesture('claude', { gesture: 'wave' }), false, 'reduced motion');
  off();
  offRefused();
  assert.equal(playGesture('codex', { gesture: 'nod' }), false);
  assert.deepEqual(got, [{ gesture: 'wave', at: 'user' }]);
});

test('acts: once means once, the others go on, and one that comes or goes is only partly there', () => {
  const p = emptyPose();
  for (const act of ACTS) {
    const once = ACT_ONCE[act];
    if (once !== undefined) {
      assert.equal(size(actPose(act, once, 0.3, p)), 0, act);
      assert.ok(size(actPose(act, once / 2, 0.3, p)) > 0.1, act);
      assert.ok(size(actPose(act, 0, 0.3, p)) < 0.01, act);
    } else assert.ok(size(actPose(act, 1000.3, 0.3, p)) > 0.01, act);
  }
  const half = scalePose(actPose('nap', 1, 0.3, p), 0.5);
  assert.ok(Math.abs(half.recline - (25 * Math.PI) / 180) < 1e-9);
  assert.equal(half.left.w, 0.5);
});

test('sweat: runs down and starts again, stays put when still, on the side of the camera, and leaves nothing behind', () => {
  assert.equal(sweatAt(0).size, 0);
  assert.ok(sweatAt(0.8).size === 1 && sweatAt(0.8).fall > sweatAt(0.4).fall);
  assert.equal(sweatAt(SWEAT_SECONDS - 0.1).size, 0, 'a pause');
  assert.deepEqual(sweatAt(0.7 + SWEAT_SECONDS * 3).fall.toFixed(6), sweatAt(0.7).fall.toFixed(6));
  const scene = new THREE.Scene();
  const head = new THREE.Object3D();
  scene.add(head);
  const drop = hangSweat(scene, head);
  const other = hangSweat(scene, new THREE.Object3D());
  const mesh = scene.getObjectByName('ao-sweat') as THREE.InstancedMesh;
  assert.ok(mesh.geometry.getAttribute('position').count / 3 <= 84, 'a handful of triangles');
  const at = mesh.geometry.getAttribute('position');
  const corner = (i: number) => new THREE.Vector3().fromBufferAttribute(at, i);
  const areas = Array.from({ length: at.count / 3 }, (_, t) => corner(t * 3 + 1).sub(corner(t * 3)).cross(corner(t * 3 + 2).sub(corner(t * 3))).length() / 2);
  assert.ok(Math.min(...areas) > 1e-7, `none of them without area: ${Math.min(...areas)}`);
  assert.equal(areas.length, 48);
  const first = () => {
    scene.updateMatrixWorld();
    const m = new THREE.Matrix4();
    mesh.getMatrixAt(0, m);
    return m;
  };
  drop.move(null, 2);
  assert.equal(first().getMaxScaleOnAxis(), STILL_SWEAT.size);
  assert.deepEqual([mesh.visible, mesh.count], [true, 2]);
  assert.ok(first().elements[12] > 0);
  drop.move(null, 0.1);
  assert.ok(first().elements[12] > 0, 'not from ear to ear');
  drop.move(null, -2);
  assert.ok(first().elements[12] < 0);
  drop.move(SWEAT_SECONDS - 0.1, -2);
  first();
  assert.equal(mesh.count, 1, 'nothing drawn in the pause');
  let freed = 0;
  mesh.geometry.addEventListener('dispose', () => { freed++; });
  drop.remove();
  assert.equal(freed, 0, 'somebody else still sweats');
  other.remove();
  assert.equal(freed, 1);
  assert.equal(scene.getObjectByName('ao-sweat'), undefined);
});
