// What has to be recognised at the camera the office opens with, not in a close-up (block SW-FC-R): the drop of sweat is
// large enough, sleepers show their face, the fist of joy is up, and a folder is in the fist that carries it.
import assert from 'node:assert/strict';
import test, { afterEach } from 'node:test';
import { createElement } from 'react';
import * as THREE from 'three';
import { mountScene, type MountedScene } from '../fixtures/mountScene.ts';
import { officeProps } from '../fixtures/wholeOffice.ts';
import { notingContext } from './notingContext.ts';
import type { ScenePerson } from '../../src/office3d/scene/OfficeCanvas.tsx';
import { facilitySpots } from '../../src/office3d/logic/facilities.ts';
import type { Act } from '../../src/office3d/scene/acts.ts';
import { GESTURE_SECONDS, playGesture } from '../../src/office3d/scene/gestures.ts';

const { SceneRoot } = await import('../../src/office3d/scene/OfficeCanvas.tsx');

const [WIDTH, HEIGHT] = [1020, 716];
/** Hand of a person along the arm, in the arm's own frame, left arm (scene/dress.ts GRIP). */
const HAND = 0.262;
let mounted: MountedScene | null = null;
afterEach(async () => {
  await mounted?.unmount();
  mounted = null;
});

async function office(level: number, change: (p: ScenePerson, i: number) => Partial<ScenePerson>) {
  const base = officeProps({ level: level as never, full: false, there: 20 });
  const camera = new THREE.PerspectiveCamera(30, WIDTH / HEIGHT, 0.1, 80);
  const element = (more: typeof change) => createElement(SceneRoot, { ...base, insetTop: 58, reducedMotion: false, people: base.people.map((p, i) => ({ ...p, ...change(p, i), ...more(p, i) })) } as never);
  const m = mounted = await mountScene(element(() => ({})), { width: WIDTH, height: HEIGHT, camera, gl: canvas => new THREE.WebGLRenderer({ canvas, context: notingContext().context }) });
  for (let turns = 0; base.people.some(p => !m.scene.getObjectByName('person:' + p.id)?.getObjectByName('body-mesh')); turns++) {
    assert.ok(turns < 5000, 'the characters never came');
    await m.play(0.05);
    await new Promise(done => setImmediate(done));
  }
  await m.play(4);
  m.scene.updateMatrixWorld(true);
  camera.updateMatrixWorld();
  const of = (id: string) => m.scene.getObjectByName('person:' + id)!;
  return { base, camera, m, of, change: (more: typeof change) => m.render(element(more)) };
}

for (const level of [2, 6]) {
  test(`a drop of sweat is at least 13 pixels high and 7 wide at the opening camera, level ${level}`, async () => {
    const s = await office(level, (_, i) => ({ sweating: i < 6 }));
    const drops = s.m.scene.getObjectByName('ao-sweat') as THREE.InstancedMesh;
    const at = drops.geometry.getAttribute('position');
    const m = new THREE.Matrix4();
    const v = new THREE.Vector3();
    let seen = 0;
    // Every drop is small at the top and at the end of its run, so the largest within one run counts.
    const largest = { w: 0, h: 0 };
    for (let t = 0; t < 2.6; t += 0.2) {
      await s.m.play(0.2);
      s.m.scene.updateMatrixWorld(true);
      for (let n = 0; n < drops.count; n++) {
        drops.getMatrixAt(n, m);
        const box = new THREE.Box2();
        for (let i = 0; i < at.count; i++) {
          v.fromBufferAttribute(at, i).applyMatrix4(m).project(s.camera);
          box.expandByPoint(new THREE.Vector2((v.x * WIDTH) / 2, (v.y * HEIGHT) / 2));
        }
        largest.w = Math.max(largest.w, box.max.x - box.min.x);
        largest.h = Math.max(largest.h, box.max.y - box.min.y);
        seen++;
      }
    }
    assert.ok(seen > 0, 'nobody sweats');
    assert.ok(largest.h >= 13 && largest.w >= 7, `${largest.w.toFixed(1)} x ${largest.h.toFixed(1)}`);
    assert.ok(largest.h <= 24, 'a drop and not a balloon');
  });
}

test('who sleeps shows the face: on the sofa and in the nap pod it is turned to the opening camera by 50 and 40 degrees or less', async () => {
  const pods = facilitySpots(officeProps({ level: 6, full: true, there: 20 }).plan.facilities, 'nap');
  let pod = 0;
  const asleep = new Map<string, Act>();
  const s = await office(6, p => {
    if (p.spot.kind === 'lounge') { asleep.set(p.id, 'doze'); return { act: 'doze', working: false }; }
    if (p.spot.kind === 'desk' || pod >= pods.length) return {};
    asleep.set(p.id, 'nap');
    return { act: 'nap', working: false, spot: { ...p.spot, ...pods[pod++], rotationY: pods[pod - 1].rotationY } };
  });
  assert.deepEqual([...new Set(asleep.values())].sort(), ['doze', 'nap']);
  for (const [id, act] of asleep) {
    const head = s.of(id).getObjectByName('head')!;
    const face = new THREE.Vector3(0, 0, 1).transformDirection(head.matrixWorld);
    const to = s.camera.position.clone().sub(head.getWorldPosition(new THREE.Vector3())).normalize();
    const off = THREE.MathUtils.radToDeg(face.angleTo(to));
    assert.ok(off <= (act === 'nap' ? 40 : 50), `${id} (${act}): ${off.toFixed(0)} degrees`);
  }
});

test('the fist of joy: from the moment it is up until it comes down for good it is above the shoulder, and the knees hardly bend', async () => {
  const s = await office(2, () => ({ working: false }));
  const who = s.base.people.find(p => p.spot.pose === 'stand')!.id;
  assert.ok(playGesture(who, { gesture: 'pump', at: 'user' }));
  const v = new THREE.Vector3();
  const legs = () => s.of(who).getObjectByName('leg-left')!.quaternion.clone();
  const straight = legs();
  let bent = 0;
  const fists = ['arm-left', 'arm-right'].map(() => Infinity);
  for (let t = 0.05; t < GESTURE_SECONDS.pump; t += 0.05) {
    await s.m.play(0.05);
    s.m.scene.updateMatrixWorld(true);
    bent = Math.max(bent, legs().angleTo(straight));
    if (t < 0.45 || t > 1.45) continue;
    ['arm-left', 'arm-right'].forEach((name, i) => {
      const arm = s.of(who).getObjectByName(name)!;
      const hand = v.set(i === 0 ? HAND : -HAND, 0, 0).applyMatrix4(arm.matrixWorld).y;
      fists[i] = Math.min(fists[i], hand - arm.matrixWorld.elements[13]);
    });
  }
  // Every sixth person or so does it with the left one.
  assert.ok(Math.max(...fists) > 0.05, `the fist sinks to ${Math.max(...fists).toFixed(3)} above the shoulder`);
  assert.ok(bent < 0.5, `no horse stance: the legs turn by ${bent.toFixed(2)}`);
});

test('up from the sofa with a folder: it is in the fist all the way, below the shoulder, and the feet are on the floor at once', async () => {
  const s = await office(2, () => ({ working: false }));
  const lounge = s.base.people.find(p => p.spot.kind === 'lounge')!;
  const board = s.base.people.find(p => p.spot.kind === 'waiting' && p.spot.pose === 'stand')!;
  const person = s.of(lounge.id);
  const body = person.getObjectByName('body-mesh') as THREE.SkinnedMesh;
  await s.change(p => (p.id === lounge.id ? { carrying: true, spot: { ...board.spot, x: board.spot.x + 0.4 } } : {}));
  const folders = s.m.scene.getObjectByName('ao-folder') as THREE.InstancedMesh;
  const box = new THREE.Box3().setFromBufferAttribute(folders.geometry.getAttribute('position') as THREE.BufferAttribute);
  const m = new THREE.Matrix4();
  const v = new THREE.Vector3();
  let walked = 0;
  const from = person.position.clone();
  for (let t = 0.05; t < 3; t += 0.05) {
    await s.m.play(0.05);
    s.m.scene.updateMatrixWorld(true);
    const arm = person.getObjectByName('arm-right')!;
    folders.getMatrixAt(0, m);
    const hand = v.set(-HAND, 0, 0).applyMatrix4(arm.matrixWorld).clone();
    const off = box.distanceToPoint(hand.clone().applyMatrix4(m.clone().invert()));
    assert.ok(off <= 0.01, `${t.toFixed(2)} s: ${off.toFixed(3)} from the hand`);
    if (t > 0.5) assert.ok(v.setFromMatrixPosition(m).y < arm.matrixWorld.elements[13], `${t.toFixed(2)} s: held up like a sign`);
    let low = Infinity;
    for (let i = 0; i < body.geometry.attributes.position.count; i++) low = Math.min(low, body.getVertexPosition(i, v).applyMatrix4(body.matrixWorld).y);
    assert.ok(low <= 0.035, `${t.toFixed(2)} s: ${low.toFixed(3)} above the floor`);
    walked = Math.hypot(person.position.x - from.x, person.position.z - from.z);
  }
  assert.ok(walked > 1, 'nobody got up');
});
