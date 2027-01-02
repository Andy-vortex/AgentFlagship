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
import { PageElement, PageEvent, User, openMiniPage, settle } from '../fixtures/miniPage.ts';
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

const CATALOG = JSON.parse(readFileSync(new URL('../../../../crates/kernel/assets/world-catalog.json', import.meta.url), 'utf8')) as WorldCatalog;
for (const item of CATALOG.items) delete item.availability;
const user = new User();
const BOUGHT = ['furniture.plant-small', 'furniture.round-table', 'furniture.plant-sprout', 'furniture.plant-snake', 'furniture.cushion-chair', 'furniture.round-back-chair'];

/** The view with 布置 open and six pieces: the first two out in the room. */
async function arranging(t: TestContext) {
  const fx = createFixtureWorld({ catalog: CATALOG, agents: ['claude', 'codex'], now: () => 1000 });
  for (let i = 0; i < 60; i++) fx.paySalaries('r' + i, [{ taskId: 't' + i, agentId: 'claude', baseTier: 3 }]);
  /** The line to the kernel: `on` may answer a write in its place, hold it back or lose it; `deaf`: no news of what others do. */
  const line: { deaf: boolean; on: null | ((method: string, go: () => Promise<Response>, body?: unknown) => Promise<Response>) } = { deaf: false, on: null };
  const fetch: typeof fx.fetch = (path, init) => (line.on ? line.on(init?.method ?? 'GET', () => fx.fetch(path, init), init?.body) : fx.fetch(path, init));
  setWorldAdapter({ ...createHttpWorldAdapter(fetch), subscribe: hear => fx.subscribe(e => { if (!line.deaf) hear(e); }) });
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
    fx, line, owned, find, must, press, row, button, unmount, name: (i: number) => row(i).querySelector('button')!,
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
  assert.ok(v.find('office3d-arrange-piece') === null);
  await v.pick(v.piece(0));
  assert.deepEqual([v.active(), sight.at(-1)], [[0], v.owned[0]]);
  // One that shows it anyway stays.
  const name = CATALOG.items.find(i => i.id === BOUGHT[0])!.name;
  await v.write('office3d-arrange-search', name);
  await v.pick(v.piece(0));
  assert.equal(v.must('office3d-arrange-search').value, name);
  await v.press(v.must('[data-arrange-page="decor"]'));
  assert.ok(v.find('office3d-arrange-grid') === null);
  await v.pick({ kind: 'fixed', why: '工位' });
  assert.equal(v.said(), '工位', 'said on this page too');
  await v.pick(v.piece(1));
  assert.deepEqual(v.active(), [1]);
});

test('another piece selected, by the picture or by its row: the marks go to it', async t => {
  const v = await arranging(t);
  const box = (i: number) => arrangeSession()!.boxes.find(b => b.what.kind === 'piece' && b.what.ownedId === v.owned[i])!;
  const arrow = () => arrangeSession()!.marks[4].at;
  const over = (i: number) => assert.ok(Math.hypot(arrow().x - box(i).x, arrow().z - box(i).z) < 1e-6 && arrow().y > box(i).top, 'the arrow is over ' + i);
  await v.pick(v.piece(0));
  over(0);
  await v.pick(v.piece(1));
  over(1);
  await v.press(v.name(0));
  over(0);
  await v.press(v.name(1));
  over(1);
});

test('a filter that leaves the selected piece out: its row stays on top and says so, and still works', async t => {
  const v = await arranging(t);
  await v.pick(v.piece(1));
  assert.ok(v.find('office3d-arrange-left') === null);
  const search = (i: number) => v.write('office3d-arrange-search', CATALOG.items.find(c => c.id === BOUGHT[i])!.name);
  await search(0);
  const left = v.must('office3d-arrange-left');
  assert.ok(left.textContent.includes('当前选中，不在筛选结果里'));
  assert.deepEqual([v.active(), arrangeSession()!.marks.length], [[1], 5]);
  assert.equal(left.querySelectorAll('[data-owned-id]').length, 1);
  assert.equal(v.must('office3d-arrange-grid').querySelectorAll(`[data-owned-id="${v.owned[1]}"]`).length, 1, 'once');
  const was = useWorldStore.getState().layout!.placements.find(p => p.ownedId === v.owned[1])!.rotation;
  await v.press(v.button(v.row(1), '转 90 度'));
  assert.equal(useWorldStore.getState().layout!.placements.find(p => p.ownedId === v.owned[1])!.rotation, (was + 90) % 360);
  await v.write('office3d-arrange-search', '没有这件');
  assert.deepEqual(v.active(), [1]);
  await search(1);
  assert.ok(v.find('office3d-arrange-left') === null, 'found: in its place in the list');
  assert.deepEqual(v.active(), [1]);
  // Let go of, or put away: nothing to keep.
  await search(0);
  await v.pick({ kind: 'empty' });
  assert.ok(v.find('office3d-arrange-left') === null);
});

test('装修: nothing is selected any more, neither in the picture nor in words, and coming back brings nothing back', async t => {
  const v = await arranging(t);
  await v.pick(v.piece(1));
  await v.press(v.must('[data-arrange-page="decor"]'));
  assert.deepEqual([arrangeSession()!.marks.length, v.said()], [0, '']);
  await v.press(v.must('[data-arrange-page="furniture"]'));
  assert.deepEqual([v.active(), v.cells()], [[], 0]);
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

// ---- how it ended is said at the foot, and nothing is called done before the kernel has it ----

/** Every way to change the layout: its button, and the words that claim it is done. */
const WAYS = [
  { what: 'move', i: 1, go: '挪一格', done: /现在第 \d+ 列/, not: '没挪成', unknown: '有没有挪成' },
  { what: 'turn', i: 1, go: '转 90 度', done: /转了 90°/, not: '没挪成', unknown: '有没有转成' },
  { what: 'put away', i: 1, go: '收回仓库', done: /收回仓库了/, not: '没收回', unknown: '有没有收回仓库' },
  { what: 'put out', i: 2, go: '摆上', done: /摆在第 \d+ 列/, not: '没摆上', unknown: '有没有摆上' },
] as const;
type Way = (typeof WAYS)[number];
const lost = () => Promise.reject(new TypeError('Failed to fetch'));
const refusal = () => Promise.resolve(new Response(JSON.stringify({ code: 'PLACEMENT_LIMIT', error: '满了' }), { status: 409, headers: { 'Content-Type': 'application/json' } }));
const isWrite = (method: string) => method !== 'GET';
type Arranging = Awaited<ReturnType<typeof arranging>>;

/** Selects what has to be selected and presses the button; of the four arrows the first that is not in anything's way. */
async function goes(v: Arranging, way: Way) {
  if (way.i === 1) await v.pick(v.piece(1));
  if (way.what !== 'move') return v.press(v.button(v.row(way.i), way.go));
  for (const arrow of ['往右', '往左', '往里', '往外']) {
    await v.press(v.button(v.row(1), arrow + way.go));
    if (!v.said().includes('挪不过去')) return;
  }
}
const foot = (v: Arranging) => ['office3d-arrange-refused', 'office3d-arrange-unsaved', 'office3d-arrange-note'].map(id => v.find(id)?.textContent ?? '').join('|');
/** Told apart without colour: the sign beside the words, by its shape. */
const icon = (at: PageElement, name: string) => {
  const signs = at.querySelectorAll('svg').map(s => s.getAttribute('class') ?? '');
  assert.ok(signs.length === 1 && signs[0].split(' ').includes('lucide-' + name), `the sign ${name}, not ${JSON.stringify(signs)}`);
};
const stored = (v: Arranging) => useWorldStore.getState().layout!.placements.find(p => p.ownedId === v.owned[1]);

for (const way of WAYS) {
  test(`${way.what}: on its way it is not called done; stored it is`, async t => {
    const v = await arranging(t);
    let answer = () => {};
    const asked = new Promise<void>(done => { answer = done; });
    v.line.on = async (method, go) => { if (isWrite(method)) await asked; return go(); };
    await goes(v, way);
    assert.match(v.said(), /^正在/);
    assert.doesNotMatch(foot(v), way.done);
    assert.equal(v.must('office3d-arrange-note').getAttribute('aria-busy'), 'true', 'not read out yet');
    assert.equal(v.row(way.i).getAttribute('data-saving'), 'sending');
    assert.ok(v.row(way.i).textContent.includes('正在存'));
    assert.ok(!/已摆上|没摆上/.test(v.row(way.i).textContent));
    await act(async () => { answer(); await settle(); await settle(); });
    assert.match(v.said(), way.done);
    assert.equal(v.must('office3d-arrange-note').getAttribute('aria-busy'), null);
    assert.equal(v.row(way.i).getAttribute('data-saving'), null);
  });

  test(`${way.what}: refused, it says that it was not, and why, at the foot`, async t => {
    const v = await arranging(t);
    const before = stored(v);
    v.line.on = (method, go) => (isWrite(method) ? refusal() : go());
    await goes(v, way);
    await act(settle);
    assert.doesNotMatch(foot(v), way.done);
    const told = v.must('office3d-arrange-refused');
    assert.ok(told.textContent.includes(way.not) && told.textContent.includes('已经摆满了'), told.textContent);
    assert.equal(told.getAttribute('role'), 'alert');
    icon(told, 'triangle-alert');
    assert.ok(told.parentNode === v.must('office3d-arrange-note').parentNode, 'at the foot, not at the head of the list');
    assert.equal(v.said(), '');
    assert.deepEqual(stored(v), before);
    assert.equal(v.row(way.i).getAttribute('data-state'), way.i === 1 ? 'placed' : 'stored');
    v.line.on = null;
    await v.press(v.button(told, '知道了'));
    assert.ok(v.find('office3d-arrange-refused') === null);
  });

  test(`${way.what}: without an answer nobody knows; read again, the kernel's word counts`, async t => {
    const v = await arranging(t);
    // Nothing goes through at all.
    v.line.on = lost;
    await goes(v, way);
    await act(settle);
    const unsure = () => v.must('office3d-arrange-unsaved').textContent;
    assert.ok(unsure().includes(way.unknown) && unsure().includes('没收到本地服务的回答') && unsure().includes('读不到最新的布置'), unsure());
    assert.doesNotMatch(foot(v), way.done);
    icon(v.must('office3d-arrange-unsaved'), 'circle-help');
    assert.equal(v.row(way.i).getAttribute('data-saving'), 'unknown');
    assert.ok(v.row(way.i).textContent.includes('不知道存没存上'));
    // Reading works again, writing does not: it is not there.
    v.line.on = (method, go) => (isWrite(method) ? lost() : go());
    await v.press(v.button(v.must('office3d-arrange-unsaved'), '再试一次'));
    await act(settle);
    assert.ok(unsure().includes('重新读过一次，还没有'), unsure());
    assert.doesNotMatch(foot(v), way.done);
    v.line.on = null;
    await v.press(v.button(v.must('office3d-arrange-unsaved'), '再试一次'));
    await act(settle);
    assert.ok(v.find('office3d-arrange-unsaved') === null);
    assert.match(v.said(), way.done);
  });

  test(`${way.what}: only the answer got lost: read again it is there, and is called done without another request`, async t => {
    const v = await arranging(t);
    let writes = 0;
    v.line.on = async (method, go) => { if (!isWrite(method)) return go(); writes++; await go(); return lost(); };
    v.line.deaf = true;
    await goes(v, way);
    await act(async () => { await settle(); await settle(); });
    assert.ok(v.find('office3d-arrange-unsaved') === null);
    assert.match(v.said(), way.done);
    assert.equal(writes, 1);
  });
}

/** What another page does, unheard here. */
const elsewhere = async (v: Arranging, method: string, i: number, body?: object) => {
  v.line.deaf = true;
  const { layout } = await (await v.fx.fetch('/api/world')).json() as { layout: { revision: number } };
  const suffix = method === 'DELETE' ? `?revision=${layout.revision}` : '';
  const got = await v.fx.fetch('/api/world/layout/placements/' + v.owned[i] + suffix, { method, ...(body ? { body: JSON.stringify({ ...body, revision: layout.revision }) } : {}) });
  assert.ok(got.ok, String(got.status));
};

for (const way of WAYS.filter(w => w.what !== 'put away')) {
  test(`${way.what}: another page was faster: not done, and the newest office shows`, async t => {
    const v = await arranging(t);
    await elsewhere(v, 'DELETE', 0);
    await goes(v, way);
    await act(async () => { await settle(); await settle(); });
    const told = v.must('office3d-arrange-refused').textContent;
    assert.ok(told.includes('布置刚在别处改过，已换成最新的样子') && told.includes(way.not), told);
    assert.doesNotMatch(foot(v), way.done);
    assert.equal(v.row(0).getAttribute('data-state'), 'stored');
    assert.deepEqual(v.active(), way.i === 1 ? [1] : [], 'still there: still selected');
  });
}

test('put away while another page changed the layout: refused with 409, not called done, and the newest office shows', async t => {
  const v = await arranging(t);
  await elsewhere(v, 'DELETE', 0);
  await goes(v, WAYS[2]);
  await act(async () => { await settle(); await settle(); });
  const told = v.must('office3d-arrange-refused').textContent;
  assert.ok(told.includes('布置刚在别处改过，已换成最新的样子') && told.includes('没收回'), told);
  assert.doesNotMatch(foot(v), WAYS[2].done);
  assert.equal(v.row(0).getAttribute('data-state'), 'stored');
  assert.equal(v.row(1).getAttribute('data-state'), 'placed');
  assert.ok(stored(v), 'piece 1 stays standing until the user acts on the newest layout');
});

test('moved while another page had put it away: it is not here any more, and nothing is selected', async t => {
  for (const answered of [true, false]) {
    const v = await arranging(t);
    await v.pick(v.piece(1));
    await elsewhere(v, 'DELETE', 1);
    let first = true;
    if (!answered) v.line.on = (method, go) => { if (isWrite(method) && first) { first = false; return lost(); } return go(); };
    await goes(v, WAYS[1]);
    await act(async () => { await settle(); await settle(); });
    const told = v.must('office3d-arrange-refused').textContent;
    assert.ok(told.includes('已经不在办公室里了，没挪成'), told);
    assert.doesNotMatch(foot(v), WAYS[1].done);
    assert.deepEqual([v.active(), v.cells(), arrangeSession()!.marks.length], [[], 0, 0]);
    assert.equal(stored(v), undefined, 'and it was not put out again');
  }
});

test('changed elsewhere, but the office cannot be read again: it does not say that the newest shows', async t => {
  const v = await arranging(t);
  await elsewhere(v, 'DELETE', 0);
  v.line.on = (method, go) => (isWrite(method) ? go() : lost());
  await goes(v, WAYS[1]);
  await act(settle);
  const told = v.must('office3d-arrange-refused').textContent;
  assert.ok(told.includes('最新的样子还没读到') && !told.includes('已换成'), told);
});

test('the selected piece is put away by another page: said, and let go of', async t => {
  const v = await arranging(t);
  await v.pick(v.piece(1));
  await act(async () => { await elsewhere(v, 'DELETE', 1); await useWorldStore.getState().load(); await settle(); });
  assert.match(v.said(), /已经不在办公室里了，刚在别处被收回了仓库/);
  assert.deepEqual([v.active(), arrangeSession()!.marks.length], [[], 0]);
});

// Two presses on one piece, the first without an answer. What becomes of it (stored late, refused late, never there: then the
// queue's own second try is the first the kernel hears of it) times how the second one ends.
for (const first of ['late, stored', 'late, refused', 'never there'] as const) {
  for (const second of ['stored', 'refused', 'no answer'] as const) {
    test(`pressed again without an answer: the first ${first}, the second ${second}: each is called what it was`, async t => {
      const v = await arranging(t);
      await v.pick(v.piece(1));
      v.line.deaf = true;
      const was = stored(v)!.rotation;
      const turns = (n: number) => (was + n * 90) % 360;
      let late: null | (() => Promise<Response>) = null;
      let tries = 0;
      v.line.on = async (method, go, body) => {
        if (!isWrite(method)) return go();
        const { rotation } = JSON.parse(String(body)) as { rotation: number };
        if (rotation === turns(2)) return second === 'stored' ? go() : second === 'refused' ? refusal() : lost();
        if (++tries === 1) { late = go; return lost(); }
        if (first === 'late, refused') return refusal();
        if (first === 'late, stored') assert.equal((await late!()).status, 200, 'it gets there just before the second try');
        return go();
      };
      const turn = async () => { await v.press(v.button(v.row(1), '转 90 度')); await act(async () => { await settle(); await settle(); }); };
      await turn();
      assert.ok(v.must('office3d-arrange-unsaved').textContent.includes('有没有转成'));
      await turn();
      const kept = first !== 'late, refused';
      assert.equal(stored(v)!.rotation, second === 'stored' ? turns(2) : turns(kept ? 1 : 0), 'what the page holds');
      assert.equal(v.fx.snapshot().layout.placements.find(p => p.ownedId === v.owned[1])!.rotation, stored(v)!.rotation, 'and the kernel');
      const refused = v.find('office3d-arrange-refused')?.textContent ?? '';
      const unsure = v.find('office3d-arrange-unsaved')?.textContent ?? '';
      assert.ok(!refused.includes('别处'), refused);
      assert.equal(refused.includes('没挪成'), !kept || second === 'refused');
      assert.equal(refused.split('没挪成').length, refused ? 2 : 1, 'said once');
      assert.equal(unsure.includes('有没有转成'), second === 'no answer');
      if (second === 'stored') assert.match(v.said(), kept ? /^[^：]+转了 90°。$/ : /^后一下存上了：按最后的样子摆好了，现在第 \d+ 列第 \d+ 排。$/);
      else assert.equal(v.said(), kept ? '前一下存上了。' : '');
      // The first one, turning up when all is over, changes nothing any more.
      if (first === 'never there') {
        const now = v.fx.snapshot().layout;
        await late!();
        assert.deepEqual(v.fx.snapshot().layout, now);
      }
    });
  }
}

test('stored, then moved again by another page: the line says where it stands now', async t => {
  for (const way of [WAYS[0], WAYS[3]]) {
    const v = await arranging(t);
    await goes(v, way);
    assert.match(v.said(), way.done);
    const mine = () => useWorldStore.getState().layout!.placements.find(p => p.ownedId === v.owned[way.i])!;
    const said = () => v.said().match(/第 (\d+) 列第 (\d+) 排/)!.slice(1).map(Number);
    assert.deepEqual(said(), [mine().col + 1, mine().row + 1]);
    const { col, row, rotation } = mine();
    let to = 0;
    for (const free of [1, 2, 3, -1, -2, -3]) {
      const { layout } = v.fx.snapshot();
      const got = await v.fx.fetch('/api/world/layout/placements/' + v.owned[way.i], { method: 'PUT', body: JSON.stringify({ col: col + free, row, rotation, revision: layout.revision }) });
      if (got.ok) { to = free; break; }
    }
    assert.notEqual(to, 0);
    await act(settle);
    assert.equal(mine().col, col + to, 'heard of');
    assert.deepEqual(said(), [mine().col + 1, mine().row + 1]);
    await v.unmount();
  }
});

test('put away, then put out again by another page: said too', async t => {
  const v = await arranging(t);
  const at = stored(v)!;
  await goes(v, WAYS[2]);
  assert.match(v.said(), /收回仓库了。$/);
  await act(async () => { await v.fx.fetch('/api/world/layout/placements/' + v.owned[1], { method: 'PUT', body: JSON.stringify({ col: at.col, row: at.row, rotation: at.rotation, revision: v.fx.snapshot().layout.revision }) }); await settle(); });
  assert.match(v.said(), /收回仓库了，后来又在别处摆了出来，现在第 \d+ 列第 \d+ 排。$/);
});

test('two moves in a row: only the answer to the last one speaks', async t => {
  const v = await arranging(t);
  await v.pick(v.piece(1));
  const answers: Array<() => void> = [];
  v.line.on = async (method, go) => { if (isWrite(method)) await new Promise<void>(done => { answers.push(done); }); return go(); };
  await v.press(v.button(v.row(1), '转 90 度'));
  await v.press(v.button(v.row(1), '收回仓库'));
  await act(async () => { answers.shift()!(); await settle(); });
  assert.match(v.said(), /^正在把.+收回仓库…$/);
  await act(async () => { answers.shift()!(); await settle(); });
  assert.match(v.said(), /收回仓库了。$/);
});

test('装修: on its way, refused, without an answer: never called done before it is', async t => {
  const v = await arranging(t);
  const wood = await useWorldStore.getState().purchase('decor.floor.ash', { kind: 'treasury' });
  assert.ok(wood.ok, JSON.stringify(wood));
  await act(settle);
  await v.press(v.must('[data-arrange-page="decor"]'));
  const choose = () => v.press(v.must('[data-decor-item="decor.floor.ash"]'));
  v.line.on = (method, go) => (isWrite(method) ? refusal() : go());
  await choose();
  await act(settle);
  assert.ok(v.must('office3d-arrange-refused').textContent.includes('没换上'));
  assert.doesNotMatch(foot(v), /换成.+了/);
  v.line.on = lost;
  await choose();
  await act(settle);
  assert.ok(v.must('office3d-arrange-unsaved').textContent.includes('有没有换上'));
  assert.ok(v.must('office3d-decor-floor').textContent.includes('不知道存没存上'));
  assert.doesNotMatch(foot(v), /换成.+了/);
  v.line.on = null;
  await v.press(v.button(v.must('office3d-arrange-unsaved'), '再试一次'));
  await act(settle);
  assert.match(v.said(), /^地面?板?.*换成.+了。$/);
});

test('装修: overtaken by another page (choose and clear): 409 refuses, never called done, refreshes to latest', async t => {
  const v = await arranging(t);
  const wood = await useWorldStore.getState().purchase('decor.floor.ash', { kind: 'treasury' });
  assert.ok(wood.ok, JSON.stringify(wood));
  await act(settle);
  await v.press(v.must('[data-arrange-page="decor"]'));
  // Another page changes the layout (unheard here); choosing decor against the stale revision is 409.
  await elsewhere(v, 'DELETE', 0);
  await v.press(v.must('[data-decor-item="decor.floor.ash"]'));
  await act(async () => { await settle(); await settle(); });
  assert.ok(v.must('office3d-arrange-refused').textContent.includes('布置刚在别处改过，已换成最新的样子'));
  assert.ok(v.must('office3d-arrange-refused').textContent.includes('没换上'));
  assert.equal(v.said(), '');
  assert.doesNotMatch(foot(v), /地板换成/);
  assert.equal(useWorldStore.getState().layout?.decor.floor, undefined);
  // Choose decor on the refreshed revision -> succeeds.
  v.line.deaf = false;
  await v.press(v.must('[data-decor-item="decor.floor.ash"]'));
  await act(async () => { await settle(); await settle(); });
  assert.match(v.said(), /地板换成.+了。$/);
  assert.equal(useWorldStore.getState().layout?.decor.floor?.itemId, 'decor.floor.ash');
  // Another page puts piece 1 away; clearing decor against the stale revision is 409 and keeps the floor decor.
  await elsewhere(v, 'DELETE', 1);
  await v.press(v.button(v.must('office3d-decor-floor'), '默认'));
  await act(async () => { await settle(); await settle(); });
  assert.ok(v.must('office3d-arrange-refused').textContent.includes('布置刚在别处改过，已换成最新的样子'));
  assert.equal(v.said(), '');
  assert.doesNotMatch(foot(v), /地板换成默认的样子了/);
  assert.equal(useWorldStore.getState().layout?.decor.floor?.itemId, 'decor.floor.ash');
});

// ---- one press does one thing ----

const states = (v: Arranging) => BOUGHT.map((_, i) => (v.row(i).getAttribute('data-state') === 'placed' ? i : -1)).filter(i => i >= 0);
/** The buttons 「收起」 (or 「摆上」) from the top of the list. */
const buttons = (v: Arranging, kind: 'away' | 'out') => v.must('office3d-arrange-grid').querySelectorAll('button').filter(b => b.getAttribute('data-press')?.startsWith(kind + ' '));

test('a double click on 收起 or 摆上 does it to one piece, and says that the second did not count', async t => {
  const v = await arranging(t);
  // The second lands on what is under the pointer by then: the first row, whose piece is another one.
  await v.press(buttons(v, 'away')[0]);
  await act(async () => { await user.mouse(buttons(v, 'away')[0], 2); await settle(); });
  assert.deepEqual(states(v), [1]);
  assert.match(v.said(), /收回仓库了。后面紧跟着的那一下没有算。$/);
  await v.press(buttons(v, 'out')[0]);
  await act(async () => { await user.mouse(buttons(v, 'out')[0], 2); await settle(); });
  assert.equal(states(v).length, 2);
  await v.press(buttons(v, 'away')[0]);
  assert.equal(states(v).length, 1, 'a new press counts');
  // On the same button twice is twice: an arrow moves two cells.
  const i = states(v)[0];
  await v.pick(v.piece(i));
  const col = () => useWorldStore.getState().layout!.placements.find(p => p.ownedId === v.owned[i])!.rotation;
  const was = col();
  await v.press(v.button(v.row(i), '转 90 度'));
  await act(async () => { await user.mouse(v.button(v.row(i), '转 90 度'), 2); await settle(); });
  assert.equal(col(), (was + 180) % 360);
});

test('a second press on the same spot before the first is stored does not count, one elsewhere does', async t => {
  const v = await arranging(t);
  const answers: Array<() => void> = [];
  v.line.on = async (method, go) => { if (isWrite(method)) await new Promise<void>(done => { answers.push(done); }); return go(); };
  const click = (at: PageElement, clientX: number) => act(async () => { at.dispatchEvent(new PageEvent('click', { detail: 1, button: 0, clientX, clientY: 40 })); await settle(); });
  await click(buttons(v, 'away')[0], 200);
  await click(buttons(v, 'away')[0], 202);
  assert.deepEqual(states(v), [1]);
  assert.match(v.said(), /^正在把.+收回仓库…后面紧跟着的那一下没有算。$/);
  await click(buttons(v, 'away')[0], 240);
  assert.deepEqual(states(v), []);
  await act(async () => { while (answers.length) { answers.shift()!(); await settle(); } });
});

test('Enter held down on 收起: once, though the focus goes on to 摆上 of the same piece', async t => {
  const v = await arranging(t);
  const writes = v.fx.requests.filter(r => r.method !== 'GET').length;
  await act(async () => { v.button(v.row(0), '收回仓库').focus(); await user.down('Enter'); await settle(); });
  await act(async () => { v.button(v.row(0), '摆上').focus(); await user.keep('Enter', true); await user.up('Enter'); await settle(); });
  assert.deepEqual(states(v), [1]);
  assert.equal(v.fx.requests.filter(r => r.method !== 'GET').length, writes + 1);
  await act(async () => { await user.tap('Enter'); await settle(); });
  assert.deepEqual(states(v), [0, 1], 'pressed again it counts');
});

// ---- what a mutation run of the acceptance found unguarded ----

test('a click finds the furniture as it is now, not as it was when something was selected last', async t => {
  const v = await arranging(t);
  assert.equal(v.row(3).getAttribute('data-state'), 'stored');
  await act(async () => {
    // Another page puts the fourth piece out, where the first one stood.
    await elsewhere(v, 'DELETE', 0);
    const free = useWorldStore.getState().layout!.placements.find(p => p.ownedId === v.owned[0])!;
    await elsewhere(v, 'PUT', 3, { col: free.col, row: free.row, rotation: 0 });
    await useWorldStore.getState().load();
    await settle();
  });
  await v.pick(v.piece(3));
  assert.deepEqual(v.active(), [3]);
});

test('a change that is not even sent (the old settings not read yet) says why, and claims nothing', async t => {
  const { plan } = planOffice({ level: 0 }, [], { zoneOf: () => 'desks' });
  const item = CATALOG.items.find(i => i.id === BOUGHT[0])!;
  const furniture: FurnitureRow[] = [{ ownedId: 'a', item, model: '/models/furniture/plantSmall1.glb', footprint: { w: 1, d: 1 }, placement: null, problem: null }];
  const container = document.createElement('div');
  document.body.appendChild(container);
  const root = createRoot(container as unknown as Element);
  t.after(async () => { await act(async () => { root.unmount(); await settle(); }); document.body.removeChild(container); });
  for (const [result, words] of [[{ written: false }, '布置还没读到，先不能改。'], [{ written: false, reason: '满了，摆不下。' }, '满了，摆不下。']] as const) {
    const arrangement = { config: { items: [], lightingMode: 'auto' }, pieces: new Map(), phase: 'ready', loaded: true, notStored: [], canPlace: true, placements: [], legacy: [], setPlacement: () => result } as unknown as Arrangement;
    await act(async () => { root.render(createElement(ArrangePanel, { arrangement, plan, furniture, onClose() {} })); await settle(); });
    const put = container.querySelectorAll('button').find(b => b.textContent === '摆上')!;
    await act(async () => { await user.mouse(put); await settle(); });
    assert.equal(container.querySelector('[data-testid="office3d-arrange-note"]')!.textContent, words);
    assert.equal(container.querySelectorAll('[data-active]').length, 0);
  }
});

test('the style sheet: the foot stays in sight, the selected row has a frame, and rows out of sight are not laid out', () => {
  const css = readFileSync(new URL('../../src/office3d/office3d.css', import.meta.url), 'utf8').replaceAll('\r\n', '\n');
  const rule = (selector: string) => { const at = css.indexOf('\n' + selector + ' {'); assert.ok(at >= 0, selector); return css.slice(at, css.indexOf('}', at)); };
  assert.match(rule('.o3d-arrange-foot'), /position: sticky; bottom: -24px/);
  assert.match(rule('.o3d-grid-item[data-active]'), /box-shadow: inset 0 0 0 2px/);
  assert.match(rule('.o3d-grid-item'), /content-visibility: auto; contain-intrinsic-size: auto \d+px/);
});
