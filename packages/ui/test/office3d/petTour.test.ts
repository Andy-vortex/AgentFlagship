// 「去看看」 of a pet, end to end: the real ShopPanel.tsx in the real Office3DView.tsx on the small page of fixtures/miniPage.ts,
// and what that hands to its canvas drawn by the real scene/Pets.tsx and scene/CameraRig.tsx, frame by frame. Wherever the pet
// goes meanwhile (home at once, when the picture gets as simple as it gets on a slow machine), the camera ends at it, whether
// the page draws only what was asked for or all the time.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import test, { type TestContext } from 'node:test';
import { act, createElement } from 'react';
import * as THREE from 'three';
import type { WorldCatalog } from '@agent-office/shared';
import { mountScene } from '../fixtures/mountScene.ts';
import { PageElement, PageEvent, User, openMiniPage, settle } from '../fixtures/miniPage.ts';
import { BENCH_CHANGE_EVENT } from '../../src/office3d/logic/demoTeam.ts';
import { IDLE_SLOT_MS } from '../../src/office3d/logic/idle.ts';
import { petPlace, type PetGoal, type PetMotion } from '../../src/office3d/logic/pets.ts';
import type { OfficeCanvasProps } from '../../src/office3d/scene/OfficeCanvas.tsx';

let given: OfficeCanvasProps | null = null;
Object.assign(globalThis, { __given: (props: OfficeCanvasProps) => { given = props; } });
registerHooks({
  resolve: (specifier, context, next) => (specifier.endsWith('/OfficeCanvas') ? { url: 'data:text/javascript,export default (props) => { globalThis.__given(props); return null; }', shortCircuit: true }
    : specifier.endsWith('.css') ? { url: 'data:text/javascript,', shortCircuit: true } : next(specifier, context)),
});
/** Whether the system asks for less motion. */
let lessMotion = false;
const { window, document } = openMiniPage();
const VIEW = { width: 1440, height: 900 };
const dashed = (name: string | symbol) => 'data-' + String(name).replace(/[A-Z]/g, c => '-' + c.toLowerCase());
Object.defineProperties(PageElement.prototype, {
  clientWidth: { get: () => VIEW.width },
  options: { get(this: PageElement) { return this.querySelectorAll('option'); } },
  classList: { value: { add() {}, remove() {}, toggle() {} } },
  dataset: { get(this: PageElement) { return new Proxy({}, { get: (_, name) => this.getAttribute(dashed(name)) ?? undefined, set: (_, name, value) => { this.setAttribute(dashed(name), value); return true; } }); } },
});
Object.assign(document, { hasFocus: () => true, querySelectorAll: (s: string) => document.documentElement.querySelectorAll(s) });
Object.assign(PageElement.prototype, { scrollIntoView() {}, scrollBy() {}, toggleAttribute(this: PageElement, name: string, on: boolean) { if (on) this.setAttribute(name, ''); else this.removeAttribute(name); }, getContext: (kind: string) => (kind === '2d' ? null : { getExtension: () => null }) });
const observers = { ResizeObserver: class { observe() {} disconnect() {} }, MutationObserver: class { observe() {} disconnect() {} } };
Object.assign(window, observers, { location: { origin: 'http://localhost', search: '' }, navigator, setTimeout, clearTimeout, setInterval, clearInterval, __AO_OFFICE3D_TEAM__: 8,
  matchMedia: () => ({ matches: lessMotion, addEventListener() {}, removeEventListener() {} }),
});
Object.assign(globalThis, observers);
/** The page's own timers go by the clock of the test, as its pictures do. */
let clock = 1000;
const timers = new Map<number, { due: number; run: () => void }>();
let lastTimer = 0;
Object.assign(window, {
  setTimeout: (run: () => void, ms = 0) => { timers.set(++lastTimer, { due: clock + ms, run }); return lastTimer; },
  clearTimeout: (id: number) => { timers.delete(id); },
});
const { createRoot } = await import('react-dom/client');
const { Office3DView } = await import('../../src/office3d/Office3DView.tsx');
const { useShopEntry } = await import('../../src/components/world/shopEntry.ts');
const { useOfficeStore } = await import('../../src/store/useOfficeStore.ts');
const { useWorldStore } = await import('../../src/world/store.ts');
const { createHttpWorldAdapter, setWorldAdapter } = await import('../../src/world/api.ts');
const { createFixtureWorld } = await import('../../src/world/fixture.ts');
const { apiClient } = await import('../../src/api/client.ts');
Object.assign(apiClient, { getOffice3DDiyConfig: async () => ({ config: { items: [], lightingMode: 'auto' } }), saveOffice3DDiyConfig: async () => ({}) });
const { CameraRig } = await import('../../src/office3d/scene/CameraRig.tsx');
const { Pets } = await import('../../src/office3d/scene/Pets.tsx');
const { SceneContext, SceneRuntime } = await import('../../src/office3d/scene/sceneContext.ts');

const CATALOG = JSON.parse(readFileSync(new URL('../fixtures/world-catalog.json', import.meta.url), 'utf8')) as WorldCatalog;
for (const item of CATALOG.items) delete item.availability;
const user = new User();

type Drawing = 'only what is asked for' | 'all the time';
/** A half minute in which the corgi is out in the room, away from its basket; `openRoom` makes sure of it. */
const OUT_AT = 1_790_000_000_000 - (1_790_000_000_000 % IDLE_SLOT_MS) + 5 * IDLE_SLOT_MS;

/** The office with a corgi and the shop open on its pets. */
async function openRoom(t: TestContext, drawing: Drawing, { quality, reduced = false }: { quality?: number; reduced?: boolean } = {}) {
  lessMotion = reduced;
  Object.assign(window, { __AO_OFFICE3D_LEVEL__: 3, __AO_OFFICE3D_IDLE_CLOCK__: OUT_AT, __AO_OFFICE3D_QUALITY__: quality });
  t.mock.method(performance, 'now', () => clock);
  const fx = createFixtureWorld({ catalog: CATALOG, agents: ['claude', 'codex'], now: () => 1000 });
  for (let i = 0; i < 400; i++) fx.paySalaries('r' + i, [{ taskId: 't' + i, agentId: 'claude', baseTier: 3 }]);
  setWorldAdapter({ ...createHttpWorldAdapter(fx.fetch), subscribe: fx.subscribe });
  useWorldStore.getState().reset();
  await useWorldStore.getState().load();
  await useWorldStore.getState().loadCatalog();
  for (const item of ['room.open-plan', 'room.lounge', 'facility.pet-corner', 'pet.corgi']) {
    const bought = await useWorldStore.getState().purchase(item, { kind: 'treasury' });
    assert.ok(bought.ok, item + JSON.stringify(bought));
  }
  useOfficeStore.setState({ wsStatus: 'connected' });
  const container = document.createElement('div');
  document.body.appendChild(container);
  const root = createRoot(container as unknown as Element);
  const must = (selector: string) => { const at = container.querySelector(selector); assert.ok(at, selector); return at; };
  await act(async () => { root.render(createElement(Office3DView)); await settle(); await settle(); });

  const camera = new THREE.PerspectiveCamera(30, VIEW.width / VIEW.height, 0.1, 80);
  const runtime = new SceneRuntime(null as never, reduced);
  /** Of the canvas (scene/OfficeCanvas.tsx SceneRoot), in its order: what a pet and the camera need. */
  const scene = (p: OfficeCanvasProps) => createElement(SceneContext.Provider, { value: runtime },
    createElement(Pets, p.pets!),
    createElement(CameraRig, { focusId: p.selectedId, resetToken: p.resetToken, insetRight: p.insetRight, insetTop: p.insetTop ?? 0, room: p.plan, command: p.cameraCommand, onReport: p.onCameraReport }));
  let drawn = given!;
  runtime.setAnimate(drawing === 'all the time');
  /** Where the camera was in the last picture that was drawn: the one on the screen. */
  const onScreen = new THREE.Vector3();
  const mounted = await mountScene(scene(drawn), { ...VIEW, camera });
  t.after(async () => {
    await mounted.unmount();
    await act(async () => { root.unmount(); await settle(); });
    document.body.removeChild(container);
    useWorldStore.getState().reset();
    setWorldAdapter(null);
    timers.clear();
    useShopEntry.setState({ shopOpen: false, wide: false, tab: 'apparel' });
  });

  /** One turn of the page: what the view hands on, and a picture `dt` after the last, if there is to be one. False: all is at rest. */
  const turn = async (dt = 0.05) => {
    if (given !== drawn) await mounted.render(scene(drawn = given!));
    clock += dt * 1000;
    let some = false;
    await act(async () => {
      for (const [id, { due, run }] of [...timers]) if (due <= clock && timers.delete(id)) run();
      if (drawing === 'all the time') await mounted.play(dt, dt);
      else {
        // scene/OfficeCanvas.tsx FrameDriver: while something moves there is always a next picture; `drawIfAsked` is the rest.
        some = runtime.busy;
        if (some) await mounted.play(dt, dt);
        else some = await mounted.drawIfAsked(dt);
      }
      if (some || drawing === 'all the time') onScreen.copy(camera.position);
      await new Promise(done => setImmediate(done));
    });
    return some || given !== drawn;
  };
  /** Until all is at rest; drawn all the time, for three seconds, which is longer than anything here takes. */
  const rest = async () => {
    for (let n = 0; n < 600; n++) if (!(await turn()) && (drawing === 'only what is asked for' || n >= 60)) return;
    assert.ok(drawing === 'all the time', 'it never comes to rest');
  };
  const click = (what: PageElement) => act(async () => { await user.mouse(what); await settle(); });
  const corgi = () => given!.pets!.pets[0].id;
  const home = () => given!.pets!.homes.get(corgi())!;
  /** Where the corgi is drawn, from what the pointer would hit. */
  const pet = () => mounted.scene.getObjectByName('hit-pet:' + corgi())!.position;
  const room = {
    camera, mounted, turn, rest, home, pet, runtime,
    press: () => {
      const see = must('[data-item-id="pet.corgi"]').querySelector('[data-testid="shop-see"]');
      assert.ok(see, 'no 去看看 on the corgi');
      return click(see);
    },
    /** As slow pictures make it, one step after the other, to the last: no shadows, and pets in their baskets. */
    slowDown: () => act(async () => { for (let n = 0; n < 3; n++) given!.onFrameTiming(100); await settle(); }),
    change: () => act(async () => { window.dispatchEvent(new PageEvent(BENCH_CHANGE_EVENT)); await settle(); }),
    zone: (name: string) => click(must(`[data-testid="office3d-zone-${name}"]`)),
    /** How far from the middle of what the shop and the toolbar leave free the pet is, as a share of that. */
    off: () => {
      camera.updateMatrixWorld();
      const at = new THREE.Vector3(pet().x, 0.3, pet().z).project(camera);
      const covered = given!.insetRight / VIEW.width;
      return [((at.x + 1) / 2 - (1 - covered) / 2) / (1 - covered), -at.y / 2].map(Math.abs);
    },
    shows: (what: string) => {
      assert.ok(onScreen.distanceTo(camera.position) < 1e-6, `${what}: the picture on the screen is an old one, from ${onScreen.distanceTo(camera.position)} away`);
      const off = room.off();
      assert.ok(off.every(v => v < 0.12), `${what}: the pet is ${off.map(v => (v * 100).toFixed(0) + '%').join(' and ')} off the middle of the picture`);
    },
  };
  await click(must('[data-testid="office3d-shop-btn"]'));
  await click(must('[data-testid="shop-tab-pet"]'));
  await rest();
  return room;
}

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
] as const) {
  test(`${what} on the way and the camera is somebody else's: it does not go after the pet`, async t => {
    const v = await openRoom(t, 'only what is asked for');
    await v.press();
    for (let n = 0; n < 6; n++) await v.turn();
    await take(v);
    await v.rest();
    const at = v.camera.position.clone();
    await v.slowDown();
    await v.rest();
    assert.ok(apart(v.pet(), v.home()) < 0.01);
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
  assert.equal(given!.quality.level, 2);
  assert.ok(apart(v.pet(), v.home()) > 1.5, 'the pet went home');
  assert.equal(await v.turn(), false, 'a picture nobody asked for');
  // Read again when the script says so.
  Object.assign(window, { __AO_OFFICE3D_QUALITY__: 3 });
  await v.change();
  await v.rest();
  assert.equal(given!.quality.level, 3);
  assert.ok(apart(v.pet(), v.home()) < 0.01);
});

test('a pet is looked for where it is, or where it is going until it is there; a stop on the way is no rest', () => {
  const goal: PetGoal = { x: 3, y: 0, z: 1, heading: 0, act: 'sit', why: 'stroll', name: 'there' };
  const at = (over: Partial<PetMotion>) => ({ x: 1, y: 0, z: 0, heading: 0, act: 'stand', goal: 'there', to: goal, trails: false, way: null, gait: 0, ...over }) as PetMotion;
  assert.deepEqual(petPlace(goal, at({ x: 2.9 })), { x: 2.9, z: 0, there: true });
  assert.deepEqual(petPlace(goal, at({ way: { points: [], length: 1, gone: 0, fromY: 0, toY: 0 } })), { x: 3, z: 1, there: false }, 'on its way');
  assert.deepEqual(petPlace(goal, at({ goal: '' })), { x: 3, z: 1, there: false }, 'made room for another and waits');
  assert.deepEqual(petPlace(goal, at({ trails: true })), { x: 3, z: 1, there: false }, 'stands behind somebody who still walks');
});
