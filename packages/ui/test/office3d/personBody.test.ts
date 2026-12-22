import assert from 'node:assert/strict';
import test from 'node:test';
import * as THREE from 'three';
import type { Spot } from '../../src/office3d/logic/layout.ts';
import { ACT_FADE, type Act } from '../../src/office3d/scene/acts.ts';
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
  return { runtime, body, rig, group, state, frame, yaw, pitch };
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
  assert.ok(most() > 0.05);
  s.frame(0.05, { typing: false, seconds: 3 });
  assert.equal(Math.abs(s.pitch()), 0);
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
