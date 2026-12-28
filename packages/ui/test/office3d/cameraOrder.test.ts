// Whoever asked last has the camera: of any two things that send it somewhere it ends where the later one was going, however soon
// that came after the first and however the page hands them on (logic/cameraTurns.ts, scene/CameraRig.tsx, Office3DView.tsx).
import assert from 'node:assert/strict';
import test, { type TestContext } from 'node:test';
import { createElement } from 'react';
import * as THREE from 'three';
import { mountScene } from '../fixtures/mountScene.ts';
import { openRoom } from '../fixtures/cameraRoom.ts';
import { PageEvent } from '../fixtures/miniPage.ts';
import type { CameraCommand, CameraMove } from '../../src/office3d/logic/cameraControl.ts';
import { cameraTurns, commandAfter } from '../../src/office3d/logic/cameraTurns.ts';
import { planOffice } from '../../src/office3d/logic/officePlan.ts';
import type { CameraReport } from '../../src/office3d/scene/CameraRig.tsx';

const { CameraRig } = await import('../../src/office3d/scene/CameraRig.tsx');
const { SceneContext, SceneRuntime } = await import('../../src/office3d/scene/sceneContext.ts');
const { goToShop } = await import('../../src/components/world/shopEntry.ts');

// ---- The numbers ------------------------------------------------------------------------------------------------

test('the last one asked for is the last, until the hand has moved the camera; a hand that moved nothing counts for nothing', () => {
  const t = cameraTurns();
  const [a, b] = [t.next(), t.next()];
  assert.ok(a < b && !t.isLast(a) && t.isLast(b));
  const hand = t.hand();
  assert.ok(hand > b && t.isLast(b), 'only pressed');
  t.carriedOut(hand);
  assert.ok(!t.isLast(b) && t.done > b);
  const c = t.next();
  assert.ok(c > hand && t.isLast(c), 'asked for after the hand');
  t.carriedOut(a);
  assert.equal(t.done, hand, 'one that comes late takes nothing back');
});

test('a turn keeps what it goes on from, a place forgets it, and no more is kept than so many', () => {
  const zone = { kind: 'zone', zone: 'board', bounds: { minX: 0, maxX: 1, minZ: 0, maxZ: 1 } } as const;
  const turn: CameraMove = { kind: 'orbit', azimuth: 1, polar: 0 };
  const first: CameraCommand = commandAfter(null, 1, zone);
  assert.deepEqual(first, { seq: 1, move: zone });
  const third = commandAfter(commandAfter(first, 2, turn), 3, turn);
  assert.deepEqual(third.behind?.map(c => c.seq), [1, 2]);
  assert.deepEqual(commandAfter(first, 2, { ...zone, follows: 1 }).behind?.map(c => c.seq), [1]);
  assert.equal(commandAfter(third, 4, zone).behind, undefined);
  let c: CameraCommand = first;
  for (let n = 2; n < 100; n++) c = commandAfter(c, n, turn);
  assert.equal(c.behind!.length, 8);
  assert.equal(c.behind!.at(-1)!.seq, 98);
});

// ---- The rig ----------------------------------------------------------------------------------------------------

const SIZE = { width: 1200, height: 800 };
const { plan } = planOffice({ level: 3 }, [], { zoneOf: () => 'desks' });
interface Asked { focusId: string | null; resetToken: number; reset: number; focus: number; command: CameraCommand | null }
const zone = (name: 'board' | 'lounge' | 'desks', more: object = {}): CameraMove => ({ kind: 'zone', zone: name, bounds: plan.zones[name]!.bounds, ...more });
const send = (move: CameraMove) => (was: Asked, turn: number): Asked => ({ ...was, command: commandAfter(was.command, turn, move) });
/** Everything but the hand that sends the camera somewhere; what a place is does not matter to the rig, so one stands for the shop's too. */
const WAYS: Record<string, (was: Asked, turn: number) => Asked> = {
  'a zone': send(zone('board')),
  'a piece or a pet': send(zone('lounge', { focus: 'free' })),
  'a key that turns': send({ kind: 'orbit', azimuth: 1, polar: 0 }),
  'a key that moves': send({ kind: 'pan', right: 1, forward: 1 }),
  'a key that zooms': send({ kind: 'zoom', dir: 1 }),
  'the usual view': (was, turn) => ({ ...was, resetToken: was.resetToken + 1, reset: turn }),
  'a card opens': (was, turn) => ({ ...was, focusId: was.focusId === 'a' ? 'b' : 'a', focus: turn }),
  'the card closes': (was, turn) => ({ ...was, focusId: null, focus: turn }),
};
const NEAR: Record<string, object> = { a: { x: 1.2, z: 0.8, dressed: false }, b: { x: -1.5, z: 1.4, dressed: true } };

async function rig(t: TestContext, { reduced = false, card = false } = {}) {
  const camera = new THREE.PerspectiveCamera(30, SIZE.width / SIZE.height, 0.1, 80);
  const runtime = new SceneRuntime(null as never, reduced);
  const turns = cameraTurns();
  const said: CameraReport[] = [];
  let asked = 0;
  let now: Asked = { focusId: null, resetToken: 0, reset: 0, focus: 0, command: null };
  const element = (p: Asked) => createElement(SceneContext.Provider, { value: runtime }, createElement(CameraRig, {
    focusId: p.focusId, focusAt: p.focusId ? NEAR[p.focusId] as never : null, resetToken: p.resetToken, command: p.command, order: { turns, reset: p.reset, focus: p.focus },
    insetRight: 0, insetTop: 58, room: plan, onReport: (r: CameraReport) => { said.push(r); },
  }));
  const mounted = await mountScene(element(now), { ...SIZE, camera });
  t.after(() => mounted.unmount());
  await mounted.play(1);
  const v = {
    camera, turns, said, mounted,
    /** Asked for, and not handed on to the canvas yet. */
    ask: (way: string) => { now = WAYS[way](now, asked = turns.next()); },
    send: (move: CameraMove) => { now = send(move)(now, asked = turns.next()); },
    /** The number of the last of these. */
    asked: () => asked,
    hand: () => mounted.render(element(now)),
    /** The later one overtakes: the canvas hears of `second` alone, and then of both. */
    overtaken: async (first: string, second: string) => {
      const [one, two] = [turns.next(), turns.next()];
      const alone = WAYS[second](now, two);
      await mounted.render(element(alone));
      now = WAYS[first](alone, one);
      if (now.command?.seq === one && alone.command?.seq === two) now = { ...now, command: alone.command };  // the view keeps the later of two commands
      await mounted.render(element(now));
    },
    rest: () => mounted.play(3),
    at: () => [...camera.position.toArray(), ...camera.getWorldDirection(new THREE.Vector3()).toArray()],
  };
  if (card) { v.ask('a card opens'); await v.hand(); await v.rest(); }
  return v;
}
const same = (a: number[], b: number[], what: string, near = 1e-6) => assert.ok(Math.hypot(...a.map((v, i) => v - b[i])) < near, `${what}: it ends ${Math.hypot(...a.slice(0, 3).map((v, i) => v - b[i])).toFixed(3)} away from there`);

for (const reduced of [false, true]) {
  test(`the rig: of any two the later one has the camera, whatever the time between them${reduced ? ', with less motion' : ''}`, async t => {
    for (const first of Object.keys(WAYS)) {
      for (const second of Object.keys(WAYS)) {
        const card = first === 'the card closes' || (second === 'the card closes' && first !== 'a card opens');
        if (first === second && first === 'the card closes') continue;
        // Where it ends when the first is over long before the second.
        const slow = await rig(t, { reduced, card });
        slow.ask(first); await slow.hand(); await slow.rest();
        slow.ask(second); await slow.hand(); await slow.rest();
        for (const [gap, between] of [
          ['both in one go', null],
          ['before the next picture', async () => {}],
          ['one picture', (v: typeof slow) => v.mounted.play(1 / 60, 1 / 60)],
          ['50 ms', (v: typeof slow) => v.mounted.play(0.05, 1 / 60)],
          ['half way', (v: typeof slow) => v.mounted.play(0.4, 0.1)],
        ] as const) {
          const v = await rig(t, { reduced, card });
          v.ask(first);
          if (between) { await v.hand(); await between(v); }
          v.ask(second);
          await v.hand();
          await v.rest();
          // A card that opens and closes before the canvas has heard of it: nobody was looked at, and it stays where it was.
          same(v.at(), slow.at(), `${first}, then ${second}, ${gap}`);
        }
      }
    }
  });
}

test('the rig: one that is overtaken on the way to the canvas is not carried out any more', async t => {
  for (const first of Object.keys(WAYS)) {
    for (const second of Object.keys(WAYS)) {
      if (first === second || [first, second].includes('the card closes')) continue;
      const alone = await rig(t);
      alone.ask(second); await alone.hand(); await alone.rest();
      const v = await rig(t);
      await v.overtaken(first, second);
      await v.rest();
      same(v.at(), alone.at(), `${first}, overtaken by ${second}`);
    }
  }
});

const point = (x: number, y = 300) => ({ clientX: x, clientY: y, pageX: x, pageY: y });
const HANDS = {
  'a drag': async (v: Awaited<ReturnType<typeof rig>>) => {
    await v.mounted.send('pointerdown', point(400));
    await v.mounted.send('pointermove', point(460));
    await v.mounted.play(0.1, 0.05);
    await v.mounted.send('pointermove', point(560));
    await v.mounted.send('pointerup', point(560));
  },
  'the wheel': (v: Awaited<ReturnType<typeof rig>>) => v.mounted.send('wheel', { deltaY: -240, deltaMode: 0, ctrlKey: false, ...point(400) }),
};
for (const [hand, take] of Object.entries(HANDS)) {
  test(`the rig: ${hand}, and at once something else: it ends exactly there, and what is left of the push does nothing`, async t => {
    for (const second of ['a zone', 'a piece or a pet', 'the usual view']) {
      for (const dt of [1 / 60, 0.4]) {
        const alone = await rig(t);
        alone.ask(second); await alone.hand(); await alone.rest();
        const v = await rig(t);
        await take(v);
        v.ask(second);
        await v.hand();
        await v.mounted.play(3, dt);
        same(v.at(), alone.at(), `${hand}, then ${second}, a picture every ${dt.toFixed(2)} s`);
      }
    }
  });

  test(`the rig: ${hand} while something asked for before it is still on its way to the canvas: that does not take the camera back`, async t => {
    for (const first of Object.keys(WAYS)) {
      if (first === 'the card closes') continue;
      const v = await rig(t);
      const alone = await rig(t);
      v.ask(first);
      await take(v); await take(alone);
      await v.hand();
      await v.rest(); await alone.rest();
      // To a millimetre: the end of the push fades out by the picture, whatever was asked for.
      same(v.at(), alone.at(), `${first}, then ${hand}`, 1e-3);
    }
  });
}

test('the rig: a click while something is on its way to the canvas holds it up, and it goes there then', async t => {
  for (const first of ['a zone', 'the usual view', 'a card opens', 'a key that turns']) {
    const v = await rig(t), alone = await rig(t);
    for (const each of [v, alone]) { each.ask('a piece or a pet'); await each.hand(); await each.rest(); }
    alone.ask(first); await alone.hand(); await alone.rest();
    v.ask(first);
    const before = v.at();
    await v.mounted.send('pointerdown', point(400));
    await v.hand();
    await v.mounted.play(0.5);
    same(v.at(), before, `${first}: it went on under the hand`);
    await v.mounted.send('pointerup', point(400));
    await v.rest();
    same(v.at(), alone.at(), `${first}, then a click`);
  }
});

test('the rig: a command that goes along with one before it does nothing once the camera was sent elsewhere, and all it takes when both come at once', async t => {
  const along = (turn: number) => zone('lounge', { focus: 'free', follows: turn });
  for (const [what, card] of [['the usual view', false], ['a card opens', false], ['the card closes', true]] as const) {
    const v = await rig(t, { card });
    v.ask('a zone'); await v.hand(); await v.rest();
    const first = v.asked();
    v.ask(what); await v.hand(); await v.rest();
    const at = v.at();
    v.send(along(first)); await v.hand(); await v.rest();
    same(v.at(), at, `${what}, and then what went along with the zone before it`);
  }
  const alone = await rig(t);
  alone.send(zone('lounge', { focus: 'free' })); await alone.hand(); await alone.rest();
  const v = await rig(t);
  v.ask('a zone');
  v.send(along(v.asked()));
  await v.hand(); await v.rest();
  same(v.at(), alone.at(), 'a zone, and what goes along with it, both in one go');
});

test('the rig: a key while the hand turns the picture goes on from where the hand has it, not from where it was going before', async t => {
  const v = await rig(t);
  v.ask('a piece or a pet');
  await v.hand();
  await v.mounted.play(0.4, 0.1);
  await v.mounted.send('pointerdown', point(400));
  await v.mounted.send('pointermove', point(520));
  await v.mounted.play(1, 0.05);
  const [x, y, z] = v.at();
  v.ask('a key that zooms');
  await v.hand();
  await v.rest();
  await v.mounted.send('pointerup', point(520));
  await v.rest();
  const now = v.at();
  // Closer along the line it looks: no other way.
  const way = new THREE.Vector3(now[0] - x, now[1] - y, now[2] - z);
  assert.ok(way.length() > 0.3, 'the key did nothing');
  assert.ok(way.normalize().distanceTo(new THREE.Vector3(now[3], now[4], now[5])) < 1e-2, 'it went somewhere else');
});

test('the rig: what was asked for while there was no canvas yet is carried out when there is one, and nothing twice', async () => {
  const camera = new THREE.PerspectiveCamera(30, SIZE.width / SIZE.height, 0.1, 80);
  const turns = cameraTurns();
  const mount = async (p: Asked) => {
    const m = await mountScene(createElement(SceneContext.Provider, { value: new SceneRuntime(null as never, false) }, createElement(CameraRig, {
      focusId: null, resetToken: p.resetToken, command: p.command, order: { turns, reset: p.reset, focus: 0 }, insetRight: 0, insetTop: 58, room: plan,
    })), { ...SIZE, camera });
    await m.play(3);
    await m.unmount();
    return camera.position.toArray();
  };
  const none: Asked = { focusId: null, resetToken: 0, reset: 0, focus: 0, command: null };
  const home = await mount(none);
  const zoned = WAYS['a zone'](none, turns.next());
  const board = await mount(zoned);
  assert.ok(Math.hypot(...board.map((v, i) => v - home[i])) > 1, 'the zone was forgotten');
  assert.deepEqual(await mount(zoned), home, 'a rebuilt picture begins with the usual view');
  const again = WAYS['a zone'](none, turns.next());
  assert.deepEqual(await mount(WAYS['the usual view'](again, turns.next())), home, 'home was asked for after the zone');
});

test('the number for looking at somebody is kept until the page shows them, and no longer', () => {
  const turns = cameraTurns();
  turns.ask('one');
  turns.ask('two');
  const later = turns.next();
  assert.ok(turns.askedFor('one') < turns.askedFor('two') && turns.askedFor('two') < later);
  turns.shown('two');
  assert.ok(turns.askedFor('one') > later && turns.askedFor('two') > later, 'they come back by themselves: that is now, not when they were asked for');
});

// ---- The buttons of the page --------------------------------------------------------------------------------------

const PIECE = 'furniture.teddy-bear';
/** How long after the first press the second one comes. */
const BETWEEN: Array<[string, () => Promise<void> | void]> = [
  ['in the same breath', () => {}],
  ['before the page has done anything else', async () => { await Promise.resolve(); await Promise.resolve(); }],
  ['one turn of the page', () => new Promise<void>(done => { setImmediate(done); })],
  ['50 ms', () => new Promise<void>(done => { setTimeout(done, 50); })],
];
type Room = Awaited<ReturnType<typeof openRoom>>;
const click = (what: { dispatchEvent: (e: PageEvent) => boolean } | null) => { assert.ok(what); what.dispatchEvent(new PageEvent('click', { button: 0, detail: 1 })); };
const BUTTONS = {
  '看看摆哪': (v: Room) => { click(v.must(`[data-item-id="${PIECE}"]`).querySelector('[data-testid="shop-try"]')); },
  '去看看': (v: Room) => { click(v.must('[data-item-id="pet.corgi"]').querySelector('[data-testid="shop-see"]')); },
  '重置镜头': (v: Room) => { click(v.must('[data-testid="office3d-reset-view"]')); },
  '白板': (v: Room) => { click(v.must('[data-testid="office3d-zone-board"]')); },
};

for (const [first, second, tab] of [
  ['看看摆哪', '重置镜头', 'furniture'], ['重置镜头', '看看摆哪', 'furniture'], ['看看摆哪', '白板', 'furniture'], ['白板', '看看摆哪', 'furniture'],
  ['去看看', '重置镜头', 'pet'], ['重置镜头', '去看看', 'pet'], ['去看看', '白板', 'pet'], ['白板', '去看看', 'pet'],
] as const) {
  // The picture has to do with where pets are and how much is drawn: with the two buttons that go to something small.
  for (const picture of [first, second].includes('白板' as never) ? ['good'] as const : ['good', 'the simplest', 'simpler on the way'] as const) {
    test(`${first}, then ${second}: the camera ends where ${second} goes, with the picture ${picture}`, async t => {
      const v = await openRoom(t, 'only what is asked for', { quality: picture === 'the simplest' ? 3 : undefined });
      await v.tab(tab);
      const slower = async () => { if (picture === 'simpler on the way') await v.slowDown(); };
      // The second alone, from the usual view.
      await v.quickly([() => BUTTONS[second](v)], () => {}, 'all of it');
      await slower();
      await v.rest();
      const there = v.camera.position.clone();
      for (const canvas of ['all of it', 'the last of it'] as const) {
        // Every time between them with a good picture; the first and the third otherwise.
        for (const [when, between] of BETWEEN.filter((_, n) => picture === 'good' || n % 2 === 0)) {
          if (v.placing()) BUTTONS['看看摆哪'](v);
          await v.again();
          await v.quickly([() => BUTTONS[first](v), () => BUTTONS[second](v)], between, canvas);
          await slower();
          await v.rest();
          assert.ok(v.camera.position.distanceTo(there) < 0.02, `${when}, the canvas draws ${canvas}: it ends ${v.camera.position.distanceTo(there).toFixed(2)} away from there`);
        }
      }
    });
  }
}

// Who is looked at the page knows only once it is drawn anew. The number is that of the press all the same.
const PEOPLE = {
  ...BUTTONS,
  '点人': (v: Room) => { click(v.all('[data-testid="office3d-member-key"]')[0]); },
  '点另一个人': (v: Room) => { click(v.all('[data-testid="office3d-member-key"]')[3]); },
  '关名片': (v: Room) => { click(v.must('[aria-label="关闭名片"]')); },
  '换装': (v: Room) => { click(v.must('[data-testid="office3d-wardrobe-btn"]')); },
  '试穿': (v: Room) => { click(v.all('[data-testid="shop-try"]').find(b => !b.hasAttribute('aria-disabled'))!); },
};
for (const [first, second, open] of [
  ['点人', '重置镜头'], ['重置镜头', '点人'], ['点人', '白板'], ['点人', '点另一个人'], ['关名片', '白板', '点人'], ['白板', '关名片', '点人'],
  ['换装', '重置镜头'], ['试穿', '重置镜头', 'apparel'], ['重置镜头', '试穿', 'apparel'],
] as Array<[keyof typeof PEOPLE, keyof typeof PEOPLE, ('点人' | 'apparel')?]>) {
  test(`${first}, then ${second}: the camera ends where ${second} goes`, async t => {
    const v = await openRoom(t, 'only what is asked for');
    const start = async () => {
      if (v.find('[data-testid="office3d-card"]')) PEOPLE['关名片'](v);
      if (v.find('[data-testid="wardrobe-panel"]')) PEOPLE['换装'](v);
      if (v.find('[data-testid="shop-trying"]')) PEOPLE['试穿'](v);
      await v.again();
      if (open === 'apparel') await v.tab(open);
      else if (open) { await v.quickly([() => PEOPLE[open](v)], () => {}, 'all of it'); await v.rest(); }
    };
    await start();
    const from = v.camera.position.clone();
    await v.quickly([() => PEOPLE[first](v)], () => {}, 'all of it');
    await v.rest();
    assert.ok(first === '重置镜头' || v.camera.position.distanceTo(from) > 0.5, 'the first goes nowhere: this says nothing');
    await v.quickly([() => PEOPLE[second](v)], () => {}, 'all of it');
    await v.rest();
    const there = v.camera.position.clone();
    for (const canvas of ['all of it', 'the last of it'] as const) {
      for (const [when, between] of BETWEEN) {
        await start();
        await v.quickly([() => PEOPLE[first](v), () => PEOPLE[second](v)], between, canvas);
        await v.rest();
        assert.ok(v.camera.position.distanceTo(there) < 0.02, `${when}, the canvas draws ${canvas}: it ends ${v.camera.position.distanceTo(there).toFixed(2)} away from there`);
      }
    }
  });
}

// Every other way to stop looking at somebody, or to have them stand somewhere else (all of them: cameraEntries.test.ts). `start`:
// what is done before, each when the last has come to rest. The whiteboard is pressed right after it, before the page is drawn anew.
type Step = (v: Room) => Promise<void> | void;
const at = (...selectors: string[]): Step => v => { click(selectors.slice(1).reduce((from, s) => from.querySelector(s)!, v.must(selectors[0]))); };
const byId = (id: string) => at(`[data-testid="${id}"]`);
const labelled = (label: string): Step => v => { click(v.all('button').find(b => b.textContent === label)!); };
const pick = (id: string, value: string): Step => v => { const select = v.must(`[data-testid="${id}"]`); select.value = value; select.dispatchEvent(new PageEvent('change')); };
const find = (what: string): Step => async v => { await v.write(v.must('[data-testid="wardrobe-search"]'), what); };
const buy = (item: string): Step[] => [at(`[data-item-id="${item}"]`, '[data-testid="shop-buy"]'), byId('shop-confirm-buy')];
const card = [PEOPLE['点人']], wardrobe = [PEOPLE['换装']], tryOn = [byId('shop-tab-apparel'), PEOPLE['试穿']];
const wholeSet = [byId('shop-view-sets'), at('[data-set-id="new-year"]', '[data-testid="shop-set-open"]'), byId('shop-set-try')];
const SHIRT = '[data-item-id="apparel.top.shirt-red"]';
const chair = [find('人体工学椅'), at('[data-testid="wardrobe-try"]')];
const LEAVING: Array<[string, Step[], Step]> = [
  ['布置办公室, from a card', card, byId('office3d-arrange-btn')],
  ['the shop, from a card', card, byId('office3d-shop-btn')],
  ['the shop asked for from outside the office, from a card', card, () => { goToShop('apparel'); }],
  ['商店 again, while something is tried on', tryOn, byId('office3d-shop-btn')],
  ['关闭商店, while something is tried on', tryOn, at('[aria-label="关闭商店"]')],
  ['去布置, while a set is tried on', [...wholeSet, ...buy('decor.window.fireworks')], labelled('去布置')],
  ['去商店买, from the wardrobe', wardrobe, byId('wardrobe-shop')],
  ['不看了 of clothes', tryOn, byId('shop-looking-stop')],
  ['another tab of the shop, while something is tried on', tryOn, byId('shop-tab-pet')],
  ['套装, while something is tried on', tryOn, byId('shop-view-sets')],
  ['the set of what is tried on', tryOn, byId('shop-item-set')],
  ['分类, while a set is tried on', wholeSet, byId('shop-view-tabs')],
  ['another set, while one is tried on', wholeSet, at('[data-set-id="commute"]', '[data-testid="shop-set-open"]')],
  ['clothes for somebody else, while something is tried on', tryOn, pick('shop-member-select', 'codex')],
  ['现在换上, while it is tried on', [byId('shop-tab-apparel'), at(SHIRT, '[data-testid="shop-try"]'), at(SHIRT, '[data-testid="shop-buy"]'), byId('shop-confirm-buy')], byId('shop-equip-now')],
  ['现在换上 of a decor, while a set is tried on', [...wholeSet, ...buy('decor.window.fireworks')], byId('shop-equip-now')],
  ['somebody else in the wardrobe', wardrobe, pick('wardrobe-member-select', 'codex')],
  ['the chairs in the wardrobe', wardrobe, byId('wardrobe-tab-chair')],
  ['a chair that was looked for in the wardrobe', [...wardrobe, chair[0]], chair[1]],
  ['不试了 of a chair in the wardrobe', [...wardrobe, ...chair], labelled('不试了')],
];
for (const [name, start, first] of LEAVING) {
  test(`${name}, then the whiteboard: the camera ends at the whiteboard`, async t => {
    const ends = async (says: string, slowly: boolean) => {
      let end: { x: number; y: number; z: number } | null = null;
      await t.test(says, async t2 => {
        const v = await openRoom(t2, 'only what is asked for');
        const one = async (step: Step) => { await v.quickly([() => { void step(v); }], () => {}, 'all of it'); await v.rest(); };
        if (start === card || start === wardrobe || start.includes(wardrobe[0])) await one(byId('office3d-shop-btn'));
        for (const step of start) await one(step);
        const before = v.given().cameraOrder!.focus;
        if (slowly) {
          await one(first);
          assert.notEqual(v.given().cameraOrder!.focus, before, 'nobody else is looked at after this: it says nothing');
          await one(PEOPLE['白板']);
        } else {
          await v.quickly([() => { void first(v); }, () => PEOPLE['白板'](v)], () => {}, 'all of it');
          await v.rest();
        }
        end = v.camera.position.clone();
      });
      return end!;
    };
    const there = await ends('one after the other', true);
    const { x, y, z } = await ends('in one breath', false);
    const off = Math.hypot(x - there.x, y - there.y, z - there.z);
    assert.ok(off < 0.02, `it ends ${off.toFixed(2)} away from the whiteboard`);
  });
}

// A chair, screens or a desk are seen where they stand, everything else at the mirror: whoever is looked at after one was tried on is
// looked at as if none had been. Nobody but the press takes a number for it, or what is pressed next could lose to that.
const shopChair = [byId('shop-tab-gear'), at('[data-item-id="gear.chair.gaming"]', '[data-testid="shop-try"]')];
for (const [name, start, chosen, end] of [
  ['a chair that was looked for in the wardrobe, then somebody else there', wardrobe, chair, pick('wardrobe-member-select', 'codex')],
  ['a chair of the shop, then the wardrobe', [shopChair[0]], [shopChair[1]], byId('office3d-wardrobe-btn')],
  ['a chair of the shop, then a shirt', [], shopChair, async v => { click(v.must('[data-testid="shop-tab-apparel"]')); await new Promise(done => { setImmediate(done); }); PEOPLE['试穿'](v); }],
] as Array<[string, Step[], Step[], Step]>) {
  test(`${name}: the camera ends as if no chair had been tried on`, async t => {
    for (const canvas of ['all of it', 'the last of it'] as const) {
      const ends: Array<{ x: number; y: number; z: number }> = [], taken: number[] = [];
      for (const tried of [false, true]) {
        await t.test(`${tried ? 'with' : 'without'} the chair, the canvas draws ${canvas}`, async t2 => {
          const v = await openRoom(t2, 'only what is asked for');
          const one = async (step: Step) => { await v.quickly([() => { void step(v); }], () => {}, canvas); await v.rest(); };
          for (const step of [...start, ...(tried ? chosen : [])]) await one(step);
          const { turns } = v.given().cameraOrder!;
          const before = turns.next();
          await one(end);
          taken.push(turns.next() - before);
          ends.push(v.camera.position.clone());
        });
      }
      const off = Math.hypot(ends[0].x - ends[1].x, ends[0].y - ends[1].y, ends[0].z - ends[1].z);
      assert.ok(off < 0.02, `the canvas draws ${canvas}: it ends ${off.toFixed(2)} away`);
      // Leaving the chair for the shirt is one more: its tab ends the try-on.
      assert.deepEqual(taken, name.endsWith('shirt') ? [2, 3] : [2, 2], 'something nobody pressed took a number');
    }
  });
}

test('somebody else in the shop, while something is tried on: back to the whole office, and what is pressed next wins', async t => {
  const v = await openRoom(t, 'only what is asked for');
  const one = async (...steps: Step[]) => { await v.quickly(steps.map(step => () => { void step(v); }), () => {}, 'all of it'); await v.rest(); return v.camera.position.clone(); };
  await one(byId('shop-tab-apparel'));
  const home = v.camera.position.clone();
  const board = await one(PEOPLE['白板']);
  await one(byId('office3d-reset-view'));
  const mirror = await one(PEOPLE['试穿']);
  assert.ok(mirror.distanceTo(home) > 0.5 && board.distanceTo(home) > 0.5, 'they go nowhere: this says nothing');
  assert.ok((await one(pick('shop-member-select', 'codex'))).distanceTo(home) < 0.02, 'it stays with somebody who tries nothing on any more');
  await one(PEOPLE['试穿']);
  assert.ok((await one(pick('shop-member-select', 'claude'), PEOPLE['白板'])).distanceTo(board) < 0.02, 'the whiteboard was pressed last');
  await one(PEOPLE['试穿']);
  assert.ok((await one(PEOPLE['白板'], pick('shop-member-select', 'codex'))).distanceTo(home) < 0.02, 'the member was picked last');
});

test('看看摆哪 while clothes are tried on: the camera ends at the piece, and what is pressed next wins', async t => {
  const v = await openRoom(t, 'only what is asked for');
  const one = async (...steps: Step[]) => { await v.quickly(steps.map(step => () => { void step(v); }), () => {}, 'all of it'); await v.rest(); return v.camera.position.clone(); };
  const piece = at('[data-item-id="furniture.kumquat"]', '[data-testid="shop-try"]');
  const board = await one(PEOPLE['白板']);
  await one(byId('office3d-reset-view'));
  for (const step of wholeSet.slice(0, 2)) await one(step);
  const there = await one(piece);
  assert.equal(v.placing(), 'furniture.kumquat');
  await one(piece);
  const mirror = await one(wholeSet[2]);
  assert.ok(mirror.distanceTo(there) > 0.5 && board.distanceTo(there) > 0.5, 'they go nowhere: this says nothing');
  const off = (await one(piece)).distanceTo(there);
  assert.equal(v.placing(), 'furniture.kumquat');
  assert.ok(off < 0.02, `it ends ${off.toFixed(2)} away from the piece`);
  await one(wholeSet[2]);
  assert.ok((await one(piece, PEOPLE['白板'])).distanceTo(board) < 0.02, 'the whiteboard was pressed last');
});

test('不看了 after somebody else has the camera leaves it there, and else brings it back', async t => {
  const v = await openRoom(t, 'only what is asked for');
  await v.tab('furniture');
  const home = v.camera.position.clone();
  for (const between of [[], ['白板']] as Array<Array<keyof typeof BUTTONS>>) {
    await v.quickly([() => BUTTONS['看看摆哪'](v), ...between.map(b => () => BUTTONS[b](v))], () => {}, 'the last of it');
    await v.rest();
    const at = v.camera.position.clone();
    assert.ok(at.distanceTo(home) > 0.5);
    await v.quickly([() => BUTTONS['看看摆哪'](v)], () => {}, 'the last of it');
    await v.rest();
    assert.ok(v.camera.position.distanceTo(between.length ? at : home) < 0.02);
  }
});
