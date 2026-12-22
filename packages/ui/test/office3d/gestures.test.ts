import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { ACT_ONCE, actPose, scalePose, type Act } from '../../src/office3d/scene/acts.ts';
import {
  BEAT_NOD, GAZE_REACH, GAZE_YAW, GESTURES, GESTURE_SECONDS, GestureQueue, GestureRig, PASS_GAP_MS, PASS_PAIR_GAP_MS, PassingGreetings, QUEUE_MAX, STALE_SECONDS,
  beatNod, emptyPose, followGaze, gazeYaw, gesturePose, headOnly, mirrorPose, onGesture, passing, playGesture, type Cue, type GesturePose,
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
      for (const key of ['headPitch', 'headYaw', 'headRoll', 'torsoPitch', 'crouch', 'lift', 'look', 'turn'] as const) {
        assert.ok(Math.abs(p[key] - q[key]) < 0.12, `${g} ${key} jumps at ${t.toFixed(3)}: ${p[key]} -> ${q[key]}`);
      }
      assert.ok(Math.abs(p.left.w - q.left.w) < 0.12 && Math.abs(p.right.w - q.right.w) < 0.12, `${g} arms at ${t.toFixed(3)}`);
    }
    assert.ok(most > 0.3, `${g} does something`);
  }
});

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
          check(`${clip} ${g}`, GESTURE_SECONDS[g], t => (mirrored ? mirrorPose(gesturePose(g, t, p)) : gesturePose(g, t, p)), headOnly(g) || g === 'wave' ? GAZE_YAW : 0);
        }
      }
      for (const act of ACTS) check(`${clip} ${act}`, 16, t => actPose(act, t, 0.4, p), 0);
    }
  }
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
  assert.equal(q.step(0.1, true, false), null, 'setting off ends it');
  assert.equal(q.busy, false);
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
  const head = new THREE.Object3D();
  const drop = hangSweat(head);
  const other = hangSweat(new THREE.Object3D());
  const mesh = head.children[0] as THREE.Mesh;
  assert.ok((mesh.geometry.index?.count ?? 0) / 3 <= 100, 'a handful of triangles');
  drop.move(null, 2);
  assert.equal(mesh.visible, true);
  assert.equal(mesh.scale.x, STILL_SWEAT.size);
  assert.ok(mesh.position.x > 0);
  drop.move(null, 0.1);
  assert.ok(mesh.position.x > 0, 'not from ear to ear');
  drop.move(null, -2);
  assert.ok(mesh.position.x < 0);
  let freed = 0;
  mesh.geometry.addEventListener('dispose', () => { freed++; });
  drop.remove();
  assert.equal(head.children.length, 0);
  assert.equal(freed, 0, 'somebody else still sweats');
  other.remove();
  assert.equal(freed, 1);
});
