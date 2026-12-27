// Block ARR: 「布置办公室」 in the real Office3DView.tsx on the small page of fixtures/miniPage.ts, with the world of world/fixture.ts
// answering. What a click in the picture found (logic/arrangePick.ts; the click itself is in arrangePick.test.ts) selects in the
// list and on the grid, and the list shows a picture and a state for every piece.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import test, { type TestContext } from 'node:test';
import { act, createElement } from 'react';
import type { WorldCatalog } from '@agent-office/shared';
import '../fixtures/mountScene.ts';
import { PageElement, User, openMiniPage, settle } from '../fixtures/miniPage.ts';
import type { Arrangement } from '../../src/office3d/hooks/useArrangement.ts';
import type { FurnitureRow } from '../../src/office3d/logic/companyFurniture.ts';
import { planOffice } from '../../src/office3d/logic/officePlan.ts';
import { arrangeSession, type Picked } from '../../src/office3d/logic/arrangePick.ts';

registerHooks({
  resolve: (specifier, context, next) => (specifier.endsWith('/OfficeCanvas') ? { url: 'data:text/javascript,export default () => null', shortCircuit: true }
    : specifier.endsWith('.css') ? { url: 'data:text/javascript,', shortCircuit: true } : next(specifier, context)),
});
const { window, document } = openMiniPage();
const dashed = (name: string | symbol) => 'data-' + String(name).replace(/[A-Z]/g, c => '-' + c.toLowerCase());
Object.defineProperties(PageElement.prototype, {
  clientWidth: { get: () => 1440 },
  options: { get(this: PageElement) { return this.querySelectorAll('option'); } },
  classList: { value: { add() {}, remove() {}, toggle() {} } },
  dataset: { get(this: PageElement) { return new Proxy({}, { get: (_, name) => this.getAttribute(dashed(name)) ?? undefined, set: (_, name, value) => { this.setAttribute(dashed(name), value); return true; } }); } },
});
Object.assign(document, { hasFocus: () => true, querySelectorAll: (s: string) => document.documentElement.querySelectorAll(s) });
/** The rows brought into sight. */
const sight: string[] = [];
Object.assign(PageElement.prototype, {
  scrollIntoView(this: PageElement) { sight.push(this.getAttribute('data-owned-id') ?? ''); }, scrollBy() {},
  getContext: (kind: string) => (kind === '2d' ? null : { getExtension: () => null }),
});
const observers = { ResizeObserver: class { observe() {} disconnect() {} }, MutationObserver: class { observe() {} disconnect() {} } };
Object.assign(window, observers, { location: { origin: 'http://localhost', search: '' }, navigator, setTimeout, clearTimeout, setInterval, clearInterval, __AO_OFFICE3D_TEAM__: 8, __AO_OFFICE3D_LEVEL__: 0 });
Object.assign(globalThis, observers);
const { createRoot } = await import('react-dom/client');
const { Office3DView } = await import('../../src/office3d/Office3DView.tsx');
const { ArrangePanel } = await import('../../src/office3d/ui/ArrangePanel.tsx');
const { useOfficeStore } = await import('../../src/store/useOfficeStore.ts');
const { useWorldStore } = await import('../../src/world/store.ts');
const { createHttpWorldAdapter, setWorldAdapter } = await import('../../src/world/api.ts');
const { createFixtureWorld } = await import('../../src/world/fixture.ts');
const { apiClient } = await import('../../src/api/client.ts');
const settings = { config: { items: [], lightingMode: 'auto' } } as unknown as Awaited<ReturnType<typeof apiClient.getOffice3DDiyConfig>>;
Object.assign(apiClient, { getOffice3DDiyConfig: async () => settings, saveOffice3DDiyConfig: async () => settings });

const CATALOG = JSON.parse(readFileSync(new URL('../fixtures/world-catalog.json', import.meta.url), 'utf8')) as WorldCatalog;
for (const item of CATALOG.items) delete item.availability;
const user = new User();
const BOUGHT = ['furniture.plant-small', 'furniture.round-table', 'furniture.plant-sprout', 'furniture.plant-snake', 'furniture.cushion-chair', 'furniture.round-back-chair'];

/** The view with 布置 open and six pieces: the first two out in the room. */
async function arranging(t: TestContext) {
  const fx = createFixtureWorld({ catalog: CATALOG, agents: ['claude', 'codex'], now: () => 1000 });
  for (let i = 0; i < 60; i++) fx.paySalaries('r' + i, [{ taskId: 't' + i, agentId: 'claude', baseTier: 3 }]);
  setWorldAdapter({ ...createHttpWorldAdapter(fx.fetch), subscribe: fx.subscribe });
  useWorldStore.getState().reset();
  await useWorldStore.getState().load();
  await useWorldStore.getState().loadCatalog();
  useOfficeStore.setState({ wsStatus: 'connected' });
  const owned: string[] = [];
  for (const id of BOUGHT) {
    const got = await useWorldStore.getState().purchase(id, { kind: 'treasury' });
    assert.ok(got.ok, id);
    owned.push(got.response.owned.id);
  }
  const container = document.createElement('div');
  document.body.appendChild(container);
  const root = createRoot(container as unknown as Element);
  let gone = false;
  const unmount = async () => { if (!gone) { gone = true; await act(async () => { root.unmount(); await settle(); }); } };
  t.after(async () => { await unmount(); document.body.removeChild(container); useWorldStore.getState().reset(); setWorldAdapter(null); });
  await act(async () => { root.render(createElement(Office3DView)); await settle(); await settle(); });
  const find = (selector: string) => container.querySelector(selector.startsWith('[') ? selector : `[data-testid="${selector}"]`);
  const must = (selector: string) => { const at = find(selector); assert.ok(at, selector); return at; };
  const press = (at: PageElement) => act(async () => { await user.mouse(at); await settle(); });
  await press(must('office3d-arrange-btn'));
  const row = (i: number) => must(`[data-owned-id="${owned[i]}"]`);
  const button = (at: PageElement, text: string) => { const b = at.querySelectorAll('button').find(x => (x.getAttribute('aria-label') ?? x.textContent).includes(text)); assert.ok(b, text); return b; };
  for (const i of [0, 1]) await press(button(row(i), '摆上'));
  await press(row(1).querySelector('button')!); // 摆上 selects: let go of it
  sight.length = 0;
  return {
    fx, owned, find, must, press, row, button, unmount, name: (i: number) => row(i).querySelector('button')!,
    pick: (what: Picked) => act(async () => { arrangeSession()!.onPick(what); await settle(); }),
    piece: (i: number): Picked => ({ kind: 'piece', ownedId: owned[i] }),
    said: () => must('office3d-arrange-note').textContent,
    active: () => container.querySelectorAll('[data-active]').map(r => owned.indexOf(r.getAttribute('data-owned-id')!)),
    cells: () => container.querySelectorAll('[data-cell="active"]').length,
    write: (selector: string, text: string) => act(async () => { await user.write(must(selector), text); await settle(); }),
  };
}

test('a piece found in the picture is selected: its row, the grid, the marks, in words, and its row comes into sight', async t => {
  const v = await arranging(t);
  assert.deepEqual([v.active(), v.cells(), arrangeSession()!.marks.length], [[], 0, 0]);
  await v.pick(v.piece(1));
  assert.deepEqual(v.active(), [1]);
  assert.equal(v.name(1).getAttribute('aria-pressed'), 'true');
  assert.equal(v.name(0).getAttribute('aria-pressed'), 'false');
  const { w, d } = CATALOG.items.find(i => i.id === BOUGHT[1])!.footprint!;
  assert.equal(v.cells(), w * d);
  assert.equal(arrangeSession()!.marks.length, 5);
  assert.match(v.said(), /^选中了.+，第 \d+ 列第 \d+ 排/);
  assert.deepEqual(sight, [v.owned[1]]);
  await v.pick(v.piece(0));
  assert.deepEqual(v.active(), [0], 'one at a time');
  await v.pick(v.piece(0));
  assert.deepEqual([v.active(), sight.length], [[0], 3], 'the same again stays selected, and is shown again');
  await v.pick({ kind: 'empty' });
  assert.deepEqual([v.active(), v.cells(), arrangeSession()!.marks.length], [[], 0, 0]);
  assert.equal(v.said(), '没有选中家具。');
});

test('something that stays where it is: said, and what was selected stays selected; nothing is ever sent for a click', async t => {
  const v = await arranging(t);
  v.fx.requests.length = 0;
  await v.pick(v.piece(0));
  await v.pick({ kind: 'fixed', why: '沙发是办公室自带的，位置固定，挪不了。' });
  assert.equal(v.said(), '沙发是办公室自带的，位置固定，挪不了。');
  assert.deepEqual(v.active(), [0]);
  await v.pick({ kind: 'piece', ownedId: 'somebody-took-it-away' });
  assert.deepEqual(v.active(), []);
  assert.deepEqual(v.fx.requests.filter(r => r.method !== 'GET'), []);
});

test('a search or a kind that hides the row is dropped, and the other page gives way', async t => {
  const v = await arranging(t);
  await v.write('office3d-arrange-search', '没有这件');
  assert.equal(v.find('office3d-arrange-piece'), null);
  await v.pick(v.piece(0));
  assert.deepEqual([v.active(), sight.at(-1)], [[0], v.owned[0]]);
  // One that shows it anyway stays.
  const name = CATALOG.items.find(i => i.id === BOUGHT[0])!.name;
  await v.write('office3d-arrange-search', name);
  await v.pick(v.piece(0));
  assert.equal(v.must('office3d-arrange-search').value, name);
  await v.press(v.must('[data-arrange-page="decor"]'));
  assert.equal(v.find('office3d-arrange-grid'), null);
  await v.pick({ kind: 'fixed', why: '工位' });
  assert.equal(v.said(), '工位', 'said on this page too');
  await v.pick(v.piece(1));
  assert.deepEqual(v.active(), [1]);
});

test('moved, the marks and the boxes go along; put away, nothing is selected', async t => {
  const v = await arranging(t);
  await v.pick(v.piece(1));
  const [marks, boxes] = [arrangeSession()!.marks, arrangeSession()!.boxes];
  const box = (list: typeof boxes) => list.find(b => b.what.kind === 'piece' && b.what.ownedId === v.owned[1])!;
  let way = '往里挪一格';
  await v.press(v.button(v.row(1), way));
  if (v.said().includes('挪不过去')) await v.press(v.button(v.row(1), way = '往右挪一格'));
  assert.match(v.said(), new RegExp(way));
  const now = arrangeSession()!;
  const [dx, dz] = [box(now.boxes).x - box(boxes).x, box(now.boxes).z - box(boxes).z];
  assert.ok(Math.abs(Math.hypot(dx, dz) - 0.4) < 1e-6, `${dx}, ${dz}`);
  assert.ok(Math.abs(now.marks[4].at.x - marks[4].at.x - dx) < 1e-6 && Math.abs(now.marks[4].at.z - marks[4].at.z - dz) < 1e-6);
  await v.press(v.button(v.row(1), '收回仓库'));
  assert.deepEqual([v.active(), arrangeSession()!.marks.length], [[], 0]);
  assert.equal(box([...arrangeSession()!.boxes]), undefined);
});

test('every row has its picture and says how it stands in a word; the selected one by a mark and a word too', async t => {
  const v = await arranging(t);
  for (const i of BOUGHT.keys()) {
    const img = v.row(i).querySelector('img');
    assert.ok(img, 'a picture: ' + BOUGHT[i]);
    assert.match(img.getAttribute('src')!, /^\/models\/thumbs\/furniture\./);
    assert.equal(img.getAttribute('loading'), 'lazy');
    assert.equal(v.row(i).getAttribute('data-state'), i < 2 ? 'placed' : 'stored');
    assert.ok(v.row(i).textContent.includes(i < 2 ? '已摆上' : '没摆上'));
    assert.equal(v.row(i).querySelectorAll('i').length, 0, 'no check on it');
  }
  await v.pick(v.piece(0));
  assert.equal(v.row(0).querySelectorAll('i').length, 1);
  assert.ok(v.row(0).textContent.includes('选中 · 已摆上'));
});

test('a piece whose place is gone and one this build cannot draw say so, each with its own icon; neither is selected', async t => {
  const { plan } = planOffice({ level: 0 }, [], { zoneOf: () => 'desks' });
  const item = CATALOG.items.find(i => i.id === BOUGHT[0])!;
  const row = (ownedId: string, more: Partial<FurnitureRow>): FurnitureRow => ({ ownedId, item, model: '/models/furniture/plantSmall1.glb', footprint: { w: 1, d: 1 }, placement: { ownedId, col: 0, row: 0, turns: 0 }, problem: null, ...more });
  const furniture = [row('a', {}), row('b', { problem: 'overlap' }), row('c', { model: null, placement: null }), row('d', { placement: null })];
  const arrangement = { config: { items: [], lightingMode: 'auto' }, pieces: new Map(), phase: 'ready', loaded: true, notStored: [], canPlace: true, placements: [], legacy: [], setPlacement: () => { throw new Error('nothing is moved here'); } } as unknown as Arrangement;
  const container = document.createElement('div');
  document.body.appendChild(container);
  const root = createRoot(container as unknown as Element);
  t.after(async () => { await act(async () => { root.unmount(); await settle(); }); document.body.removeChild(container); });
  await act(async () => { root.render(createElement(ArrangePanel, { arrangement, plan, furniture, onClose() {} })); await settle(); });
  const at = (id: string) => container.querySelector(`[data-owned-id="${id}"]`)!;
  assert.deepEqual(furniture.map(r => at(r.ownedId).getAttribute('data-state')), ['placed', 'misfit', 'undrawn', 'stored']);
  for (const [id, word] of [['a', '已摆上'], ['b', '放不下'], ['c', '摆不了'], ['d', '没摆上']]) assert.ok(at(id).textContent.includes(word), word);
  const icons = furniture.map(r => at(r.ownedId).querySelectorAll('svg').at(-1)!.querySelectorAll('path').map(p => p.getAttribute('d')).join());
  assert.equal(new Set(icons).size, 4);
  assert.deepEqual(arrangeSession()!.boxes.flatMap(b => (b.what.kind === 'piece' ? [b.what.ownedId] : [])), ['a']);
  await act(async () => { await user.mouse(at('b').querySelector('button')!); await settle(); });
  assert.equal(container.querySelectorAll('[data-active]').length, 0);
  assert.match(container.querySelector('[data-testid="office3d-arrange-note"]')!.textContent, /放不下了（和别的家具重叠了）.*先点「摆上」/);
});

test('by the keyboard: every row can be focused, Enter selects and lets go, one in the store room says what to do first', async t => {
  const v = await arranging(t);
  for (const i of BOUGHT.keys()) {
    await act(async () => { v.name(i).focus(); });
    assert.equal(document.activeElement.textContent, v.name(i).textContent);
    assert.ok(!v.name(i).hasAttribute('disabled'));
  }
  const enter = (i: number) => act(async () => { v.name(i).focus(); await user.tap('Enter'); await settle(); });
  await enter(1);
  assert.deepEqual(v.active(), [1]);
  assert.equal(v.name(1).getAttribute('aria-pressed'), 'true');
  await enter(1);
  assert.deepEqual(v.active(), []);
  await enter(3);
  assert.deepEqual(v.active(), []);
  assert.equal(v.name(3).getAttribute('aria-disabled'), 'true');
  assert.match(v.said(), /在仓库，还不能挪动。先点「摆上」。/);
});

test('the picture can be clicked only while 布置 is open', async t => {
  const v = await arranging(t);
  assert.ok(arrangeSession()!.boxes.length > 20);
  assert.equal(arrangeSession()!.root !== null, true);
  await v.press(v.must('office3d-arrange-btn'));
  assert.ok(arrangeSession() === null);
  await v.press(v.must('office3d-arrange-btn'));
  assert.ok(arrangeSession() !== null);
  await v.press(v.must('office3d-shop-btn'));
  assert.ok(arrangeSession() === null);
  await v.press(v.must('office3d-arrange-btn'));
  await v.unmount();
  assert.ok(arrangeSession() === null);
});
