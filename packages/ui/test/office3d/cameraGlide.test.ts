// The camera's way from one view to another on a machine that draws few frames a second (scene/CameraRig.tsx, run as the page
// runs it): it takes the time it is meant to take, ends exactly where it was going and never leaves the way there.
import assert from 'node:assert/strict';
import test, { type TestContext } from 'node:test';
import { createElement } from 'react';
import * as THREE from 'three';
import { mountScene } from '../fixtures/mountScene.ts';
import { clampTarget, heldTarget, panBounds } from '../../src/office3d/logic/cameraControl.ts';
import { planOffice } from '../../src/office3d/logic/officePlan.ts';
import type { CameraReport } from '../../src/office3d/scene/CameraRig.tsx';

const { homePose } = await import('../../src/office3d/scene/cameraFit.ts');
const { CameraRig } = await import('../../src/office3d/scene/CameraRig.tsx');
const { SceneContext, SceneRuntime } = await import('../../src/office3d/scene/sceneContext.ts');

/** MOVE_SECONDS of CameraRig.tsx: how long the way to another view takes. */
const MOVE = 0.8;
const { plan } = planOffice({ level: 3 }, [], { zoneOf: () => 'desks' });
const SIZE = { width: 1000, height: 700 };

/** A camera at the board, come to rest there; `goHome` sends it to the whole room, `frame` draws one picture so long after the last. */
async function atTheBoard(t: TestContext) {
  const camera = new THREE.PerspectiveCamera(30, SIZE.width / SIZE.height, 0.1, 80);
  const runtime = new SceneRuntime(null as never, false);
  const reports: CameraReport[] = [];
  const rig = (seq: number, resetToken: number) => createElement(SceneContext.Provider, { value: runtime }, createElement(CameraRig, {
    focusId: null, resetToken, insetRight: 0, insetTop: 58, room: plan, onReport: (r: CameraReport) => { reports.push(r); },
    command: seq === 0 ? null : { seq, move: { kind: 'zone', zone: 'board', bounds: plan.zones.board!.bounds } },
  }));
  const mounted = await mountScene(rig(0, 0), { ...SIZE, camera });
  t.after(() => mounted.unmount());
  await mounted.play(2);
  const home = camera.position.clone();
  await mounted.render(rig(1, 0));
  await mounted.play(2);
  const board = camera.position.clone();
  assert.equal(reports.at(-1)!.focus, 'board');
  assert.ok(board.distanceTo(home) > 1);
  return {
    camera, home, board, reports, send: mounted.send, resize: mounted.resize,
    frame: (seconds: number) => mounted.play(seconds, seconds),
    goHome: () => mounted.render(rig(1, 1)),
  };
}

for (const [what, frames] of [
  ['a frame every 0.7 s', Array.from({ length: 6 }, () => 0.7)],
  ['a frame every 2 s', [2, 2, 2]],
  ['one frame in the middle that takes 1.5 s', [...Array.from({ length: 10 }, () => 0.02), 1.5, 0.02, 0.02]],
  ['another tab for a minute in the middle', [0.02, 0.02, 0.02, 60, 0.02, 0.02]],
  ['60 frames a second', Array.from({ length: 80 }, () => 1 / 60)],
] as const) {
  test(`the way back to the whole room takes no longer than it should and ends exactly there: ${what}`, async t => {
    const v = await atTheBoard(t);
    await v.goHome();
    const before = v.reports.length;
    const way = v.home.clone().sub(v.board);
    let took = 0;
    let last = 0;
    let along = 0;
    for (const seconds of frames) {
      const there = v.reports.at(-1)!.focus === 'home';
      await v.frame(seconds);
      const at = v.camera.position.clone().sub(v.board);
      const now = at.dot(way) / way.lengthSq();
      assert.ok(at.distanceTo(way.clone().multiplyScalar(now)) < 1e-6, `off the way by ${at.distanceTo(way.clone().multiplyScalar(now))}`);
      assert.ok(now >= along - 1e-9 && now <= 1 + 1e-9, `back or too far: ${along} → ${now}`);
      along = now;
      if (!there) { took += seconds; last = seconds; }
    }
    assert.equal(v.reports.at(-1)!.focus, 'home');
    assert.equal(v.reports.length, before + 1, 'said once, on arriving');
    assert.ok(v.camera.position.distanceTo(v.home) < 1e-9, `not exactly there: ${v.camera.position.distanceTo(v.home)}`);
    // The frame it begins with counts for a little; from then on the time runs, and it is seen to be over with the next frame.
    assert.ok(took <= frames[0] + MOVE + last + 1e-9, `took ${took} s`);
  });
}

test('a move after a long rest begins where the camera is, not at its end', async t => {
  const v = await atTheBoard(t);
  await v.goHome();
  await v.frame(30);  // the view draws on demand: the frame before this one was drawn half a minute ago
  assert.ok(v.camera.position.distanceTo(v.board) < 0.1 * v.home.distanceTo(v.board), 'jumped');
  assert.equal(v.reports.at(-1)!.focus, 'board');
});

for (const [what, hand] of [
  ['a turn of the wheel', async (v: Awaited<ReturnType<typeof atTheBoard>>) => {
    await v.send('wheel', { deltaY: -100, deltaMode: 0, ctrlKey: false, clientX: 400, clientY: 300 });
  }],
  ['a drag', async (v: Awaited<ReturnType<typeof atTheBoard>>) => {
    await v.send('pointerdown', { clientX: 400, clientY: 300, pageX: 400, pageY: 300 });
    await v.send('pointermove', { clientX: 430, clientY: 300, pageX: 430, pageY: 300 });
    await v.send('pointerup', { clientX: 430, clientY: 300, pageX: 430, pageY: 300 });
  }],
] as const) {
  test(`${what} during a glide takes the camera over at once, with a frame every 0.7 s`, async t => {
    const v = await atTheBoard(t);
    await v.goHome();
    await v.frame(0.7);
    await hand(v);
    assert.equal(v.reports.at(-1)!.focus, 'free');
    const left = v.camera.position.distanceTo(v.home);
    for (let n = 0; n < 6; n++) await v.frame(0.7);
    assert.equal(v.reports.at(-1)!.focus, 'free', 'the glide went on');
    assert.ok(v.camera.position.distanceTo(v.home) > 0.8 * left, 'the glide went on');
  });
}

test('a click during a glide holds it up, and it goes on from there, with a frame every 0.7 s', async t => {
  const v = await atTheBoard(t);
  await v.goHome();
  await v.frame(0.7);
  const at = v.camera.position.clone();
  await v.send('pointerdown', { clientX: 400, clientY: 300, pageX: 400, pageY: 300 });
  await v.frame(0.7);
  assert.ok(v.camera.position.distanceTo(at) < 1e-9, 'it went on under the hand');
  await v.send('pointerup', { clientX: 400, clientY: 300, pageX: 400, pageY: 300 });
  await v.frame(5);  // what the hand held it up is not counted
  assert.ok(v.camera.position.distanceTo(v.home) > 1, 'jumped');
  await v.frame(0.7);
  assert.equal(v.reports.at(-1)!.focus, 'home');
  assert.ok(v.camera.position.distanceTo(v.home) < 1e-9);
});

test('after a resize the camera says it is there for the new size only once it is', async t => {
  const v = await atTheBoard(t);
  await v.goHome();
  for (let n = 0; n < 3; n++) await v.frame(0.7);
  const said = () => v.reports.at(-1)!;
  assert.equal(said().view, '1000x700+58');
  // Wider only: the height decides how far away the camera is, so it goes nowhere and everything else it says is the same.
  const before = { ...said() };
  await v.resize(1400, 700);
  await v.frame(0.02);
  await v.frame(0.3);
  assert.equal(said().view, '1000x700+58', 'said while it is under way');
  await v.frame(0.7);
  assert.deepEqual(said(), { ...before, view: '1400x700+58' });
  // And where it has to go somewhere.
  const from = v.camera.position.clone();
  await v.resize(500, 700);
  await v.frame(0.02);
  await v.frame(0.3);
  assert.ok(v.camera.position.distanceTo(from) > 0.1);
  assert.equal(said().view, '1400x700+58', 'said while it is under way');
  await v.frame(0.7);
  assert.equal(said().view, '500x700+58');
  assert.notEqual(said().distance, before.distance);
});

// Where the view itself looks, in this window, is 0.145 lower than the hand may take it (block SW-B-F1).
const LOW = { width: 1120, height: 700 };
async function atHome(t: TestContext) {
  const camera = new THREE.PerspectiveCamera(30, LOW.width / LOW.height, 0.1, 80);
  const reports: CameraReport[] = [];
  const mounted = await mountScene(createElement(SceneContext.Provider, { value: new SceneRuntime(null as never, false) }, createElement(CameraRig, {
    focusId: null, resetToken: 0, insetRight: 0, insetTop: 58, room: plan, onReport: (r: CameraReport) => { reports.push(r); }, command: null,
  })), { ...LOW, camera });
  t.after(() => mounted.unmount());
  await mounted.play(2);
  const { target } = homePose(plan, LOW.width, LOW.height, 30, 58);
  assert.ok(Math.abs(clampTarget(target, plan).y - target.y) > 0.1, 'the hand may take it there: this says nothing');
  return { camera, reports, mounted, target };
}
const at = (x: number, y: number) => ({ clientX: x, clientY: y, pageX: x, pageY: y });

test('a click on a picture at rest moves nothing and is not somebody moving the camera, also where the view looks out of the room', async t => {
  const v = await atHome(t);
  const before = v.camera.position.clone();
  for (let n = 0; n < 3; n++) {
    await v.mounted.send('pointerdown', at(400, 300));
    await v.mounted.play(0.2, 0.05);
    await v.mounted.send('pointerup', at(400, 300));
    await v.mounted.play(0.5, 0.05);
  }
  assert.ok(v.camera.position.distanceTo(before) < 1e-9, `it moved by ${v.camera.position.distanceTo(before)}`);
  assert.equal(v.reports.at(-1)!.focus, 'home');
});

test('a hand that turns the picture there does not make it jump either', async t => {
  const v = await atHome(t);
  const far = v.camera.position.distanceTo(v.target);
  await v.mounted.send('pointerdown', at(400, 300));
  await v.mounted.send('pointermove', at(440, 300));
  await v.mounted.play(1, 0.05);
  await v.mounted.send('pointerup', at(440, 300));
  await v.mounted.play(1, 0.05);
  assert.equal(v.reports.at(-1)!.focus, 'free');
  assert.ok(Math.abs(v.camera.position.distanceTo(v.target) - far) < 1e-6, 'it turns about another point than before');
});

test('the hand takes the target back into the room and no further out than it was', () => {
  const room = { halfW: 3, halfD: 2 }, b = panBounds(room);
  const inside = { x: 0, y: 0.5, z: 0 };
  assert.deepEqual(heldTarget(inside, { x: 0, y: -0.2, z: 0 }, room), inside);
  assert.deepEqual(heldTarget({ x: 99, y: 0.5, z: -99 }, inside, room), { x: b.maxX, y: 0.5, z: b.minZ });
  const out = { x: b.maxX + 1, y: 0.5, z: 0 };
  assert.deepEqual(heldTarget(out, out, room), out);
  assert.equal(heldTarget({ ...out, x: out.x + 1 }, out, room).x, out.x);
  assert.equal(heldTarget({ ...out, x: out.x - 0.4 }, out, room).x, out.x - 0.4);
});

for (const reduced of [false, true]) {
  test(`the camera asks for the picture it is to be seen in, with nothing else about that would: ${reduced ? 'less motion' : 'a glide'}`, async t => {
    const camera = new THREE.PerspectiveCamera(30, SIZE.width / SIZE.height, 0.1, 80);
    const runtime = new SceneRuntime(null as never, reduced);
    const reports: CameraReport[] = [];
    const rig = (seq: number, follows?: number) => createElement(SceneContext.Provider, { value: runtime }, createElement(CameraRig, {
      focusId: null, resetToken: 0, insetRight: 0, insetTop: 58, room: plan, onReport: (r: CameraReport) => { reports.push(r); },
      command: seq === 0 ? null : { seq, move: { kind: 'zone', zone: 'lounge', focus: 'free', bounds: plan.zones[seq === 1 ? 'board' : 'lounge']!.bounds, follows } },
    }));
    const mounted = await mountScene(rig(0), { ...SIZE, camera });
    t.after(() => mounted.unmount());
    // As scene/OfficeCanvas.tsx FrameDriver has it: there is always a next picture while something moves, and else those asked for.
    const onScreen = new THREE.Vector3();
    const draw = async () => {
      const moves = runtime.busy;
      if (moves) await mounted.play(0.1, 0.1);
      else if (!(await mounted.drawIfAsked(0.1))) return false;
      onScreen.copy(camera.position);
      return true;
    };
    const rest = async () => { for (let n = 0; await draw(); n++) assert.ok(n < 60, 'it never comes to rest'); };
    await rest();
    for (const [seq, follows] of [[1], [2, 1]]) {
      const from = camera.position.clone();
      await mounted.render(rig(seq, follows));
      await rest();
      assert.ok(camera.position.distanceTo(from) > 0.5, 'it went nowhere');
      assert.ok(onScreen.distanceTo(camera.position) < 1e-9, `the picture on the screen is from ${onScreen.distanceTo(camera.position)} away`);
      assert.equal(reports.at(-1)!.focus, 'free');
    }
  });
}
