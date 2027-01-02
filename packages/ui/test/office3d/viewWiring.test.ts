// Block SW-B: what the 3D view itself hands on, run as the page runs it: the real components/world/ShopPanel.tsx and
// office3d/Office3DView.tsx on the small page of fixtures/miniPage.ts, and what they give to the picture drawn by the real
// scene (fixtures/mountScene.ts). Only the canvas between the two is a stand-in: it keeps what it was given.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import test, { type TestContext } from 'node:test';
import { act, createElement } from 'react';
import * as THREE from 'three';
import type { MemberAid, OwnedItem, WorldCatalog, WorldMemberProfile } from '@agent-office/shared';
import { mountScene } from '../fixtures/mountScene.ts';
import { PageElement, PageEvent, User, openMiniPage, settle } from '../fixtures/miniPage.ts';
import { demoTeam } from '../../src/office3d/logic/demoTeam.ts';
import { facilitySpots } from '../../src/office3d/logic/facilities.ts';
import type { DeskGear, GearShape } from '../../src/office3d/logic/gear.ts';
import { IDLE_SLOT_MS } from '../../src/office3d/logic/idle.ts';
import { onFloor } from '../../src/office3d/logic/pets.ts';
import { dressRoomShared } from '../../src/office3d/logic/roomDressing.ts';
import { headBox, type Rect } from '../../src/office3d/logic/tags.ts';
import { gearGeometry } from '../../src/office3d/scene/gearShapes.ts';
import { placeMatrix } from '../../src/office3d/scene/instancing.ts';
import { gearInOffices } from '../../src/office3d/scene/officeGear.ts';
import { leanGeometry } from '../../src/office3d/scene/leanMesh.ts';
import type { LoadedModel } from '../../src/office3d/scene/modelCache.ts';
import { petBox } from '../../src/office3d/scene/petScreen.ts';
import type { OfficeCanvasProps } from '../../src/office3d/scene/OfficeCanvas.tsx';

let given: OfficeCanvasProps | null = null;
Object.assign(globalThis, { __given: (props: OfficeCanvasProps) => { given = props; } });
registerHooks({
  resolve: (specifier, context, next) => (specifier.endsWith('/OfficeCanvas') ? { url: 'data:text/javascript,export default (props) => { globalThis.__given(props); return null; }', shortCircuit: true }
    : specifier.endsWith('.css') ? { url: 'data:text/javascript,', shortCircuit: true } : next(specifier, context)),
});
const { window, document } = openMiniPage();
let width = 1440;
const dashed = (name: string | symbol) => 'data-' + String(name).replace(/[A-Z]/g, c => '-' + c.toLowerCase());
Object.defineProperties(PageElement.prototype, {
  clientWidth: { get: () => width },
  options: { get(this: PageElement) { return this.querySelectorAll('option'); } },
  classList: { value: { add() {}, remove() {}, toggle() {} } },
  dataset: { get(this: PageElement) { return new Proxy({}, { get: (_, name) => this.getAttribute(dashed(name)) ?? undefined, set: (_, name, value) => { this.setAttribute(dashed(name), value); return true; } }); } },
});
Object.assign(document, { hasFocus: () => true, querySelectorAll: (s: string) => document.documentElement.querySelectorAll(s) });
Object.assign(PageElement.prototype, { scrollIntoView() {}, scrollBy() {}, getContext: (kind: string) => (kind === '2d' ? null : { getExtension: () => null }) });
const observers = { ResizeObserver: class { observe() {} disconnect() {} }, MutationObserver: class { observe() {} disconnect() {} } };
Object.assign(window, observers, { location: { origin: 'http://localhost', search: '' }, navigator, setTimeout, clearTimeout, setInterval, clearInterval, __AO_OFFICE3D_TEAM__: 8 });
Object.assign(globalThis, observers);
const { createRoot } = await import('react-dom/client');
const { Office3DView } = await import('../../src/office3d/Office3DView.tsx');
const { SHOP_WIDE } = await import('../../src/components/world/shopFilter.ts');
const { useShopEntry } = await import('../../src/components/world/shopEntry.ts');
const { useWorldStore } = await import('../../src/world/store.ts');
const { CameraRig } = await import('../../src/office3d/scene/CameraRig.tsx');
const { Room } = await import('../../src/office3d/scene/Room.tsx');
const { createHttpOrgAdapter, setOrgAdapter } = await import('../../src/org/api.ts');
const { createFakeOrg } = await import('../../src/org/fakeServer.ts');
const { useOrgStore } = await import('../../src/org/store.ts');
const { SceneContext, SceneRuntime } = await import('../../src/office3d/scene/sceneContext.ts');

const CATALOG = JSON.parse(readFileSync(new URL('../../../../crates/kernel/assets/world-catalog.json', import.meta.url), 'utf8')) as WorldCatalog;
const user = new User();

/** The view as it opens in an office of this level that owns a corgi, `width` wide; `members`: what they have of their own. */
async function openView(t: TestContext, more: { width?: number; level?: number; members?: Record<string, WorldMemberProfile> } = {}) {
  width = more.width ?? 1440;
  window.__AO_OFFICE3D_LEVEL__ = more.level ?? 3;
  const inventory: OwnedItem[] = [{ id: 'own-corgi', itemId: 'pet.corgi', owner: 'treasury', acquiredAt: 1, ledgerId: 1 }];
  useWorldStore.setState({ status: 'ready', catalog: CATALOG, catalogStatus: 'ready', inventory, members: more.members ?? {} });
  const container = document.createElement('div');
  document.body.appendChild(container);
  const root = createRoot(container as unknown as Element);
  let open = true;
  const close = async () => {
    if (!open) return;
    open = false;
    await act(async () => { root.unmount(); await settle(); });
    document.body.removeChild(container);
  };
  t.after(async () => {
    await close();
    useWorldStore.getState().reset();
    useShopEntry.setState({ shopOpen: false, wide: false, tab: 'apparel' });
  });
  await act(async () => { root.render(createElement(Office3DView)); await settle(); });
  const find = (testid: string) => container.querySelector(`[data-testid="${testid}"]`);
  return {
    find, close,
    canvas: () => { assert.ok(given); return given; },
    click: (testid: string) => act(async () => {
      const at = find(testid);
      assert.ok(at, testid);
      await user.mouse(at);
    }),
    note: () => find('office3d-camera-note')!.textContent,
    /** Where the shop begins, from the left (office3d.css); null: it is closed. */
    shopLeft: () => {
      const panel = find('shop-panel');
      return panel && width - 12 - Math.min(panel.hasAttribute('data-spread') ? SHOP_WIDE : 360, width - 24);
    },
  };
}

/** Where a corgi at each of these places is in the picture once the camera has done what the view asked for, shifted to that place. */
async function seen(props: OfficeCanvasProps, height: number, places: ReadonlyArray<{ x: number; z: number }>) {
  const camera = new THREE.PerspectiveCamera(30, width / height, 0.1, 80);
  const runtime = new SceneRuntime(null as never, true);
  const move = props.cameraCommand!.move;
  assert.ok(move.kind === 'zone');
  const { bounds: b } = move;
  const middle = { x: (b.minX + b.maxX) / 2, z: (b.minZ + b.maxZ) / 2 };
  const rig = (seq: number, at: { x: number; z: number }) => createElement(SceneContext.Provider, { value: runtime }, createElement(CameraRig, {
    focusId: null, resetToken: 0, insetRight: props.insetRight, insetTop: 58, room: props.plan,
    command: seq === 0 ? null : { seq, move: { ...move, bounds: { minX: b.minX - middle.x + at.x, maxX: b.maxX - middle.x + at.x, minZ: b.minZ - middle.z + at.z, maxZ: b.maxZ - middle.z + at.z } } },
  }));
  const mounted = await mountScene(rig(0, middle), { width, height, camera });
  const boxes: Rect[] = [];
  for (const [i, at] of places.entries()) {
    await mounted.render(rig(i + 1, at));
    await mounted.play(0.1);
    camera.updateMatrixWorld();
    boxes.push(petBox('corgi', { ...at, y: 0 }, camera, { width, height }));
  }
  await mounted.unmount();
  return { boxes, middle };
}

/** Half of the widest words over a pet, and some air (scripts/world_shop_checks.py measures the real ones). */
const HALF_TAG = 100;

for (const [view, does] of [[899, 'closed'], [900, 'narrow'], [962, 'narrow'], [1074, 'narrow'], [1099, 'narrow'], [1100, 'narrow'], [1559, 'narrow'], [1560, 'spread'], [1720, 'spread']] as const) {
  test(`「去看看」 with the shop spread out, ${view} wide: nothing of the pet or its name is under the shop, wherever it is (${does})`, async t => {
    const v = await openView(t, { width: view });
    await v.click('office3d-shop-btn');
    await v.click('shop-tab-pet');
    await v.click('shop-widen');
    assert.ok(v.find('shop-panel')!.hasAttribute('data-spread'));
    await v.click('shop-see');
    const left = v.shopLeft();
    assert.equal(left === null ? 'closed' : left === view - 372 ? 'narrow' : 'spread', does);
    const props = v.canvas();
    const goal = props.pets!.goals.get('own-corgi')!;
    // The corgi's own place, and everywhere else it could be sent.
    const places = [{ x: goal.x, z: goal.z }];
    const { halfW, halfD } = props.plan;
    for (let x = -halfW + 0.1; x < halfW; x += 0.6) for (let z = -halfD + 0.1; z < halfD; z += 0.6) if (onFloor(props.pets!.floor, x, z)) places.push({ x, z });
    assert.ok(places.length > 50);
    // In a usual window, and in a low one, where the camera runs into the end of the room sooner.
    for (const height of [818, 480]) {
      const { boxes, middle } = await seen(props, height, places);
      assert.ok(Math.hypot(middle.x - goal.x, middle.z - goal.z) < 1e-6, 'the camera goes to where the corgi is');
      const free = left ?? view;
      for (const [i, box] of boxes.entries()) {
        const at = (box.left + box.right) / 2;
        assert.ok(Math.max(box.right, at + HALF_TAG) < free && Math.min(box.left, at - HALF_TAG) > 0 && box.top > 58 + 24 && box.bottom < height, `${height} high, ${JSON.stringify(places[i])}: ${JSON.stringify(box)}, the shop from ${free}`);
      }
    }
    // It says where the shop went, and one press brings it back.
    if (does === 'spread') return assert.equal(v.note(), '');
    assert.match(v.note(), does === 'closed' ? /^商店先收起来了，好看到柯基。点「商店」/ : /^商店先收窄了，好看到柯基。点它右上角的展开按钮/);
    await v.click(does === 'closed' ? 'office3d-shop-btn' : 'shop-widen');
    assert.ok(v.find('shop-panel')!.hasAttribute('data-spread'));
    assert.equal(v.note(), '');
  });
}

test('what is said of the shop goes away as soon as the camera is sent somewhere else, by whatever button', async t => {
  const v = await openView(t, { width: 962 });
  for (const elsewhere of ['office3d-zone-board', 'office3d-reset-view']) {
    if (!v.find('shop-panel')) await v.click('office3d-shop-btn');
    await v.click('shop-tab-pet');
    await v.click('shop-widen');
    await v.click('shop-see');
    assert.match(v.note(), /^商店先收窄了/);
    await v.click(elsewhere);
    assert.equal(v.note(), '', elsewhere);
    assert.equal(v.shopLeft(), 962 - 372, 'the shop itself stays as it is');
  }
});

test('「去看看」 with the narrow shop: it stays as it is and nothing is said', async t => {
  const v = await openView(t, { width: 962 });
  await v.click('office3d-shop-btn');
  await v.click('shop-tab-pet');
  await v.click('shop-see');
  assert.equal(v.shopLeft(), 962 - 372);
  assert.equal(v.note(), '');
});

// ---- What the members bought for their desks ----------------------------------------------------------------------

const BOX: LoadedModel = { gltf: { scene: new THREE.Group().add(new THREE.Mesh(new THREE.BoxGeometry(0.1, 0.1, 0.1), new THREE.MeshStandardMaterial())) } as never, offset: new THREE.Vector3(), size: new THREE.Vector3(0.1, 0.1, 0.1) };

/** The room as the page draws it with what the canvas was given; every loaded model is a small box. */
async function room(t: TestContext, props: OfficeCanvasProps) {
  const runtime = new SceneRuntime({ load: () => Promise.resolve(BOX) } as never, true);
  const mounted = await mountScene(createElement(SceneContext.Provider, { value: runtime }, createElement(Room, {
    plan: props.plan, decor: props.decor, sky: props.sky, particles: false, desks: props.desks, light: props.light, waitingCount: 0, pieces: props.pieces, taken: props.taken, gear: props.gear, offices: props.offices,
  })));
  t.after(() => mounted.unmount());
  const at = new THREE.Vector3();
  const matrix = new THREE.Matrix4();
  return {
    /** How many usual things stand right here. */
    usual: (x: number, z: number, y = 0) => {
      let n = 0;
      mounted.scene.traverse(o => {
        const mesh = o as THREE.InstancedMesh;
        if (!mesh.isInstancedMesh) return;
        for (let i = 0; i < mesh.count; i++) {
          mesh.getMatrixAt(i, matrix);
          at.setFromMatrixPosition(matrix);
          if (Math.hypot(at.x - x, at.y - y, at.z - z) < 0.02) n++;
        }
      });
      return n;
    },
    /** Whether a member's own thing is drawn: the corners of it, there. */
    own: (shape: GearShape, where: THREE.Matrix4) => {
      const want = leanGeometry(gearGeometry(shape)).applyMatrix4(where).getAttribute('position');
      let found = false;
      mounted.scene.traverse(o => {
        const p = (o as THREE.Mesh).geometry?.getAttribute('position');
        if (found || !p || p.count < want.count) return;
        for (let from = 0; from + want.count <= p.count && !found; from++) {
          let same = true;
          for (let i = 0; i < want.count && same; i++) same = Math.abs(p.getX(from + i) - want.getX(i)) + Math.abs(p.getY(from + i) - want.getY(i)) + Math.abs(p.getZ(from + i) - want.getZ(i)) < 1e-4;
          found = same;
        }
      });
      return found;
    },
  };
}

const wears = (agentId: string, equipment: Record<string, string>): Record<string, WorldMemberProfile> => ({
  [agentId]: {
    agentId, displayName: agentId, equipment: Object.fromEntries(Object.entries(equipment).map(([slot, assetKey]) => [slot, { ownedId: 'own-' + slot, itemId: 'gear.' + slot, assetKey }])),
  } as unknown as WorldMemberProfile,
});
const BOUGHT = { chair: 'chair.gaming.red', monitor: 'monitor.triple.black', deskset: 'deskset.standing.white' };

test('the chair, the screens and the desk a member bought are drawn at their desk, and the usual chair is not', async t => {
  const v = await openView(t, { members: wears('claude', BOUGHT) });
  const props = v.canvas();
  const desk = props.desks.find(d => d.memberId === 'claude')!;
  const frame = placeMatrix(desk.x, 0, desk.z, Math.PI);
  const seat = frame.clone().multiply(placeMatrix(0, 0, desk.occupied ? -0.5 : -0.34));
  const spot = new THREE.Vector3().setFromMatrixPosition(seat);
  const r = await room(t, props);
  assert.ok(r.own('chair-gaming', seat), 'the chair');
  assert.ok(r.own('monitor-triple', frame), 'the screens');
  assert.ok(r.own('desk-standing', frame), 'the desk');
  assert.equal(r.usual(spot.x, spot.z), 0, 'no usual chair in it');
  const plain = await room(t, { ...props, gear: undefined });
  assert.ok(plain.usual(spot.x, spot.z) > 0, 'without it the usual chair is there');
  assert.ok(!plain.own('chair-gaming', seat));
});

test('a member in a wheelchair has no chair at their desk, whatever they bought; the screens and the desk are theirs', async t => {
  const members = wears('claude', BOUGHT);
  const v = await openView(t, { members: { claude: { ...members.claude, aid: 'wheelchair-blue' } } });
  const props = v.canvas();
  const desk = props.desks.find(d => d.memberId === 'claude')!;
  const frame = placeMatrix(desk.x, 0, desk.z, Math.PI);
  const seat = frame.clone().multiply(placeMatrix(0, 0, desk.occupied ? -0.5 : -0.34));
  const spot = new THREE.Vector3().setFromMatrixPosition(seat);
  const r = await room(t, props);
  assert.ok(!r.own('chair-gaming', seat), 'their own chair');
  assert.equal(r.usual(spot.x, spot.z), 0, 'the usual chair');
  assert.ok(r.own('monitor-triple', frame) && r.own('desk-standing', frame));
  // No small gesture gets them up, and only them.
  assert.deepEqual(props.people.filter(p => p.seatFixed).map(p => p.id), ['claude']);
});

test('who changes clothes comes to the mirror; among the chairs, screens and desks they stay where these stand', async t => {
  const v = await openView(t);
  assert.equal(v.canvas().shownId, null);
  await v.click('office3d-wardrobe-btn');
  const member = v.find('wardrobe-panel')!.getAttribute('data-member');
  await v.click('wardrobe-tab-top');
  assert.equal(v.canvas().shownId, member);
  for (const place of ['chair', 'monitor', 'deskset']) {
    await v.click('wardrobe-tab-' + place);
    assert.equal(v.canvas().shownId, null, place);
  }
  await v.click('wardrobe-tab-head');
  assert.equal(v.canvas().shownId, member);
  await v.click('office3d-wardrobe-btn');
  assert.equal(v.canvas().shownId, null, 'back once it is closed');
});

test('in an executive office the chair and the screen it came with go away for the member\'s own, each for its own kind only', async t => {
  const v = await openView(t, { level: 6 });
  const { plan } = v.canvas();
  const dressing = dressRoomShared(plan);
  const offices = new Map([['claude', 0]]);
  const chair = dressing.items.find(i => i.kind === 'chair' && i.office === 0)!;
  const execDesks = dressing.items.filter(i => i.kind === 'execDesk');
  const screen = dressing.pieces.find(p => p.id === `wing:execDesk:${execDesks.findIndex(i => i.office === 0)}`)!;
  const stands = async (gear: DeskGear) => {
    const r = await room(t, { ...v.canvas(), offices, gear: new Map([['claude', gear]]) });
    return { chair: r.usual(chair.x, chair.z) > 0, screen: r.usual(screen.at.x, screen.at.z, screen.at.y) > 0 };
  };
  assert.deepEqual(await stands({}), { chair: true, screen: true });
  assert.deepEqual(await stands({ chair: 'chair-gaming' }), { chair: false, screen: true });
  assert.deepEqual(await stands({ monitor: 'monitor-triple' }), { chair: true, screen: false });
  // Whoever has nothing of their own next door keeps the chair and the screen there.
  const next = { chair: dressing.items.find(i => i.kind === 'chair' && i.office === 1)!, screen: dressing.pieces.find(p => p.id === `wing:execDesk:${execDesks.findIndex(i => i.office === 1)}`)! };
  const r = await room(t, { ...v.canvas(), offices, gear: new Map([['claude', { chair: 'chair-gaming', monitor: 'monitor-triple' }]]) });
  assert.ok(r.usual(next.chair.x, next.chair.z) > 0, 'the chair of the other office');
  assert.ok(r.usual(next.screen.at.x, next.screen.at.z, next.screen.at.y) > 0, 'the screen of the other office');
});

test('who sits in an executive office has what they bought drawn in there: the view hands on whose office is which', async t => {
  setOrgAdapter(createHttpOrgAdapter(createFakeOrg({ mode: 'demo' }).fetch, true));
  t.after(() => { setOrgAdapter(null); useOrgStore.getState().reset(); });
  const v = await openView(t, { level: 6, members: wears('claude', BOUGHT) });
  const props = v.canvas();
  const { plan } = props;
  // In an office of their own: at none of the desks in the hall.
  assert.equal(props.desks.find(d => d.memberId === 'claude'), undefined);
  const r = await room(t, props);
  const drawn = [0, 1].filter(office => {
    const [place] = gearInOffices(plan, dressRoomShared(plan), new Map([['claude', office]]), props.gear);
    return r.own('chair-gaming', place.chair) && r.own('desk-standing', place.desk) && r.own('monitor-triple', place.desk);
  });
  assert.equal(drawn.length, 1, `the chair, the desk and the screens, in one office: ${drawn}`);
});

test('what resting people get up for goes by their aids: a wheelchair stays off the treadmill and the hanging chair and out of the pod, a cane off the first two', async t => {
  t.after(() => { delete window.__AO_OFFICE3D_IDLE_CLOCK__; delete window.__AO_OFFICE3D_CLOCK__; delete window.__AO_OFFICE3D_FACILITIES__; });
  // Lunch time, when the pods are in use; the clock of the page is the test's own.
  Object.assign(window, { __AO_OFFICE3D_FACILITIES__: true, __AO_OFFICE3D_CLOCK__: 750, __AO_OFFICE3D_TEAM__: 20 });
  // The small page asks for reduced motion, and then nobody gets up at all.
  const { matchMedia } = window;
  Object.assign(window, { matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }) });
  t.after(() => { Object.assign(window, { matchMedia, __AO_OFFICE3D_TEAM__: 8 }); });
  const everybody = (aid: MemberAid): Record<string, WorldMemberProfile> => Object.fromEntries(demoTeam(20).map(({ id }) => [id, { agentId: id, displayName: id, equipment: {}, aid } as unknown as WorldMemberProfile]));
  /** Who is on their way to, or at, something of this kind at this moment. */
  const uses = async (at: number, members: Record<string, WorldMemberProfile>) => {
    window.__AO_OFFICE3D_IDLE_CLOCK__ = at;
    const v = await openView(t, { level: 6, members });
    const { people, plan } = v.canvas();
    await v.close();
    return new Set((['nap', 'run', 'swing'] as const).filter(use => facilitySpots(plan.facilities, use).some(s => people.some(p => p.spot.x === s.x && p.spot.z === s.z))));
  };
  const found = new Set<string>();
  for (let block = 0; block < 40 && found.size < 3; block++) {
    // The middle of a block of stays: everybody who goes is there.
    const at = (block * 8 + 4) * IDLE_SLOT_MS;
    const free = await uses(at, {});
    if (![...free].some(use => !found.has(use))) continue;
    for (const use of free) found.add(use);
    assert.deepEqual([...await uses(at, everybody('wheelchair-blue'))], [], `block ${block}`);
    assert.deepEqual([...await uses(at, everybody('cane'))].filter(use => use !== 'nap'), [], `block ${block}`);
  }
  assert.ok(found.has('nap') && (found.has('run') || found.has('swing')), `without an aid all of it is used: ${[...found]}`);
});

test('however the camera came to a view, the name tags are in the same places once it rests', async t => {
  window.__AO_OFFICE3D_TEAM__ = 20;
  // The sizes the browser gives a tag, whole, short and as a badge.
  const wide: Record<string, number> = { full: 150, short: 96, minimal: 30 };
  Object.defineProperties(PageElement.prototype, {
    offsetWidth: { configurable: true, get(this: PageElement) { return wide[this.getAttribute('data-size') ?? 'full']; } },
    offsetHeight: { configurable: true, get(this: PageElement) { return this.getAttribute('data-size') === 'full' ? 36 : 28; } },
  });
  t.after(() => {
    window.__AO_OFFICE3D_TEAM__ = 8;
    Reflect.deleteProperty(PageElement.prototype, 'offsetWidth');
    Reflect.deleteProperty(PageElement.prototype, 'offsetHeight');
  });
  const v = await openView(t);
  const ids = v.canvas().people.map(p => p.id);
  assert.equal(ids.length, 20);
  /** The picture `zoom` times as large around a point of it: twenty people close together, their heads in it. */
  const picture = (zoom: number, x: number, y: number) => ids.map((id, i) => {
    const at = { x: 720 + (430 + (i % 5) * 118 + (i % 3) * 9 - x) * zoom, y: 450 + (240 + Math.floor(i / 5) * 92 + (i % 2) * 14 - y) * zoom };
    return { id, ...at, width: 0, height: 0, visible: true, face: headBox(at.x, at.y, 62 * zoom) };
  });
  const HOME = [1, 720, 450] as const;
  const draw = (...view: readonly [number, number, number]) => act(async () => { v.canvas().onAnchors(picture(...view), { width: 1440, height: 900 }); await settle(); });
  const rest = (focus: string) => act(async () => { v.canvas().onCameraReport!({ focus: focus as never, view: '1440x900+58', x: 0, z: 0, distance: 20 }); await settle(); });
  const tags = () => Object.fromEntries(ids.map(id => { const el = document.documentElement.querySelector(`[data-testid="desk-tag"][data-member="${id}"]`)!; return [id, `${el.getAttribute('data-size')} ${String(el.style.transform)}`]; }));
  /** A glide there, and the word that it is over: after its last picture, or with reduced motion before the only one. */
  const go = async (from: readonly [number, number, number], to: readonly [number, number, number], focus: string, reduced: boolean) => {
    if (reduced) await rest(focus);
    else for (let k = 1; k < 8; k++) await draw(from[0] + ((to[0] - from[0]) * k) / 8, from[1] + ((to[1] - from[1]) * k) / 8, from[2] + ((to[2] - from[2]) * k) / 8);
    await draw(...to);
    if (!reduced) await rest(focus);
  };
  await draw(...HOME);
  await rest('home');
  const first = tags();
  assert.ok(new Set(Object.values(first)).size === 20 && Object.values(first).every(p => /translate3d\(-?\d/.test(p)), JSON.stringify(first));
  for (const reduced of [false, true]) for (const [zoom, i] of [[2.4, 0], [2.4, 7], [2.4, 18], [1.6, 12], [0.7, 3]] as const) {
    const { x, y } = picture(...HOME)[i];
    const near = [zoom, x, y] as const;
    await go(HOME, near, 'person', reduced);
    assert.notDeepEqual(tags(), first);
    await go(near, HOME, 'home', reduced);
    assert.deepEqual(tags(), first, `back from ${ids[i]} at ${zoom}, ${reduced ? 'at once' : 'gliding'}`);
  }
});

test('while the kernel cannot be reached nobody in the picture is really there: they do not keep it going (logic/alive.ts)', async t => {
  const { useOfficeStore } = await import('../../src/store/useOfficeStore.ts');
  const before = useOfficeStore.getState();
  delete window.__AO_OFFICE3D_TEAM__;
  t.after(() => {
    window.__AO_OFFICE3D_TEAM__ = 8;
    useOfficeStore.setState({ agents: before.agents, wsStatus: before.wsStatus });
  });
  const agents = ['claude', 'codex', 'gemini'].map(id => ({ id, name: id, displayName: id, kind: id, installed: true, status: 'IDLE' }));
  useOfficeStore.setState({ agents: agents as never, wsStatus: 'connected' });
  const v = await openView(t);
  const away = () => v.canvas().people.map(p => p.away ?? false);
  assert.deepEqual(away(), [false, false, false]);
  await act(async () => { useOfficeStore.setState({ wsStatus: 'disconnected' }); await settle(); });
  assert.deepEqual(away(), [true, true, true]);
  await act(async () => { useOfficeStore.setState({ wsStatus: 'connected' }); await settle(); });
  assert.deepEqual(away(), [false, false, false]);
});

test('when quality is locked by __AO_OFFICE3D_QUALITY__, automatic lower/raise/software callbacks leave it alone', async t => {
  const { BENCH_CHANGE_EVENT } = await import('../../src/office3d/logic/demoTeam.ts');
  window.__AO_OFFICE3D_QUALITY__ = 0;
  t.after(() => { delete window.__AO_OFFICE3D_QUALITY__; });
  const v = await openView(t);
  assert.equal(v.canvas().quality.level, 0);
  await act(async () => {
    v.canvas().onRenderer({ software: true });
    v.canvas().onFrameTiming(100);
    v.canvas().onTooDear();
    await settle();
  });
  assert.equal(v.canvas().quality.level, 0, 'locked at 0: software, slow frames and onTooDear must not lower it');
  await act(async () => {
    window.__AO_OFFICE3D_QUALITY__ = 2;
    window.dispatchEvent(new PageEvent(BENCH_CHANGE_EVENT));
    await settle();
  });
  assert.equal(v.canvas().quality.level, 2, 'BENCH_CHANGE_EVENT switches the locked level');
  await act(async () => {
    v.canvas().onCheap();
    v.canvas().onTooDear();
    v.canvas().onFrameTiming(100);
    await settle();
  });
  assert.equal(v.canvas().quality.level, 2, 'locked at 2: onCheap, onTooDear and slow frames must not move it');
});
