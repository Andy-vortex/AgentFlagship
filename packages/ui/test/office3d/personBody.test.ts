import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import * as THREE from 'three';
import type { Spot } from '../../src/office3d/logic/layout.ts';
import { ACT_FADE, asleepInPicture, type Act } from '../../src/office3d/scene/acts.ts';
import { GAZE_YAW, GESTURE_SECONDS, GestureRig, onGesture, type Cue } from '../../src/office3d/scene/gestures.ts';
import { PersonBody, type BodyFrame } from '../../src/office3d/scene/personBody.ts';
import { restingAt, startWalk, type MotionState } from '../../src/office3d/scene/personMotion.ts';
import type { ModelCache } from '../../src/office3d/scene/modelCache.ts';
import type { SweatDrop } from '../../src/office3d/scene/sweat.ts';
import { SceneRuntime } from '../../src/office3d/scene/sceneContext.ts';

const desk: Spot = { x: 1, z: 1, kind: 'desk', rotationY: 0, pose: 'sit', way: [{ x: 1, z: 1.4 }, { x: -1, z: 1.4 }] };
const board: Spot = { x: 0, z: 0, kind: 'waiting', rotationY: 0, pose: 'stand', way: [] };

function stage(id: string, spot: Spot, reducedMotion = false) {
  const runtime = new SceneRuntime({} as ModelCache, reducedMotion);
  const bones = new Map(['torso', 'head', 'arm-left', 'arm-right', 'leg-left', 'leg-right'].map(n => [n, new THREE.Bone()]));
  const rig = { gestures: new GestureRig(n => bones.get(n) ?? null, []), holder: new THREE.Group() };
  const group = new THREE.Group();
  const camera = new THREE.PerspectiveCamera();
  camera.position.set(5, 5, 0);
  const body = new PersonBody(id, runtime);
  const state: MotionState = restingAt(spot);
  const frame = (dt: number, f: Partial<BodyFrame> = {}) => {
    group.position.set(state.pos.x, state.y, state.pos.z);
    group.rotation.y = state.heading;
    rig.holder.rotation.set(0, 0, 0);
    rig.gestures.reset();
    return body.frame(rig, group, camera, state, spot, { dt, seconds: 0, typing: false, emoting: false, handFull: false, ...f });
  };
  const pitch = () => new THREE.Euler().setFromQuaternion(bones.get('head')!.quaternion, 'YXZ').x;
  const yaw = () => new THREE.Euler().setFromQuaternion(bones.get('head')!.quaternion, 'YXZ').y;
  const torso = () => new THREE.Euler().setFromQuaternion(bones.get('torso')!.quaternion, 'YXZ').x;
  const arm = () => bones.get('arm-left')!.scale.x;
  return { runtime, body, rig, group, state, frame, yaw, pitch, torso, arm };
}

test('a wave: somebody standing turns round to the camera and back, and then the frames may stop', () => {
  const s = stage('gemini', board);
  assert.equal(s.body.take({ gesture: 'wave', at: 'user' }), true);
  assert.equal(s.runtime.busy, true);
  let turned = 0;
  let arms = 0;
  for (let t = 0; t < GESTURE_SECONDS.wave + 1; t += 1 / 60) {
    if (s.frame(1 / 60)) arms++;
    turned = Math.max(turned, s.group.rotation.y);
  }
  assert.ok(Math.abs(turned - Math.PI / 2) < 0.02, `faces the camera: ${turned}`);
  assert.ok(arms > 100);
  assert.equal(s.group.rotation.y, 0);
  assert.equal(s.yaw(), 0);
  assert.equal(s.runtime.busy, false, 'nothing left to draw');
});

test('somebody seated keeps their seat and turns only the head, no further than 35 degrees', () => {
  const s = stage('gemini', desk);
  s.body.take({ gesture: 'glance', at: { x: 9, z: 1 } });
  s.body.take({ gesture: 'wave', at: 'user' });
  let most = 0;
  for (let t = 0; t < 7; t += 1 / 60) {
    s.frame(1 / 60);
    assert.equal(s.group.rotation.y, 0);
    most = Math.max(most, s.yaw());
  }
  assert.ok(most > GAZE_YAW * 0.9 && most <= GAZE_YAW + 1e-6, String(most));
  assert.equal(s.runtime.busy, false);
});

test('reduced motion: no gesture is taken, one under way ends at once, a lasting gaze is a still turn of the head', () => {
  const s = stage('gemini', desk, true);
  assert.equal(s.body.take({ gesture: 'pump' }), false);
  const t = stage('gemini', desk);
  t.body.take({ gesture: 'pump' });
  t.frame(0.4);
  t.runtime.setReducedMotion(true);
  assert.equal(t.frame(0.1), false);
  assert.equal(t.runtime.busy, false);
  assert.equal(t.group.position.y, t.state.y);
  s.body.want({ carrying: false, headphones: false, gaze: { x: 9, z: 1 } }, false);
  s.frame(1 / 60);
  assert.ok(Math.abs(s.yaw() - GAZE_YAW) < 1e-6);
  assert.equal(s.runtime.busy, false);
});

test('headphones: the head nods only while typing', () => {
  const s = stage('gemini', desk);
  const most = () => {
    let most = 0;
    for (let t = 0; t < 12; t += 0.05) {
      s.frame(0.05, { typing: true, seconds: t });
      most = Math.max(most, Math.abs(s.pitch()));
    }
    return most;
  };
  assert.equal(most(), 0);
  s.body.want({ carrying: false, headphones: true }, false);
  assert.ok(most() > 0.2);
  // The shoulders go along, a little.
  s.frame(0.05, { typing: true, seconds: 0.35 });
  let lean = 0;
  for (let t = 0; t < 12; t += 0.05) {
    s.frame(0.05, { typing: true, seconds: t });
    lean = Math.max(lean, s.torso());
  }
  assert.ok(lean > 0.05 && lean < 0.15, String(lean));
  s.frame(0.05, { typing: false, seconds: 3 });
  assert.equal(Math.abs(s.pitch()), 0);
});

test('reduced motion: somebody seated who is at something sits still', () => {
  for (const act of ['read', 'play', 'doze', 'nap', 'stretch'] as const) {
    const s = stage('gemini', desk, true);
    s.body.want({ carrying: false, headphones: true, act }, false);
    for (let t = 0; t < 3; t += 0.1) {
      assert.equal(s.frame(0.1, { seconds: t }), false, act);
      assert.equal(Math.abs(s.torso()), 0, act);
      assert.equal(Math.abs(s.pitch()), 0, act);
      assert.equal(Math.abs(s.rig.holder.rotation.x), 0, act);
    }
    assert.equal(s.runtime.busy, false, act);
  }
});

test('arms get longer for a raised hand, but not with a cup in it', () => {
  for (const handFull of [false, true]) {
    const s = stage('gemini', board);
    s.body.take({ gesture: 'cheer', at: 'user' });
    let longest = 1;
    for (let i = 0; i < 40; i++) {
      s.frame(0.05, { handFull });
      longest = Math.max(longest, s.arm());
    }
    assert.ok(handFull ? longest === 1 : longest > 1.4, `${handFull} ${longest}`);
    assert.equal(s.arm(), 1, 'and as before');
  }
});

test('what comes again and again is drawn gently, a jump or a walk at the full rate', () => {
  const s = stage('gemini', board);
  const during = (cue: Cue) => {
    s.body.take(cue);
    s.frame(0.3);
    const gentle = s.runtime.gentle;
    for (let i = 0; i < 80; i++) s.frame(0.05);
    assert.equal(s.runtime.busy, false);
    assert.equal(s.runtime.gentle, false, 'nothing moves');
    return gentle;
  };
  assert.equal(during({ gesture: 'wave', at: 'user' }), true);
  assert.equal(during({ gesture: 'sorry', at: 'user' }), true);
  assert.equal(during({ gesture: 'glance', at: { x: 3, z: 3 } }), true);
  assert.equal(during({ gesture: 'cheer', at: 'user' }), false);
  s.body.take({ gesture: 'wave', at: 'user' });
  s.frame(0.3);
  s.runtime.setMoving('walk:codex', true);
  assert.equal(s.runtime.gentle, false, 'somebody walks at the same time');
});

test('gesture log: what somebody really begins to do, once; nothing without the test switch', () => {
  const g = globalThis as { __AO_OFFICE3D_GESTURE_LOG__?: unknown };
  const s = stage('gemini', board);
  s.body.take({ gesture: 'pump', at: 'user' });
  s.frame(0.1);
  assert.equal(g.__AO_OFFICE3D_GESTURE_LOG__, undefined);
  g.__AO_OFFICE3D_GESTURE_LOG__ = [];
  try {
    for (let i = 0; i < 30; i++) s.frame(0.1);
    s.body.take({ gesture: 'sleeves', at: 'user', delay: 0.5 });
    s.frame(0.1);
    assert.deepEqual(g.__AO_OFFICE3D_GESTURE_LOG__, [], 'still waits');
    for (let i = 0; i < 10; i++) s.frame(0.1);
    s.body.sweats({ move: () => {} } as unknown as SweatDrop);
    assert.deepEqual(g.__AO_OFFICE3D_GESTURE_LOG__, [{ id: 'gemini', what: 'sleeves' }, { id: 'gemini', what: 'sweat' }]);
  } finally {
    delete g.__AO_OFFICE3D_GESTURE_LOG__;
  }
});

test('acts: come and go softly, one after the other, lying down tips the body, walking ends them', () => {
  const s = stage('gemini', desk);
  const want = (act?: Act) => s.body.want({ carrying: false, headphones: false, act }, false);
  want('nap');
  s.frame(ACT_FADE / 3);
  const first = -s.rig.holder.rotation.x;
  for (let i = 0; i < 30; i++) s.frame(1 / 60);
  assert.ok(first > 0 && first < 0.4 && -s.rig.holder.rotation.x > 0.8, `${first} ${s.rig.holder.rotation.x}`);
  assert.equal(s.runtime.busy, false, 'somebody asleep needs no full frame rate');
  want('read');
  s.frame(ACT_FADE / 2);
  assert.ok(-s.rig.holder.rotation.x > 0.1, 'gets up first');
  for (let i = 0; i < 40; i++) s.frame(1 / 60);
  assert.equal(s.rig.holder.rotation.x, 0);
  assert.equal(s.frame(1 / 60), true, 'the hands hold the book');
  want('run');
  for (let i = 0; i < 40; i++) s.frame(1 / 60);
  assert.equal(s.body.running, true);
  s.runtime.setAnimate(false);
  assert.equal(s.body.running, false, 'the treadmill stops when the animations rest');
  want();
  for (let i = 0; i < 40; i++) s.frame(1 / 60);
  assert.equal(s.runtime.busy, false);
});

test('passing: somebody walking by nods once, and the colleague nods back a moment later', () => {
  const s = stage('walker-1', board);
  const other = new THREE.Group();
  other.position.set(0.3, 0, 0.7);
  s.runtime.people.set('host-1', { group: other, anchorHeight: () => 1 });
  const got: Array<[string, Cue]> = [];
  const offs = ['walker-1', 'host-1'].map(id => onGesture(id, cue => { got.push([id, cue]); return true; }));
  s.frame(0.5);
  assert.equal(got.length, 0, 'not while standing');
  s.state.walk = startWalk(s.state, board, { ...board, z: 4 });
  for (let i = 0; i < 20; i++) s.frame(0.1);
  for (const off of offs) off();
  assert.deepEqual(got, [['walker-1', { gesture: 'nod', at: { id: 'host-1' } }], ['host-1', { gesture: 'nod', at: { id: 'walker-1' }, delay: 0.35 }]]);
});

test('sweat: runs while the animations do; the frame after they come to rest shows it on the cheek', () => {
  const s = stage('gemini', board);
  const times: Array<number | null> = [];
  s.body.sweats({ move: (seconds: number | null) => { times.push(seconds); } } as unknown as SweatDrop);
  s.frame(1 / 60, { seconds: 2 });
  assert.equal(s.runtime.setAnimate(true), false);
  assert.equal(s.runtime.setAnimate(false), true, 'one more frame is due');
  s.frame(1 / 60, { seconds: 3 });
  assert.equal(s.runtime.setAnimate(false), false, 'and only one');
  assert.ok(times[0] !== null && times[0]! >= 2);
  assert.equal(times[1], null);
});

test('a folder goes into the free hand', () => {
  const s = stage('gemini', board);
  s.body.want({ carrying: true, headphones: false }, false);
  assert.equal(s.body.side, 'right');
  assert.equal(s.body.handsOverLeft, false);
  s.body.want({ carrying: false, headphones: false }, false);
  s.body.want({ carrying: true, headphones: false }, true);
  assert.equal(s.body.handsOverLeft, true);
});

test('asleep: the eyes close for a nap and in the lunch break, with reduced motion too, and open for everything else', () => {
  const quiet = { carrying: false, headphones: false };
  for (const still of [false, true]) {
    const s = stage('gemini', desk, still);
    const after = (want: Parameters<PersonBody['want']>[0], f: Partial<BodyFrame> = {}) => {
      s.body.want(want, false);
      s.frame(1 / 60, f);
      return s.body.asleep;
    };
    assert.equal(after(quiet), false, 'awake to begin with');
    assert.equal(after({ ...quiet, act: 'nap' }), true, 'in the nap pod');
    assert.equal(after({ ...quiet, act: 'doze' }), true);
    assert.equal(after({ ...quiet, act: 'read' }), false);
    assert.equal(after({ ...quiet, act: 'read', napping: true }), false, 'nobody reads asleep');
    assert.equal(after({ ...quiet, napping: true }), true, 'resting in the lunch break');
    assert.equal(after({ ...quiet, napping: true, carrying: true }), false);
    assert.equal(after({ ...quiet, napping: true }, { emoting: true }), false);
    assert.equal(after({ ...quiet, napping: true }), true);
    s.state.walk = startWalk(s.state, desk, board);
    assert.equal(after({ ...quiet, act: 'nap', napping: true }), false, 'on the way');
    s.state.walk = null;
    assert.equal(after(quiet), false, 'awake again');
  }
  const standing = stage('gemini', board);
  standing.body.want({ ...quiet, napping: true }, false);
  standing.frame(1 / 60);
  assert.equal(standing.body.asleep, false, 'nobody sleeps on their feet');
  const s = stage('gemini', desk);
  s.body.want({ ...quiet, napping: true }, false);
  s.body.take({ gesture: 'glance', at: { x: 9, z: 1 } });
  s.frame(0.3);
  assert.equal(s.body.asleep, false, 'a gesture is made with open eyes');
  for (let t = 0; t < GESTURE_SECONDS.glance + 0.5; t += 1 / 60) s.frame(1 / 60);
  assert.equal(s.body.asleep, true);
});

test('the eyes and the Zz over the name tag are decided by one and the same function', () => {
  const read = (path: string) => readFileSync(new URL('../../src/office3d/' + path, import.meta.url), 'utf8');
  for (const path of ['Office3DView.tsx', 'scene/personBody.ts']) {
    assert.match(read(path), /asleepInPicture\(/, path);
    assert.doesNotMatch(read(path), /SLEEPING_ACTS/, `${path}: no answer of its own`);
  }
  const quiet = { carrying: false, headphones: false };
  for (const spot of [desk, board]) for (const act of [undefined, 'nap', 'doze', 'read'] as const) for (const napping of [false, true]) for (const carrying of [false, true]) {
    for (const still of [false, true]) {
      const s = stage('gemini', spot, still);
      s.body.want({ ...quiet, act, napping, carrying }, false);
      s.frame(1 / 60);
      const what = JSON.stringify({ pose: spot.pose, act, napping, carrying, still });
      assert.equal(s.body.asleep, asleepInPicture({ act, napping, carrying }, spot.pose, false), what);
      s.frame(1 / 60, { emoting: true });
      assert.equal(s.body.asleep, false, what);
    }
  }
  assert.deepEqual([asleepInPicture({ napping: true }, 'sit', false), asleepInPicture({ napping: true }, 'stand', false), asleepInPicture({ act: 'nap' }, 'sit', false)], [true, false, true]);
});
