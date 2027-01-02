// The real Office3DView.tsx with its shop open, on the small page of miniPage.ts, and what it hands to its canvas drawn by the real
// scene/Pets.tsx and scene/CameraRig.tsx, frame by frame, with the clock and the page's own timers in the hand of the test.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import type { TestContext } from 'node:test';
import { act, createElement } from 'react';
import * as THREE from 'three';
import type { WorldCatalog } from '@agent-office/shared';
import { mountScene } from './mountScene.ts';
import { PageElement, PageEvent, User, openMiniPage, settle } from './miniPage.ts';
import { BENCH_CHANGE_EVENT } from '../../src/office3d/logic/demoTeam.ts';
import { IDLE_SLOT_MS } from '../../src/office3d/logic/idle.ts';
import type { OfficeCanvasProps } from '../../src/office3d/scene/OfficeCanvas.tsx';

let given: OfficeCanvasProps | null = null;
/** All the view has handed to its canvas since the last look, oldest first. */
let handed: OfficeCanvasProps[] = [];
Object.assign(globalThis, { __given: (props: OfficeCanvasProps) => { given = props; handed.push(props); } });
registerHooks({
  resolve: (specifier, context, next) => (specifier.endsWith('/OfficeCanvas') ? { url: 'data:text/javascript,export default (props) => { globalThis.__given(props); return null; }', shortCircuit: true }
    : specifier.endsWith('.css') ? { url: 'data:text/javascript,', shortCircuit: true } : next(specifier, context)),
});
/** Whether the system asks for less motion. */
let lessMotion = false;
export const { window, document } = openMiniPage();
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

const CATALOG = JSON.parse(readFileSync(new URL('../../../../crates/kernel/assets/world-catalog.json', import.meta.url), 'utf8')) as WorldCatalog;
for (const item of CATALOG.items) delete item.availability;
const user = new User();

type Drawing = 'only what is asked for' | 'all the time';
/** A half minute in which the corgi is out in the room, away from its basket; `openRoom` makes sure of it. */
const OUT_AT = 1_790_000_000_000 - (1_790_000_000_000 % IDLE_SLOT_MS) + 5 * IDLE_SLOT_MS;

/** Enough turns of the page for all that React has still to do. */
const turns = async () => { for (let n = 0; n < 20; n++) await new Promise(done => { setImmediate(done); }); };

/** The office with a corgi and the shop open on its pets. */
export async function openRoom(t: TestContext, drawing: Drawing, { quality, reduced = false }: { quality?: number; reduced?: boolean } = {}) {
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
  const opened = clock;
  const must = (selector: string) => { const at = container.querySelector(selector); assert.ok(at, selector); return at; };
  await act(async () => { root.render(createElement(Office3DView)); await settle(); await settle(); });

  const camera = new THREE.PerspectiveCamera(30, VIEW.width / VIEW.height, 0.1, 80);
  const runtime = new SceneRuntime(null as never, reduced);
  const spotOf = (p: OfficeCanvasProps) => {
    const spot = p.people.find(who => who.id === p.selectedId)?.spot;
    return spot ? { x: spot.x, z: spot.z, dressed: p.shownId === p.selectedId } : null;
  };
  /** Of the canvas (scene/OfficeCanvas.tsx SceneRoot), in its order: what a pet and the camera need. */
  const scene = (p: OfficeCanvasProps) => createElement(SceneContext.Provider, { value: runtime },
    createElement(Pets, p.pets!),
    createElement(CameraRig, { focusId: p.selectedId, focusAt: spotOf(p), resetToken: p.resetToken, insetRight: p.insetRight, insetTop: p.insetTop ?? 0, room: p.plan, command: p.cameraCommand, order: p.cameraOrder, onReport: p.onCameraReport }));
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
    given: () => given!,
    must,
    /** What there may be. */
    find: (selector: string) => container.querySelector(selector),
    all: (selector: string) => container.querySelectorAll(selector),
    write: (what: PageElement, text: string) => user.write(what, text),
    /** The shop shows this tab. */
    tab: async (name: string) => { await click(must(`[data-testid="shop-tab-${name}"]`)); await rest(); },
    /** Which piece is looked at in its place. */
    placing: () => must('[data-testid="office3d"]').getAttribute('data-placing'),
    /** Back to a good picture of the usual view, with nothing on the way any more. */
    again: async () => {
      await act(async () => { must('[data-testid="office3d-reset-view"]').dispatchEvent(new PageEvent('click', { button: 0, detail: 1 })); await turns(); });
      await rest();
    },
    /**
     * Things done one after the other, with only so much time between them as `between` takes, as the page has it: nothing waits
     * for what React has still to do. `canvas`: it draws all it is given, or on a slow machine only the last of it.
     */
    quickly: async (things: ReadonlyArray<() => void>, between: () => Promise<void> | void, canvas: 'all of it' | 'the last of it') => {
      handed = [];
      Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: false });
      try {
        for (const [n, thing] of things.entries()) {
          // Nothing to wait for: not even the turn an `await` takes, in which the page would be drawn anew.
          const wait = n > 0 ? between() : undefined;
          if (wait) await wait;
          thing();
        }
        await turns();
      } finally {
        Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
      }
      for (const props of canvas === 'all of it' ? handed : handed.slice(-1)) await mounted.render(scene(drawn = props));
    },
    camera, mounted, turn, rest, home, pet, runtime,
    press: () => {
      const see = must('[data-item-id="pet.corgi"]').querySelector('[data-testid="shop-see"]');
      assert.ok(see, 'no 去看看 on the corgi');
      return click(see);
    },
    /** As slow pictures make it, one step after the other, to the last: no shadows, and pets in their baskets. */
    slowDown: () => act(async () => { for (let n = 0; n < 3; n++) given!.onFrameTiming(100); await settle(); }),
    /** Until `seconds` before the corgi has somewhere else to go: the one it sits with gets up 153 seconds in. */
    waitUntil: async (seconds: number) => { while (clock < opened + (153 - seconds) * 1000) await turn(0.5); },
    /** The canvas finds that there is no graphics card. */
    software: () => act(async () => { given!.onRenderer!({ software: true } as never); await settle(); }),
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
