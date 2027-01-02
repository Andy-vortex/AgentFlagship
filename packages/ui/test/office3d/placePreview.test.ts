// Block SW-H: 「看看摆哪」 in the shop. The real components/world/ShopPanel.tsx in the real Office3DView.tsx on the small page of
// fixtures/miniPage.ts, with the world of world/fixture.ts answering: what is drawn, where the camera goes and comes back to,
// and that looking sends nothing to anybody. Only the canvas is a stand-in; it keeps what it was given.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import test, { type TestContext } from 'node:test';
import { act, createElement } from 'react';
import * as THREE from 'three';
import type { WorldCatalog, WorldMemberProfile } from '@agent-office/shared';
import { MAX_FURNITURE_PLACEMENTS } from '@agent-office/shared/world';
import { mountScene } from '../fixtures/mountScene.ts';
import { PageElement, PageEvent, User, openMiniPage, settle } from '../fixtures/miniPage.ts';
import { companyFurniture, freePlaceFor } from '../../src/office3d/logic/companyFurniture.ts';
import { blockedCells } from '../../src/office3d/logic/furnitureGrid.ts';
import { demoTeam } from '../../src/office3d/logic/demoTeam.ts';
import { MARKER_MODELS } from '../../src/office3d/logic/furniture.ts';
import { memberZoneOf } from '../../src/office3d/logic/members.ts';
import { createOfficePlanner } from '../../src/office3d/logic/officePlan.ts';
import { roomForWheels } from '../../src/office3d/logic/wheelRoom.ts';
import { placeFinder, placeSpot } from '../../src/office3d/logic/placePreview.ts';
import { leanGeometry } from '../../src/office3d/scene/leanMesh.ts';
import { madeGeometry } from '../../src/office3d/scene/madeFurniture.ts';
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
const { ShopItemRow } = await import('../../src/components/world/ShopItemRow.tsx');
const { useShopEntry } = await import('../../src/components/world/shopEntry.ts');
const { useOfficeStore } = await import('../../src/store/useOfficeStore.ts');
const { useWorldStore } = await import('../../src/world/store.ts');
const { createHttpWorldAdapter, setWorldAdapter } = await import('../../src/world/api.ts');
const { createFixtureWorld } = await import('../../src/world/fixture.ts');
const { apiClient } = await import('../../src/api/client.ts');
/** What is written beside the world: the 3D settings, where an older version kept placements. */
const saved: unknown[] = [];
const settings = { config: { items: [], lightingMode: 'auto' } } as unknown as Awaited<ReturnType<typeof apiClient.getOffice3DDiyConfig>>;
Object.assign(apiClient, { getOffice3DDiyConfig: async () => settings, saveOffice3DDiyConfig: async (config: unknown) => { saved.push(config); return settings; } });
const { CameraRig } = await import('../../src/office3d/scene/CameraRig.tsx');
const { SceneContext, SceneRuntime } = await import('../../src/office3d/scene/sceneContext.ts');

const CATALOG = JSON.parse(readFileSync(new URL('../../../../crates/kernel/assets/world-catalog.json', import.meta.url), 'utf8')) as WorldCatalog;
for (const item of CATALOG.items) delete item.availability;
const SHELF = CATALOG.items.filter(i => i.category === 'furniture');
const PLANT = 'furniture.plant-small';
const byId = (id: string) => CATALOG.items.find(i => i.id === id)!;
const user = new User();
const MARKS = new Set<string>(Object.values(MARKER_MODELS));

/** The 3D view with the shop open on its furniture, a treasury full of coins and `more.bought` pieces, `more.out` of them put out. */
async function openShop(t: TestContext, more: { width?: number; level?: number; reading?: boolean } = {}) {
  width = more.width ?? 1440;
  window.__AO_OFFICE3D_LEVEL__ = more.level ?? 3;
  const fx = createFixtureWorld({ catalog: CATALOG, agents: ['claude', 'codex'], now: () => 1000 });
  for (let i = 0; i < 60; i++) fx.paySalaries('r' + i, [{ taskId: 't' + i, agentId: 'claude', baseTier: 3 }]);
  setWorldAdapter({ ...createHttpWorldAdapter(fx.fetch), subscribe: fx.subscribe });
  useWorldStore.getState().reset();
  await useWorldStore.getState().load();
  await useWorldStore.getState().loadCatalog();
  useOfficeStore.setState({ wsStatus: 'connected' });
  const container = document.createElement('div');
  document.body.appendChild(container);
  const root = createRoot(container as unknown as Element);
  let gone = false;
  const unmount = async () => { if (!gone) { gone = true; await act(async () => { root.unmount(); await settle(); }); } };
  t.after(async () => {
    await unmount();
    document.body.removeChild(container);
    useWorldStore.getState().reset();
    setWorldAdapter(null);
    useShopEntry.setState({ shopOpen: false, wide: false, tab: 'apparel' });
  });
  await act(async () => { root.render(createElement(Office3DView)); await settle(); await settle(); });
  const find = (selector: string) => container.querySelector(selector.startsWith('[') ? selector : `[data-testid="${selector}"]`);
  const must = (selector: string) => { const at = find(selector); assert.ok(at, selector); return at; };
  const view = {
    fx, find, must, unmount,
    canvas: () => { assert.ok(given); return given; },
    click: (selector: string, nth = 1) => act(async () => { await user.mouse(must(selector), nth); }),
    act: (what: () => Promise<void> | void) => act(async () => { await what(); await settle(); }),
    /** What the rig says when it has done what it was asked. */
    arrives: (focus: 'home' | 'free' | 'lounge' | 'desks' | 'person') => act(async () => { given!.onCameraReport?.({ focus, x: 0, z: 0, distance: 5, view: 'v' }); await settle(); }),
    /** 看看摆哪 / 不看了 of an item. */
    look: async (id: string) => {
      if (!find(`[data-item-id="${id}"]`)) await act(async () => { await user.write(must('shop-search'), byId(id).name); await settle(); });
      await act(async () => { await user.mouse(tryOf(id)); await settle(); });
    },
    button: (id: string) => tryOf(id),
    ghost: () => view.canvas().pieces.filter(p => /^(preview:|grid:preview)/.test(p.id)),
    writes: () => [...fx.requests.filter(r => r.method !== 'GET').map(r => `${r.method} ${r.path}`), ...saved.map(() => '3D settings')],
  };
  function tryOf(id: string) {
    const at = must(`[data-item-id="${id}"]`).querySelector('[data-testid="shop-try"]');
    assert.ok(at, `no 看看摆哪 on ${id}`);
    return at;
  }
  await view.click('office3d-shop-btn');
  await view.click('shop-tab-furniture');
  if (!more.reading) assert.equal(view.button(PLANT).getAttribute('aria-disabled'), null, view.button(PLANT).getAttribute('title')!);
  fx.requests.length = 0;
  saved.length = 0;
  return view;
}

/** Where 「摆上」 would put it in the room as it is. */
function wouldStand(id: string, v: { canvas: () => OfficeCanvasProps }) {
  const { inventory, catalog, layout } = useWorldStore.getState();
  const { plan } = v.canvas();
  const placements = layout!.placements.map(p => ({ ownedId: p.ownedId, col: p.col, row: p.row, turns: p.rotation / 90 }));
  return placeSpot(byId(id), companyFurniture(inventory, catalog, placements, plan), plan, blockedCells(plan));
}

test('looking draws the piece and its marks where 「摆上」 would put it, says where, and moves the camera there; nothing is sent', async t => {
  const v = await openShop(t);
  // One of them is in the store room already: it stays there.
  await v.act(async () => { assert.ok((await useWorldStore.getState().purchase(PLANT, { kind: 'treasury' })).ok); });
  v.fx.requests.length = 0;
  const before = v.canvas();
  const spot = wouldStand(PLANT, v);
  assert.ok(spot && spot !== 'full');
  await v.look(PLANT);
  const now = v.canvas();
  assert.deepEqual(now.pieces.slice(0, before.pieces.length), before.pieces, 'what stands there stays');
  assert.deepEqual(now.pieces.slice(before.pieces.length), spot.pieces);
  assert.deepEqual(now.cameraCommand?.move, { kind: 'zone', zone: 'lounge', focus: 'free', bounds: spot.bounds });
  const said = v.must('shop-trying').textContent;
  assert.ok(said.includes(spot.where) && said.includes('不会购买') && said.includes('不会保存'), said);
  assert.match(v.must('shop-looking').textContent, /正在看「.+」摆哪不看了/);
  assert.equal(v.button(PLANT).getAttribute('aria-pressed'), 'true');
  assert.deepEqual(v.writes(), []);
  assert.deepEqual(useWorldStore.getState().layout?.placements, []);
  assert.deepEqual(useWorldStore.getState().layoutSave.changes, []);
  assert.equal(useWorldStore.getState().inventory.filter(o => o.itemId === PLANT).length, 1);
});

test('no key, held or not, and no burst of clicks buys while a place is looked at, wherever the focus went by itself', async t => {
  const v = await openShop(t);
  const coins = useWorldStore.getState().balances.treasury;
  assert.ok(coins > byId(PLANT).price, 'there is enough to buy it');
  await v.look(PLANT);
  assert.ok(v.ghost().length > 0);
  for (const key of ['Enter', ' ']) {
    for (const says of [true, false]) await v.act(async () => { await user.down(key); await user.keep(key, says); await user.up(key); });
    for (let i = 0; i < 4; i++) await v.act(() => user.tap(key));
    assert.deepEqual(v.writes(), [], JSON.stringify(key));
    if (!v.find('shop-trying')) await v.look(PLANT);
  }
  // On the item itself Enter asks, as it does without looking: a question with the focus on 取消, and again no purchase.
  await v.act(async () => { v.must(`[data-testid="shop-item"][data-item-id="${PLANT}"]`).focus(); await user.down('Enter'); await user.keep('Enter', true); await user.up('Enter'); });
  assert.equal(document.activeElement.getAttribute('data-testid'), 'shop-confirm-cancel');
  await v.act(() => user.tap('Enter'));
  assert.deepEqual(v.writes(), []);
  // Two and three clicks on the button.
  for (const times of [2, 3]) await v.act(async () => { for (let nth = 1; nth <= times; nth++) await user.mouse(v.button(PLANT), nth); });
  assert.deepEqual(v.writes(), []);
  assert.equal(useWorldStore.getState().balances.treasury, coins);
});

for (const [way, leave] of [
  ['不看了 at the foot', (v) => v.click('shop-looking-stop')],
  ['the button again', (v) => v.look(PLANT)],
  ['another tab', (v) => v.click('shop-tab-decor')],
  ['closing the shop', (v) => v.click('office3d-shop-btn')],
  ['the connection lost', (v) => v.act(() => { useOfficeStore.setState({ wsStatus: 'disconnected' }); })],
] as Array<[string, (v: Awaited<ReturnType<typeof openShop>>) => Promise<unknown>]>) {
  test(`after ${way} the room and the camera are as before: the usual view, or the zone it showed`, async t => {
    const v = await openShop(t);
    const before = v.canvas().pieces;
    const reset = v.canvas().resetToken;
    await v.look(PLANT);
    assert.ok(v.ghost().length > 0);
    await v.arrives('free');
    await leave(v);
    assert.deepEqual(v.canvas().pieces, before);
    assert.equal(v.canvas().resetToken, reset + 1, 'home');
    assert.deepEqual(v.writes(), []);
    // From a zone, where it is not even there yet when the shop asks.
    await v.act(() => { useOfficeStore.setState({ wsStatus: 'connected' }); });
    if (!v.find('shop-panel')) await v.click('office3d-shop-btn');
    if (!v.find(`[data-item-id="${PLANT}"]`)) await v.click('shop-tab-furniture');
    await v.click('office3d-zone-desks');
    const zone = v.canvas().cameraCommand!.move;
    await v.look(PLANT);
    assert.notDeepEqual(v.canvas().cameraCommand!.move, zone);
    await leave(v);
    assert.deepEqual(v.canvas().cameraCommand!.move, zone);
    assert.equal(v.canvas().resetToken, reset + 1);
    assert.deepEqual(v.canvas().pieces, before);
  });
}

test('from one piece to the next the way back stays the first one', async t => {
  const v = await openShop(t);
  await v.click('office3d-zone-desks');
  await v.arrives('desks');
  const zone = v.canvas().cameraCommand!.move;
  const [a, b] = SHELF.filter(i => v.find(`[data-item-id="${i.id}"]`));
  await v.look(a.id);
  await v.arrives('free');
  await v.look(b.id);
  assert.equal(v.must('office3d').getAttribute('data-placing'), b.id);
  assert.equal(v.ghost().filter(p => p.id === 'preview:arrow').length, 1, 'one at a time');
  await v.arrives('free');
  await v.click('shop-looking-stop');
  assert.deepEqual(v.canvas().cameraCommand!.move, zone);
});

test('a camera the user took meanwhile stays where it is: by hand, by a key, by a button; a click on the picture takes nothing', async t => {
  const v = await openShop(t);
  const canvas = document.createElement('canvas');
  v.must('office3d').appendChild(canvas);
  const hand = (type: string, more: object) => v.act(() => { canvas.dispatchEvent(new PageEvent(type, more)); });
  const ways: Array<[string, () => Promise<unknown>, boolean]> = [
    ['a click', async () => { await hand('pointerdown', { buttons: 1 }); await hand('pointerup', { buttons: 0 }); await hand('pointermove', { buttons: 0 }); }, true],
    ['a drag', () => hand('pointermove', { buttons: 1 }), false],
    ['the wheel', () => hand('wheel', { deltaY: 100 }), false],
    ['another zone', () => v.click('office3d-zone-board'), false],
    ['the usual view', () => v.click('office3d-reset-view'), false],
  ];
  for (const [name, take, back] of ways) {
    await v.click('office3d-reset-view');
    await v.arrives('home');
    await v.look(PLANT);
    await v.arrives('free');
    await take();
    const { resetToken, cameraCommand } = v.canvas();
    await v.click('shop-looking-stop');
    assert.equal(v.canvas().resetToken - resetToken, back ? 1 : 0, name);
    assert.equal(v.canvas().cameraCommand, cameraCommand, name);
    assert.deepEqual(v.ghost(), [], name);
  }
});

test('a card opened over it keeps the camera: nobody is sent home while somebody is looked at', async t => {
  const v = await openShop(t);
  await v.look(PLANT);
  const { resetToken, cameraCommand } = v.canvas();
  await v.act(() => { v.canvas().onPick('claude'); });
  assert.ok(!v.find('shop-panel'));
  assert.deepEqual(v.ghost(), []);
  assert.equal(v.canvas().selectedId, 'claude');
  assert.equal(v.canvas().resetToken, resetToken);
  assert.equal(v.canvas().cameraCommand, cameraCommand);
});

test('bought and put out, it stands exactly where it was shown', async t => {
  const v = await openShop(t, { level: 0 });
  await v.look(PLANT);
  const shown = v.ghost().find(p => p.id === 'grid:preview')!;
  await v.click('shop-looking-stop');
  let ownedId = '';
  await v.act(async () => {
    const bought = await useWorldStore.getState().purchase(PLANT, { kind: 'treasury' });
    assert.ok(bought.ok);
    ownedId = bought.response.owned.id;
  });
  await v.click('office3d-arrange-btn');
  const add = v.must('office3d-arrange-grid').querySelectorAll('button').find(b => b.textContent === '摆上');
  assert.ok(add);
  await v.act(() => user.mouse(add));
  assert.deepEqual(useWorldStore.getState().layoutSave.refused, []);
  const stands = v.canvas().pieces.find(p => p.id === 'grid:' + ownedId)!;
  assert.deepEqual([stands.model, stands.at], [shown.model, shown.at]);
});

/** Buys one of them and leaves it in the store room; its id. */
async function store(v: Awaited<ReturnType<typeof openShop>>, id: string) {
  let owned = '';
  await v.act(async () => {
    const bought = await useWorldStore.getState().purchase(id, { kind: 'treasury' });
    assert.ok(bought.ok);
    owned = bought.response.owned.id;
  });
  return owned;
}
type Owned = ReturnType<typeof useWorldStore.getState>['inventory'][number];
/** Furniture on every free cell of the room, as if it had been put out long ago; gives back how it was. */
async function fillRoom(v: Awaited<ReturnType<typeof openShop>>) {
  const { inventory, layout, catalog } = useWorldStore.getState();
  const { plan } = v.canvas();
  const blocked = blockedCells(plan);
  const like = inventory.find(o => o.itemId === PLANT)!;
  const more: Owned[] = [];
  const placements = [...layout!.placements];
  const small = SHELF.find(i => i.id !== PLANT && i.footprint!.w * i.footprint!.d === 1)!.id;
  for (const id of ['furniture.round-table', small]) for (;;) {
    const rows = companyFurniture([...inventory, ...more], catalog, placements.map(p => ({ ownedId: p.ownedId, col: p.col, row: p.row, turns: p.rotation / 90 })), plan);
    const at = freePlaceFor(plan, blocked, rows, 'next', byId(id).footprint!);
    if (!at) break;
    assert.ok(placements.length < MAX_FURNITURE_PLACEMENTS, 'a place is free for ever');
    const ownedId = 'fill' + more.length;
    more.push({ ...like, id: ownedId, itemId: id });
    placements.push({ ...layout!.placements[0], ownedId, col: at.col, row: at.row, rotation: ((at.turns % 4) * 90) as 0 });
  }
  assert.ok(placements.length < MAX_FURNITURE_PLACEMENTS, `full before there are too many: ${placements.length}`);
  await v.act(() => { useWorldStore.setState({ inventory: [...inventory, ...more], layout: { ...layout!, placements } }); });
  return () => v.act(() => { useWorldStore.setState({ inventory, layout }); });
}
const cellsAt = (at: { x: number; z: number }) => `${at.x.toFixed(3)},${at.z.toFixed(3)}`;

test('a piece in the store room stays there when the look ends, whichever way', async t => {
  for (const leave of ['shop-looking-stop', 'office3d-shop-btn', 'shop-tab-decor']) {
    const v = await openShop(t);
    const owned = await store(v, PLANT);
    v.fx.requests.length = 0;
    await v.look(PLANT);
    assert.ok(v.ghost().length > 0);
    await v.click(leave);
    await v.act(() => settle());
    assert.deepEqual(v.ghost(), []);
    assert.deepEqual(v.writes(), [], leave);
    const { layout, layoutSave, inventory } = useWorldStore.getState();
    assert.deepEqual([layout?.placements, layoutSave.changes], [[], []], leave);
    assert.ok(inventory.some(o => o.id === owned) && !v.canvas().pieces.some(p => p.id === 'grid:' + owned));
    await v.unmount();
  }
});

test('what stands there already is walked round, by the look and by 「摆上」, and the look moves on when its place is taken', async t => {
  const v = await openShop(t, { level: 0 });
  const [first, second] = [await store(v, PLANT), await store(v, PLANT)];
  await v.look(PLANT);
  const free = v.ghost().find(p => p.id === 'grid:preview')!.at;
  const at = freePlaceFor(v.canvas().plan, blockedCells(v.canvas().plan), [], 'x', { w: 1, d: 1 })!;
  // Put where it is being shown: the look goes to the next free place.
  await v.act(async () => { await useWorldStore.getState().placeFurniture(first, { col: at.col, row: at.row, rotation: 0 }); });
  assert.equal(cellsAt(v.canvas().pieces.find(p => p.id === 'grid:' + first)!.at), cellsAt(free));
  const shown = v.ghost().find(p => p.id === 'grid:preview')!.at;
  assert.notEqual(cellsAt(shown), cellsAt(free), 'not on top of what stands there');
  await v.click('shop-looking-stop');
  await v.click('office3d-arrange-btn');
  const add = v.must('office3d-arrange-grid').querySelectorAll('button').find(b => b.textContent === '摆上')!;
  await v.act(() => user.mouse(add));
  assert.equal(cellsAt(v.canvas().pieces.find(p => p.id === 'grid:' + second)!.at), cellsAt(shown));
});

test('no room for it: the row itself says so, in words with a sign, and a look whose place is gone does not come back', async t => {
  const v = await openShop(t, { level: 0 });
  await store(v, PLANT);
  await v.act(async () => { await useWorldStore.getState().placeFurniture(useWorldStore.getState().inventory[0].id, { col: 0, row: 0, rotation: 0 }); });
  const row = () => v.must(`[data-testid="shop-item"][data-item-id="${PLANT}"]`);
  const why = () => row().querySelector('[data-testid="shop-item-why"]');
  assert.equal(why(), null, 'nothing to say while there is room');
  assert.equal(v.button(PLANT).getAttribute('aria-describedby'), null);
  await v.look(PLANT);
  assert.ok(v.ghost().length > 0);
  const empty = await fillRoom(v);
  assert.deepEqual(v.ghost(), []);
  assert.equal(why()?.textContent, '办公室里没有空地方放小盆栽了，先收起别的家具');
  assert.ok(why()!.querySelector('svg'));
  assert.equal(v.button(PLANT).getAttribute('aria-disabled'), 'true');
  assert.equal(v.button(PLANT).getAttribute('aria-describedby'), why()!.getAttribute('id'));
  await empty();
  assert.equal(why(), null);
  assert.deepEqual(v.ghost(), [], 'only when asked again');
  assert.ok(!v.find('shop-looking'));
});

test('as many pieces out as there may be, or a layout not read yet: said, and nothing shown', async t => {
  const v = await openShop(t);
  const { layout } = useWorldStore.getState();
  const said = () => v.must(`[data-testid="shop-item"][data-item-id="${PLANT}"]`).querySelector('[data-testid="shop-item-why"]')?.textContent;
  const out = (n: number) => v.act(() => { useWorldStore.setState({ layout: { ...layout!, placements: Array.from({ length: n }, (_, i) => ({ ownedId: 'gone' + i, col: 0, row: 0, rotation: 0 as const })) as NonNullable<typeof layout>['placements'] } }); });
  await out(MAX_FURNITURE_PLACEMENTS - 1);
  assert.equal(said(), undefined);
  await out(MAX_FURNITURE_PLACEMENTS);
  assert.match(said()!, new RegExp(`最多摆 ${MAX_FURNITURE_PLACEMENTS} 件`));
  await v.look(PLANT);
  assert.deepEqual(v.ghost(), []);
  await v.unmount();
  const read = apiClient.getOffice3DDiyConfig;
  t.after(() => { Object.assign(apiClient, { getOffice3DDiyConfig: read }); });
  let arrive: (v: typeof settings) => void = () => {};
  Object.assign(apiClient, { getOffice3DDiyConfig: () => new Promise(done => { arrive = done; }) });
  const w = await openShop(t, { reading: true });
  assert.equal(w.must(`[data-testid="shop-item"][data-item-id="${PLANT}"]`).querySelector('[data-testid="shop-item-why"]')?.textContent, '布置还没读到，读到后再看');
  await w.look(PLANT);
  assert.deepEqual(w.ghost(), []);
  await w.act(async () => { arrive(settings); await settle(); });
  assert.equal(w.button(PLANT).getAttribute('aria-disabled'), null);
});

test('looking makes the spread shop narrow again, so that the place is in the picture', async t => {
  const v = await openShop(t, { width: 1000 });
  await v.act(() => { useShopEntry.setState({ wide: true }); });
  const cols = () => v.must('[data-cols]').getAttribute('data-cols');
  assert.notEqual(cols(), '1');
  await v.look(PLANT);
  assert.equal(cols(), '1');
  await v.click('shop-looking-stop');
  assert.notEqual(cols(), '1');
});

test('nothing to look at: a piece there is only one of and the company has, and an office whose picture is gone', async t => {
  const v = await openShop(t);
  const once = SHELF.find(i => !i.stackable && !i.reward && !i.requires && i.price < useWorldStore.getState().balances.treasury)!;
  await v.act(async () => { await user.write(v.must('shop-search'), once.name); await settle(); });
  assert.ok(v.button(once.id));
  await store(v, once.id);
  assert.ok(!v.must(`[data-testid="shop-item"][data-item-id="${once.id}"]`).querySelector('[data-testid="shop-try"]'));
  await v.act(async () => { await user.write(v.must('shop-search'), byId(PLANT).name); await settle(); });
  assert.ok(v.button(PLANT));
  await v.act(() => { v.canvas().onContextLost(); });
  assert.ok(!v.must(`[data-testid="shop-item"][data-item-id="${PLANT}"]`).querySelector('[data-testid="shop-try"]'));
});

test('a button that is off does nothing itself, and the look leaves nothing in the browser', async t => {
  const box = document.createElement('div');
  document.body.appendChild(box);
  const root = createRoot(box as unknown as Element);
  t.after(async () => { await act(async () => { root.unmount(); await settle(); }); document.body.removeChild(box); });
  let pressed = 0;
  const none = () => {};
  const row = (blocked: string | null) => act(async () => {
    root.render(createElement(ShopItemRow, {
      item: byId(PLANT), index: 0, current: true, tile: false, status: { kind: 'buyable' }, currency: 'coin', flow: null, inFlight: false, onBuy: none, onConfirm: none, onCancel: none,
      preview: { label: '看看摆哪', on: false, note: '', blocked, tell: true, toggle: () => { pressed++; } },
    }));
    await settle();
  });
  const press = () => act(async () => { await user.mouse(box.querySelector('[data-testid="shop-try"]')!); });
  await row('没有地方');
  await press();
  assert.equal(pressed, 0);
  await row(null);
  await press();
  assert.equal(pressed, 1);

  const kept: string[] = [];
  const had = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  const had2 = Object.getOwnPropertyDescriptor(window, 'localStorage');
  const spy = { getItem: () => null, removeItem: none, setItem: (key: string) => { kept.push(key); } };
  for (const on of [globalThis, window]) Object.defineProperty(on, 'localStorage', { value: spy, configurable: true, writable: true });
  t.after(() => { for (const [on, was] of [[globalThis, had], [window, had2]] as const) if (was) Object.defineProperty(on, 'localStorage', was); else Reflect.deleteProperty(on, 'localStorage'); });
  const v = await openShop(t);
  kept.length = 0;
  await v.look(PLANT);
  assert.ok(v.ghost().length > 0);
  await v.click('shop-looking-stop');
  assert.deepEqual(kept, []);
});

test('no place, no connection, no layout: the button says why and does nothing', async t => {
  const v = await openShop(t);
  await v.act(() => { useOfficeStore.setState({ wsStatus: 'disconnected' }); });
  const off = async (why: RegExp) => {
    assert.equal(v.button(PLANT).getAttribute('aria-disabled'), 'true');
    assert.match(v.button(PLANT).getAttribute('title')!, why);
    const command = v.canvas().cameraCommand;
    await v.look(PLANT);
    assert.deepEqual(v.ghost(), []);
    assert.equal(v.canvas().cameraCommand, command);
  };
  await off(/断开/);
  await v.act(() => { useOfficeStore.setState({ wsStatus: 'connected' }); useWorldStore.setState({ layout: null }); });
  await off(/版本太旧/);
});

test('in a room without a free place nothing is shown, and every piece of the catalog has its place in an empty one', () => {
  const plan = createOfficePlanner(memberZoneOf)({ level: 3 }, [], new Map()).plan;
  const find = placeFinder([], plan);
  assert.equal(placeSpot(byId(PLANT), [], plan, new Uint8Array(plan.gridCols * plan.gridRows).fill(1)), 'full');
  assert.equal(placeSpot(byId('decor.wall.brick'), [], plan, blockedCells(plan)), null);
  for (const item of SHELF) {
    const spot = find(item);
    assert.ok(spot && spot !== 'full', item.id);
    assert.equal(find(item), spot, 'worked out once');
    const placement = freePlaceFor(plan, blockedCells(plan), [], 'x', item.footprint!)!;
    assert.ok(spot.where.includes(String(placement.col + 1)) && spot.where.includes(String(placement.row + 1)));
    // The marks: a bracket in each corner of its cells, all four different ways round, and one arrow above everything.
    const marks = spot.pieces.filter(p => MARKS.has(p.model));
    const corners = marks.filter(p => p.model === MARKER_MODELS.corner);
    assert.deepEqual(corners.map(c => c.at.rotationY), [0, 90, 180, 270]);
    const cells = placement.turns % 2 ? { w: item.footprint!.d, d: item.footprint!.w } : item.footprint!;
    const box = new THREE.Box3();
    for (const c of corners) {
      const g = madeGeometry(MARKER_MODELS.corner).applyMatrix4(new THREE.Matrix4().makeRotationY((c.at.rotationY * Math.PI) / 180)).translate(c.at.x, c.at.y, c.at.z);
      g.computeBoundingBox();
      box.union(g.boundingBox!);
      // Its two bars meet at the corner of the cells, not inside them.
      const p = g.getAttribute('position');
      const out = [Math.sign(c.at.x - (spot.bounds.minX + spot.bounds.maxX) / 2), Math.sign(c.at.z - (spot.bounds.minZ + spot.bounds.maxZ) / 2)];
      const far = Array.from({ length: p.count }, (_, i) => p.getX(i) * out[0] + p.getZ(i) * out[1]);
      const inner = Array.from({ length: p.count }, (_, i) => -p.getX(i) * out[0] - p.getZ(i) * out[1]);
      assert.ok(Math.max(...far) - (c.at.x * out[0] + c.at.z * out[1]) > Math.max(...inner) + (c.at.x * out[0] + c.at.z * out[1]) + 0.05, `${item.id}: corner ${c.id}`);
    }
    assert.ok(Math.abs(box.max.x - box.min.x - cells.w * plan.cell) < 1e-6 && Math.abs(box.max.z - box.min.z - cells.d * plan.cell) < 1e-6, item.id);
    const [arrow] = marks.filter(p => p.model === MARKER_MODELS.arrow);
    assert.ok(arrow.at.y > 0.1 && marks.length === 5);
  }
});

test('looking at a place moves nobody in a wheelchair, though they would make room for the piece itself', async t => {
  // In the smallest room, where everybody has wheels, the first free place is beside somebody.
  const v = await openShop(t, { level: 0 });
  await v.act(() => { useWorldStore.setState({ members: Object.fromEntries(v.canvas().people.map(({ id }) => [id, { agentId: id, displayName: id, equipment: {}, aid: 'wheelchair-blue' } as unknown as WorldMemberProfile])) }); });
  const before = v.canvas();
  const ids = new Set(before.people.map(p => p.id));
  assert.ok(before.people.length === 8 && before.people.every(p => p.seatFixed));
  await v.look(PLANT);
  const floor = v.ghost().filter(p => p.at.y < 0.05).map(p => ({ x: p.at.x, z: p.at.z }));
  const home = createOfficePlanner(memberZoneOf)({ level: 0 }, demoTeam(8), new Map());
  const seated = [...home.spots].map(([id, spot]) => ({ id, spot }));
  const [kept, moved] = [roomForWheels(seated, ids, before.plan), roomForWheels(seated, ids, before.plan, floor)];
  assert.notDeepEqual(moved.spots, kept.spots, 'were it really there, somebody would stand somewhere else');
  assert.deepEqual(v.canvas().people.map(p => p.spot), before.people.map(p => p.spot));
  assert.deepEqual(v.canvas().taken, before.taken);
  // Nor when the furniture of the office is read again meanwhile.
  await v.act(() => { useWorldStore.setState(s => ({ layout: s.layout && { ...s.layout, placements: [...s.layout.placements] } })); });
  assert.ok(v.ghost().length > 0, 'still looking');
  assert.deepEqual(v.canvas().people.map(p => p.spot), before.people.map(p => p.spot));
});

test('the marks differ from the floor by light, not by colour alone, and cost few triangles', () => {
  let most = 0;
  for (const model of Object.values(MARKER_MODELS)) {
    const g = madeGeometry(model);
    const c = g.getAttribute('color');
    const light = Array.from({ length: c.count }, (_, i) => 0.2126 * c.getX(i) + 0.7152 * c.getY(i) + 0.0722 * c.getZ(i));
    // Dark and pale side by side: a contrast of 7 whatever lies under them.
    assert.ok((Math.max(...light) + 0.05) / (Math.min(...light) + 0.05) > 7, model);
    most += (g.index!.count / 3) * (model === MARKER_MODELS.corner ? 4 : 1);
  }
  assert.ok(most <= 300, String(most));
  // As the room draws a corner (scene/InstancedFurniture.tsx): the budget has room for four of these, not for more.
  const corner = leanGeometry(madeGeometry(MARKER_MODELS.corner), MARKER_MODELS.corner);
  assert.ok(Math.min(corner.index!.count, corner.drawRange.count) / 3 <= 20, `a corner is ${Math.min(corner.index!.count, corner.drawRange.count) / 3} triangles`);
  const arrow = leanGeometry(madeGeometry(MARKER_MODELS.arrow), MARKER_MODELS.arrow);
  // Its head and its shaft each have a pale band around the dark: whichever half the floor swallows, the other shows.
  const [at, color] = [arrow.getAttribute('position'), arrow.getAttribute('color')];
  for (const [part, from, to] of [['head', 0, 0.2], ['shaft', 0.2, 0.4]] as const) {
    const light = Array.from({ length: at.count }, (_, i) => i).filter(i => at.getY(i) > from && at.getY(i) < to).map(i => 0.2126 * color.getX(i) + 0.7152 * color.getY(i) + 0.0722 * color.getZ(i));
    assert.ok((Math.max(...light) + 0.05) / (Math.min(...light) + 0.05) > 7, `the ${part} of the arrow`);
  }
  assert.ok(Math.min(arrow.index!.count, arrow.drawRange.count) / 3 <= 34, `the arrow is ${Math.min(arrow.index!.count, arrow.drawRange.count) / 3}`);
});

for (const view of [700, 900, 1099, 1440]) {
  test(`the place is beside the shop and not under it, ${view} wide`, async t => {
    const v = await openShop(t, { width: view });
    await v.look(PLANT);
    const props = v.canvas();
    const left = view - 12 - 360;
    const spot = wouldStand(PLANT, v);
    assert.ok(spot && spot !== 'full');
    for (const height of [818, 480]) {
      const camera = new THREE.PerspectiveCamera(30, view / height, 0.1, 80);
      const runtime = new SceneRuntime(null as never, true);
      const rig = (command: OfficeCanvasProps['cameraCommand']) => createElement(SceneContext.Provider, { value: runtime }, createElement(CameraRig, {
        focusId: null, resetToken: 0, insetRight: props.insetRight, insetTop: 58, room: props.plan, command,
      }));
      const mounted = await mountScene(rig(null), { width: view, height, camera });
      await mounted.render(rig({ seq: 1, move: props.cameraCommand!.move }));
      await mounted.play(0.1);
      camera.updateMatrixWorld();
      for (const p of spot.pieces) {
        const at = new THREE.Vector3(p.at.x, p.at.y + (p.model === MARKER_MODELS.arrow ? 0.33 : 0), p.at.z).project(camera);
        const [x, y] = [((at.x + 1) / 2) * view, ((1 - at.y) / 2) * height];
        assert.ok(x > 0 && x < left && y > 58 && y < height, `${height} high, ${p.id}: ${x.toFixed()},${y.toFixed()}, the shop from ${left}`);
      }
      await mounted.unmount();
    }
  });
}
