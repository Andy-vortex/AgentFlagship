// Block SW-G-R: the money side of the shop. One press of a key is one step; what may happen while something is asked,
// bought or done; where the keyboard goes when an item leaves the list; the price steps; which lines are drawn, with
// which numbers. The components themselves are loaded through vite, as in member-profile-entry.test.ts; nothing is opened.
// What only a page can show (a key held for two seconds, the focus) is in scripts/world_shop_checks.py.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import type { WorldCatalog, WorldCatalogItem } from '@agent-office/shared';
import { createPressGate, pressesButtons } from '../src/components/world/pressGate.ts';
import { boughtText, enterAsksToBuy, mayConfirm, mayMove, neighbourOf, type PurchaseFlow } from '../src/components/world/shopFlow.ts';
import { NO_FILTER, PRICE_BANDS, filterShelf, filterWords, priceBandOf, priceBandsOf, shelfPlan, type ShelfRow } from '../src/components/world/shopFilter.ts';
import { itemsForTab, type ShopTab } from '../src/components/world/shopModel.ts';

const read = (name: string) => readFileSync(new URL(name, import.meta.url), 'utf8');
const CATALOG = JSON.parse(read('../../../crates/kernel/assets/world-catalog.json')) as WorldCatalog;
const COUNTS = JSON.parse(read('./fixtures/shop-counts.json')) as typeof import('./fixtures/shop-counts.json');
const root = fileURLToPath(new URL('../', import.meta.url));
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
const { ShopItemRow, ShopArt } = await vite.ssrLoadModule('/src/components/world/ShopItemRow.tsx');
const { ItemThumb } = await vite.ssrLoadModule('/src/components/world/ItemThumb.tsx');

const TEXT = '用公司金库买';
const failed = { itemId: 'a', stage: 'failed', failure: {} as never, retryable: true, text: TEXT } as PurchaseFlow;
const FLOWS: Record<string, PurchaseFlow | null> = {
  none: null, confirm: { itemId: 'a', stage: 'confirm', text: TEXT }, busy: { itemId: 'a', stage: 'busy', text: TEXT },
  done: { itemId: 'a', stage: 'done', ownedId: 'o', duplicate: false, balanceText: null, equip: 'idle' }, failed,
};
const rowsOf = (items: readonly WorldCatalogItem[]): ShelfRow[] => items.map(item => ({ item, status: { kind: 'buyable' }, ownedCount: 0 }));
const shelf = (tab: ShopTab) => rowsOf(itemsForTab(CATALOG, tab));

test('a key held down does one step: no repeat, no second press before the first is up, Enter and Space alike', () => {
  for (const key of ['Enter', ' ']) {
    const gate = createPressGate<string>();
    assert.equal(gate.down(key, false, 'item'), true, 'a new press');
    for (let n = 0; n < 50; n++) assert.equal(gate.down(key, true, 'confirm'), false, 'said to be a repeat');
    for (let n = 0; n < 50; n++) assert.equal(gate.down(key, false, 'confirm'), false, 'a repeat that does not say so');
    gate.up(key, 'confirm');
    assert.equal(gate.down(key, false, 'confirm'), true, 'let go and pressed again: the next step');
  }
  const gate = createPressGate<string>();
  assert.equal(gate.down('Enter', true, 'confirm'), false, 'held since before the shop opened');
  assert.equal(gate.down('Enter', false, 'confirm'), false);
  gate.up('Enter', 'confirm');
  assert.equal(gate.down('Enter', false, 'item'), true);
  assert.equal(gate.down(' ', false, 'confirm'), false, 'the other key while this one is still down');
  gate.up('Enter', 'item');
  assert.equal(gate.down('Enter', false, 'confirm'), false, 'and the first again while the other is');
  gate.forget();
  assert.equal(gate.down('Enter', false, 'confirm'), true, 'a key let go in another window does not lock the shop');
});

test('Space presses when it comes up: only where its own press began', () => {
  const gate = createPressGate<string>();
  gate.down(' ', false, 'buy');
  gate.down(' ', true, 'buy');
  assert.equal(gate.up(' ', 'buy'), true, 'held and let go on the same button: one press');
  gate.down(' ', false, 'buy');
  assert.equal(gate.up(' ', 'confirm'), false, 'the focus went on meanwhile');
  gate.down('Enter', false, 'item');
  gate.down(' ', false, 'confirm');
  assert.equal(gate.up(' ', 'confirm'), false, 'its press was not let through');
  assert.equal(gate.up(' ', 'confirm'), false, 'never seen going down');
  assert.deepEqual(['Enter', ' ', 'a', 'Tab', 'Escape', 'ArrowDown'].map(pressesButtons), [true, true, false, false, false, false]);
});

test('what may happen at each step: confirming only what is asked, nothing else while it is being bought', () => {
  const may = (rule: (f: PurchaseFlow | null) => boolean) => Object.keys(FLOWS).filter(k => rule(FLOWS[k]));
  assert.deepEqual(may(f => mayConfirm(f, 'a')), ['confirm', 'failed'], 'not while busy, not when bought');
  assert.deepEqual(may(f => mayConfirm(f, 'b')), [], 'never for another item');
  assert.deepEqual(may(mayMove), ['none', 'confirm', 'done', 'failed']);
});

test('every way to another filter, tab, view, member or set closes the question first and waits for a purchase', () => {
  const panel = read('../src/components/world/ShopPanel.tsx');
  assert.match(panel, /const move = \(go: \(\) => void\) => \{\n {4}if \(!mayMove\(flow\)\) return;\n {4}setFlow\(null\);\n {4}go\(\);\n {2}\};/);
  assert.match(panel, /const confirm = async \(item: WorldCatalogItem\) => \{\n {4}const payer = flowPayer;\n {4}if \(!payer \|\| !mayConfirm\(flow, item\.id\)\) return;/);
  for (const way of ['changeFilter', 'pickTab', 'pickView', 'pickMember', 'pickSet', 'showSet']) {
    assert.match(panel, new RegExp(`const ${way} = \\([^)]*\\) => move\\(\\(\\) => `), way);
  }
  // And no way around them: what is drawn only calls these.
  const drawn = panel.slice(panel.indexOf('const goods = '));
  assert.doesNotMatch(drawn, /\bset(Filter|Tab|BySet|MemberId|OpenSet|Flow|Trying)\(/);
  assert.match(drawn, /pinned=\{\[flowItem, trying\]\}/);
  assert.match(panel, /usePressGate\(panelRef\)/);
});

test('Tab in the side panels only stops where the tab order does (a list has one stop, not one for each item)', () => {
  assert.match(read('../src/components/world/useDialogFocus.ts'), /querySelectorAll<HTMLElement>\(FOCUSABLE\)\]\.filter\(\(el\) => el\.tabIndex >= 0 && /);
});

/** The elements of a component without hooks, in order. */
function elements(node: React.ReactNode): React.ReactElement[] {
  if (Array.isArray(node)) return node.flatMap(elements);
  if (!React.isValidElement(node)) return [];
  return [node, ...elements((node.props as { children?: React.ReactNode }).children)];
}
const byTestId = (all: React.ReactElement[], id: string) => all.find(e => (e.props as Record<string, unknown>)['data-testid'] === id)?.props as Record<string, any> | undefined;

test('Enter on an item: asks for what can be bought now, once; not for the rest, not from its buttons', () => {
  assert.deepEqual([enterAsksToBuy('Enter', true, true), enterAsksToBuy('Enter', false, true), enterAsksToBuy('Enter', true, false), enterAsksToBuy(' ', true, true)], [true, false, false, false]);
  const item = CATALOG.items.find(i => i.id === 'apparel.head.cap-blue')!;
  const asked = (over: object, onItself = true) => {
    let n = 0;
    const row = ShopItemRow({ item, index: 0, current: true, tile: false, status: { kind: 'buyable' }, currency: '金币', flow: null, inFlight: false, onBuy: () => { n++; }, onConfirm() {}, onCancel() {}, ...over });
    const me = {};
    row.props.onKeyDown({ key: 'Enter', target: onItself ? me : {}, currentTarget: me, preventDefault() {} });
    return n;
  };
  assert.equal(asked({}), 1);
  assert.equal(asked({}, false), 0, 'Enter on 试穿 is 试穿');
  assert.equal(asked({ status: { kind: 'insufficient', short: 5 } }), 1, 'the kernel decides');
  for (const kind of ['owned', 'equipped', 'outOfSeason', 'reward', 'retired', 'needMember', 'free']) assert.equal(asked({ status: { kind, returns: '10 月再来' } }), 0, kind);
  assert.equal(asked({ flow: FLOWS.confirm }), 0, 'asked already');
  assert.equal(asked({ inFlight: true }), 0);
  assert.equal(asked({ waitNoteId: 'w' }), 0, 'something else is being bought');
});

test('an item names its sets, each a way to that set, in the tab order of the item', () => {
  const item = CATALOG.items[0];
  const opened: string[] = [];
  const draw = (over: object) => elements(ShopItemRow({ item, index: 0, current: false, tile: true, status: { kind: 'buyable' }, currency: '金币', flow: null, inFlight: false, onBuy() {}, onConfirm() {}, onCancel() {}, onSet: (id: string) => opened.push(id), ...over }));
  assert.equal(byTestId(draw({}), 'shop-item-set'), undefined);
  const tag = byTestId(draw({ sets: [{ id: 'coder', name: '程序员' }] }), 'shop-item-set')!;
  assert.equal(tag['aria-label'], '套装 · 程序员，看看这一套');
  assert.equal(tag.tabIndex, -1);
  tag.onClick();
  assert.deepEqual(opened, ['coder']);
});

test('the picture of an item goes through one place, with the icon of its kind to fall back on', () => {
  const item = CATALOG.items.find(i => i.id === 'apparel.bottom.pants-denim')!;
  const art = ShopArt({ item });
  assert.equal(art.props.item, item);
  assert.equal(art.props.className, 'o3d-shop-art');
  assert.equal(art.props.fallback.props.className, 'o3d-shop-art');
  assert.equal(art.type, ItemThumb, 'the picture of the very item (item-thumb.test.ts)');
  const html = renderToStaticMarkup(art);
  assert.match(html, /^<img [^>]*src="\/models\/thumbs\/bottom\.pants\.denim\.png"[^>]* class="o3d-shop-art"/);
  const seam = read('../src/components/world/shopThumb.ts').trim().split('\n').filter(l => !l.startsWith('//'));
  assert.equal(seam.length, 1, 'one line to change');
  for (const file of ['ShopPanel.tsx', 'ShopSets.tsx', 'ShopList.tsx']) assert.doesNotMatch(read('../src/components/world/' + file), /itemIcon|catalogArt|DecorThumb/, file);
});

test('when an item leaves the list the keyboard goes to the next one, at the end to the one before, else nowhere', () => {
  assert.equal(neighbourOf(['a', 'b', 'c'], ['a', 'c'], 'b'), 'c');
  assert.equal(neighbourOf(['a', 'b', 'c'], ['a', 'b'], 'c'), 'b');
  assert.equal(neighbourOf(['a', 'b', 'c', 'd'], ['a', 'd'], 'b'), 'd', 'the next one went too');
  assert.equal(neighbourOf(['a'], [], 'a'), null);
  assert.equal(neighbourOf(['a', 'b'], ['b', 'a'], 'x'), 'b');
  assert.equal(boughtText('小盆栽', true), '已买到「小盆栽」。');
  assert.match(boughtText('小盆栽', false), /^已买到「小盆栽」。.*不在这个列表里/);
});

test('price steps: every price in exactly one, the edges below, together with the other filters', () => {
  const at = (price: number, over = {}) => priceBandOf({ price, payer: 'member', ...over });
  assert.deepEqual([1, 200, 201, 500, 501, 1000, 1001, 99_999].map(p => at(p)), ['to-200', 'to-200', 'to-500', 'to-500', 'to-1000', 'to-1000', 'above', 'above']);
  assert.equal(at(0, { payer: 'free' }), null);
  assert.equal(at(1500, { reward: true }), null, 'a reward has no price to pay');
  const sale = CATALOG.items.filter(i => !i.retired);
  assert.deepEqual(Object.fromEntries(PRICE_BANDS.map(b => [b.id, sale.filter(i => priceBandOf(i) === b.id).length])), COUNTS.prices);
  const rows = shelf('furniture');
  const cheap = filterShelf(rows, { ...NO_FILTER, price: 'to-200' });
  assert.ok(cheap.length > 0 && cheap.every(r => r.item.price <= 200 && !r.item.reward));
  const pantry = filterShelf(rows, { ...NO_FILTER, price: 'to-500', group: 'pantry', sort: 'price-up' });
  assert.ok(pantry.length > 0 && pantry.every(r => r.item.zone === 'pantry' && r.item.price > 200 && r.item.price <= 500));
  const all = PRICE_BANDS.reduce((n, b) => n + filterShelf(rows, { ...NO_FILTER, price: b.id }).length, 0);
  assert.equal(all, rows.filter(r => !r.item.reward).length, 'the steps leave no gap');
  assert.equal(filterShelf(rows, { ...NO_FILTER, price: 'above', affordable: true, query: '书' }).length, 0);
});

test('only steps with something in them are offered, none for a choice of one; an empty result names what is on', () => {
  assert.deepEqual(priceBandsOf(itemsForTab(CATALOG, 'apparel')).map(b => b.label), ['200 以内', '201–500']);
  assert.deepEqual(priceBandsOf(itemsForTab(CATALOG, 'room')), [], 'all of them above 1,000');
  assert.deepEqual(priceBandsOf(itemsForTab(CATALOG, 'character')), []);
  assert.equal(filterWords(NO_FILTER), '');
  assert.equal(filterWords({ ...NO_FILTER, query: '书', group: 'pantry', price: 'to-200', affordable: true, own: 'missing' }, '茶水'), '茶水、200 以内、买得起、还没有的');
  assert.equal(filterWords({ ...NO_FILTER, set: 'coder', own: 'owned', season: 'past' }, '', '程序员'), '套装「程序员」、已拥有、往季');
});

test('the lines drawn: each item at its own place, one current, a line known by its very items, what is being bought never dropped', () => {
  const rows = shelf('furniture');
  const at = (over: Partial<Parameters<typeof shelfPlan>[0]>) => shelfPlan({ rows, cols: 3, heights: new Map(), guess: 190, view: { top: 0, height: 800 }, current: 0, pinned: [], ...over });
  for (const cols of [1, 2, 3]) {
    const plan = at({ cols, current: 4, view: { top: 2000, height: 800 } });
    for (const line of plan.lines) for (const cell of line.cells) {
      assert.equal(rows[cell.index], cell.row, 'the number an arrow key goes by is the place in the list');
      assert.equal(cell.current, cell.index === 4);
    }
    assert.equal(plan.lines.flatMap(l => l.cells).filter(c => c.current).length, 1);
    assert.equal(plan.count, Math.ceil(rows.length / cols));
    assert.equal(new Set(plan.lines.map(l => l.key)).size, plan.lines.length);
  }
  const first = at({}).lines[0].key;
  assert.notEqual(at({ rows: rows.slice(1) }).lines[0].key, first, 'other items: another line');
  assert.notEqual(at({ cols: 1 }).lines[0].key, first);
  const drawn = (plan: ReturnType<typeof at>) => plan.lines.flatMap(l => l.cells.map(c => c.row.item.id));
  const far = rows.at(-1)!.item.id;
  assert.ok(!drawn(at({})).includes(far));
  assert.ok(drawn(at({ pinned: [null, far] })).includes(far));
  assert.ok(drawn(at({ current: rows.length - 1 })).includes(far));
  assert.ok(drawn(at({})).length < rows.length / 2);
});
