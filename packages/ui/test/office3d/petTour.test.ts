// 「去看看」 of a pet, end to end: the real ShopPanel.tsx in the real Office3DView.tsx on the small page of fixtures/miniPage.ts,
// and what that hands to its canvas drawn frame by frame (fixtures/cameraRoom.ts). Wherever the pet
// goes meanwhile (home at once, when the picture gets as simple as it gets on a slow machine), the camera ends at it, whether
// the page draws only what was asked for or all the time.
import assert from 'node:assert/strict';
import test from 'node:test';
import { openRoom, window } from '../fixtures/cameraRoom.ts';
import { petPlace, type PetGoal, type PetMotion } from '../../src/office3d/logic/pets.ts';

const apart = (a: { x: number; z: number }, b: { x: number; z: number }) => Math.hypot(a.x - b.x, a.z - b.z);

for (const drawing of ['only what is asked for', 'all the time'] as const) {
  test(`「去看看」 ends at the pet out in the room, drawing ${drawing}`, async t => {
    const v = await openRoom(t, drawing);
    assert.ok(apart(v.pet(), v.home()) > 1.5, 'the corgi is not out: this says nothing');
    assert.ok(Math.max(...v.off()) > 0.12, 'it is in the middle of the whole room already: this says nothing');
    await v.press();
    await v.rest();
    assert.ok(apart(v.pet(), v.home()) > 1.5);
    v.shows('out in the room');
  });

  test(`at the lowest step of the picture it ends at the basket, drawing ${drawing}`, async t => {
    const v = await openRoom(t, drawing, { quality: 3 });
    assert.ok(apart(v.pet(), v.home()) < 0.01);
    await v.press();
    await v.rest();
    v.shows('at home');
  });

  // Before the first picture of the way there, in the middle of it, at its last bit, and when the camera has just arrived.
  for (const after of [0, 6, 16, 24]) {
    test(`the picture gets simple ${after} pictures after the press and the pet is home at once: the camera ends there, drawing ${drawing}`, async t => {
      const v = await openRoom(t, drawing);
      await v.press();
      for (let n = 0; n < after; n++) await v.turn();
      assert.ok(apart(v.pet(), v.home()) > 1.5, 'the corgi is not out: this says nothing');
      await v.slowDown();
      await v.rest();
      assert.ok(apart(v.pet(), v.home()) < 0.01, 'the pet is not at home');
      v.shows('taken home');
    });
  }
}

for (const [what, seconds, along] of [['while it is shown round is gone after', 1.5, true], ['long after that is not', 6, false]] as const) {
  test(`a pet that has somewhere else to go ${what}`, async t => {
    const v = await openRoom(t, 'only what is asked for');
    await v.waitUntil(seconds);
    await v.press();
    for (let n = 0; n < 10; n++) await v.turn(0.1);
    v.shows('where it was at first');
    const was = { ...v.pet() }, at = v.camera.position.clone();
    // It takes some six seconds to get there.
    for (let n = 0; n < seconds * 10 + 55; n++) await v.turn(0.1);
    assert.ok(apart(v.pet(), was) > 1, 'it has not gone anywhere: this says nothing');
    if (along) v.shows('where it went');
    else assert.ok(v.camera.position.distanceTo(at) < 0.02, `it moved by ${v.camera.position.distanceTo(at)}`);
  });
}

test('the camera is sent straight to where the pet is, not to where it would be with a better picture', async t => {
  const v = await openRoom(t, 'only what is asked for', { quality: 3 });
  await v.press();
  const { move } = v.given().cameraCommand!;
  assert.ok(move.kind === 'zone' && move.bounds);
  assert.ok(apart({ x: (move.bounds.minX + move.bounds.maxX) / 2, z: (move.bounds.minZ + move.bounds.maxZ) / 2 }, v.home()) < 0.05, 'not to its basket');
});

test('with less motion the camera is there at once, and so is the picture on the screen', async t => {
  const v = await openRoom(t, 'only what is asked for', { reduced: true });
  assert.ok(apart(v.pet(), v.home()) < 0.01);
  const at = v.camera.position.clone();
  await v.press();
  await v.rest();
  assert.ok(v.camera.position.distanceTo(at) > 1);
  v.shows('at home, without a way there');
});

test('it is home long after it was looked at, with nobody having touched the camera: that goes along too', async t => {
  const v = await openRoom(t, 'only what is asked for');
  await v.press();
  await v.rest();
  await v.turn(20);
  await v.slowDown();
  await v.rest();
  assert.ok(apart(v.pet(), v.home()) < 0.01);
  v.shows('taken home later');
});

for (const [what, take] of [
  ['a turn of the wheel', async (v: Awaited<ReturnType<typeof openRoom>>) => { await v.mounted.send('wheel', { deltaY: -100, deltaMode: 0, ctrlKey: false, clientX: 400, clientY: 300 }); }],
  ['a key for a place', async (v: Awaited<ReturnType<typeof openRoom>>) => { await v.zone('board'); }],
  ['the usual view', async (v: Awaited<ReturnType<typeof openRoom>>) => { await v.again(); }],
] as const) {
  test(`${what} on the way and the camera is somebody else's: it does not go after the pet`, async t => {
    const v = await openRoom(t, 'only what is asked for');
    await v.press();
    for (let n = 0; n < 6; n++) await v.turn();
    await take(v);
    await v.rest();
    const at = v.camera.position.clone();
    const asked = v.given().cameraCommand;
    await v.slowDown();
    await v.rest();
    assert.ok(apart(v.pet(), v.home()) < 0.01);
    assert.equal(v.given().cameraCommand, asked, 'the camera is asked to go after the pet all the same');
    assert.ok(v.camera.position.distanceTo(at) < 0.02, `it moved by ${v.camera.position.distanceTo(at)}`);
  });
}

test('the pet is taken home while the picture is pressed: the camera waits for the hand, and goes when that was only a click', async t => {
  const v = await openRoom(t, 'only what is asked for');
  await v.press();
  await v.rest();
  const at = v.camera.position.clone();
  const point = { clientX: 400, clientY: 300, pageX: 400, pageY: 300 };
  await v.mounted.send('pointerdown', point);
  await v.slowDown();
  for (let n = 0; n < 30; n++) await v.turn();
  assert.ok(v.camera.position.distanceTo(at) < 1e-9, 'it went on under the hand');
  await v.mounted.send('pointerup', point);
  await v.rest();
  v.shows('after the click');
});

test('a quality that was set stays, however slow the pictures are, and nothing is drawn for it that nobody asked for', async t => {
  const v = await openRoom(t, 'only what is asked for', { quality: 2 });
  await v.slowDown();
  await v.rest();
  assert.equal(v.given().quality.level, 2);
  assert.ok(apart(v.pet(), v.home()) > 1.5, 'the pet went home');
  assert.equal(await v.turn(), false, 'a picture nobody asked for');
  // Read again when the script says so.
  Object.assign(window, { __AO_OFFICE3D_QUALITY__: 3 });
  await v.change();
  await v.rest();
  assert.equal(v.given().quality.level, 3);
  assert.ok(apart(v.pet(), v.home()) < 0.01);
});

for (const [what, quality, level] of [['the picture is a simple one', undefined, 2], ['a quality that was set stays', 1, 1]] as const) {
  test(`without a graphics card ${what}`, async t => {
    const v = await openRoom(t, 'only what is asked for', { quality });
    await v.software();
    assert.equal(v.given().quality.level, level);
  });
}

test('a pet is looked for where it is, or where it is going until it is there; a stop on the way is no rest', () => {
  const goal: PetGoal = { x: 3, y: 0, z: 1, heading: 0, act: 'sit', why: 'stroll', name: 'there' };
  const at = (over: Partial<PetMotion>) => ({ x: 1, y: 0, z: 0, heading: 0, act: 'stand', goal: 'there', to: goal, trails: false, way: null, gait: 0, ...over }) as PetMotion;
  assert.deepEqual(petPlace(goal, at({ x: 2.9 })), { x: 2.9, z: 0, there: true });
  assert.deepEqual(petPlace(goal, at({ way: { points: [], length: 1, gone: 0, fromY: 0, toY: 0 } })), { x: 3, z: 1, there: false }, 'on its way');
  assert.deepEqual(petPlace(goal, at({ goal: '' })), { x: 3, z: 1, there: false }, 'made room for another and waits');
  assert.deepEqual(petPlace(goal, at({ trails: true })), { x: 3, z: 1, there: false }, 'stands behind somebody who still walks');
});
