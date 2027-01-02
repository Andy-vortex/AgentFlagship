// Block SW-G: finding things in the shop. Search, filters and order; 往季; the sets; which rows of a long list are
// drawn; where the arrow keys go; what a screen reader hears; how wide the shop lies.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import type { OwnedItem, WorldCatalog, WorldCatalogItem } from '@agent-office/shared';
import {
  NO_FILTER, ROOM_BESIDE_WIDE, SHELF_GAP, filterCount, filterShelf, hitsElsewhere, isFiltering, pastLeftOut, setMatches, shelfKeyTarget, shelfOffsets, shelfRows, shelfWindow, shopSpread,
  type ShelfRow, type ShopFilter,
} from '../src/components/world/shopFilter.ts';
import {
  SHOP_TABS, canStartPurchase, itemsForTab, ownedCountForItem, setPreview, setProgressText, shopItemStatus, shopSets, spokenItem, statusText, type ShopTab,
} from '../src/components/world/shopModel.ts';
import { seasonReturnText, seasonState, seasonText, setProgress } from '../src/components/world/shopSeason.ts';
import { decorChoiceOf } from '../src/office3d/logic/itemPreview.ts';

const BUILT_IN = JSON.parse(readFileSync(new URL('../../../crates/kernel/assets/world-catalog.json', import.meta.url), 'utf8')) as WorldCatalog;
const COUNTS = JSON.parse(readFileSync(new URL('./fixtures/shop-counts.json', import.meta.url), 'utf8')) as typeof import('./fixtures/shop-counts.json');
const SEASONS: Record<string, WorldCatalogItem['availability']> = {
  'apparel.head.santa-hat-red': { from: '12-01', to: '01-10' }, 'apparel.head.pumpkin-hat-orange': { from: '10-15', to: '11-02' },
  'apparel.head.flower-crown-spring': { from: '03-01', to: '05-31' },
};
const SETS: Record<string, string[]> = {
  coder: ['apparel.head.headphones-black', 'apparel.top.hoodie-blue', 'apparel.hand.mug-coffee'],
  cafe: ['furniture.coffee-machine', 'apparel.hand.mug-coffee', 'decor.wall.brick'],
};
const CATALOG: WorldCatalog = {
  ...BUILT_IN,
  sets: [{ id: 'coder', name: '程序员', description: '写到忘了时间' }, { id: 'cafe', name: '咖啡馆' }, { id: 'empty', name: '空的' }],
  items: BUILT_IN.items.map(i => ({ ...i, availability: SEASONS[i.id], sets: Object.keys(SETS).filter(s => SETS[s].includes(i.id)) })),
};
const XMAS = { month: 12, day: 24 };
const own = (itemId: string, owner: OwnedItem['owner'], n = 1): OwnedItem => ({ id: `own_${itemId}_${owner}_${n}`, itemId, owner, acquiredAt: 1, ledgerId: 1 });

function shelf(tab: ShopTab, over: { inventory?: OwnedItem[]; wallet?: number; treasury?: number; catalog?: WorldCatalog } = {}): ShelfRow[] {
  const catalog = over.catalog ?? CATALOG;
  const data = { catalog, members: {}, inventory: over.inventory ?? [], balances: { treasury: over.treasury ?? 99_999, members: { a: over.wallet ?? 99_999 } } };
  return itemsForTab(catalog, tab, data.inventory).map(item => ({ item, status: shopItemStatus(data as never, item, 'a', XMAS), ownedCount: ownedCountForItem(data, item, 'a') }));
}
const f = (over: Partial<ShopFilter>): ShopFilter => ({ ...NO_FILTER, ...over });
const ids = (rows: readonly ShelfRow[]) => rows.map(r => r.item.id);

test('search: name, description, tag or kind; every word, any order, full-width and spaces do not matter', () => {
  const apparel = shelf('apparel');
  assert.deepEqual(ids(filterShelf(apparel, f({ query: '棒球帽' }))).sort(), COUNTS.searchCaps);
  assert.deepEqual(ids(filterShelf(apparel, f({ query: ' 帽 蓝色 棒球' }))), ['apparel.head.cap-blue']);
  const heads = filterShelf(apparel, f({ query: '头饰' }));
  assert.equal(heads.length, COUNTS.heads, 'by kind, and what is out of season is found too');
  const described = apparel.find(r => r.item.description)!;
  assert.ok(ids(filterShelf(apparel, f({ query: described.item.description!.slice(0, 4) }))).includes(described.item.id));
  const tagged = shelf('apparel', { catalog: { ...CATALOG, items: CATALOG.items.map(i => (i.id === 'apparel.head.cap-red' ? { ...i, tags: ['Ｆｅｓｔｉｖｅ'] } : i)) } });
  assert.deepEqual(ids(filterShelf(tagged, f({ query: 'fes TIVE' }))), ['apparel.head.cap-red']);
  assert.equal(filterShelf(apparel, f({ query: '没有这种东西' })).length, 0);
  assert.equal(filterShelf(apparel, f({ query: '   ' })).length, filterShelf(apparel, NO_FILTER).length, 'only spaces: no search');
});

test('filters: each by itself and together; 买得起 is the state the kernel\'s numbers give, not a sum made here', () => {
  const inventory = [own('apparel.head.cap-blue', 'member:a'), own('apparel.head.cap-red', 'member:b')];
  const rows = shelf('apparel', { inventory, wallet: 130 });
  assert.deepEqual(ids(filterShelf(rows, f({ own: 'owned' }))), ['apparel.head.cap-blue'], 'the other member\'s cap is not theirs');
  assert.ok(!ids(filterShelf(rows, f({ own: 'missing' }))).includes('apparel.head.cap-blue'));
  const cheap = filterShelf(rows, f({ affordable: true }));
  assert.ok(cheap.length > 0 && cheap.every(r => r.status.kind === 'buyable' && r.item.price <= 130));
  assert.ok(!ids(cheap).includes('apparel.head.cap-blue'), 'owned already: nothing to buy');
  assert.ok(!cheap.some(r => r.item.reward), 'a reward is not for sale however rich');
  const both = filterShelf(rows, f({ affordable: true, group: 'head', query: '棒球' }));
  assert.deepEqual(ids(both).sort(), ['apparel.head.cap-black', 'apparel.head.cap-mint', 'apparel.head.cap-red']);
  assert.deepEqual(ids(filterShelf(rows, f({ set: 'coder' }))).sort(), [...SETS.coder].sort());
  const locked = shelf('room', { treasury: 99_999 });
  assert.deepEqual(ids(filterShelf(locked, f({ affordable: true }))), ['room.open-plan'], 'locked rooms cannot be bought yet');
  // Stackable furniture: owned once, still buyable; 还没有的 hides it, 买得起 does not.
  const sofa = shelf('furniture', { inventory: [own('furniture.lounge-sofa', 'treasury')] });
  assert.ok(ids(filterShelf(sofa, f({ affordable: true }))).includes('furniture.lounge-sofa'));
  assert.ok(!ids(filterShelf(sofa, f({ own: 'missing' }))).includes('furniture.lounge-sofa'));
});

test('the item being bought stays on the shelf whatever the filters say, so its result is not lost', () => {
  const rows = shelf('apparel', { inventory: [own('apparel.head.cap-blue', 'member:a')], wallet: 0 });
  const wanted = f({ own: 'missing', affordable: true, query: '耳机' });
  assert.deepEqual(filterShelf(rows, wanted), []);
  assert.deepEqual(ids(filterShelf(rows, wanted, 'apparel.head.cap-blue')), ['apparel.head.cap-blue']);
});

test('order: by kind (the shelf\'s own), by price both ways, by name; out of season last in all of them', () => {
  const rows = shelf('apparel');
  assert.deepEqual(ids(filterShelf(rows, NO_FILTER)), ids(rows).filter(id => id !== 'apparel.head.pumpkin-hat-orange' && id !== 'apparel.head.flower-crown-spring'));
  for (const sort of ['price-up', 'price-down', 'name'] as const) {
    const list = filterShelf(rows, f({ sort, query: '帽' }));
    assert.equal(list.at(-1)!.item.id, 'apparel.head.pumpkin-hat-orange', sort);
    const prices = list.slice(0, -1).map(r => r.item.price);
    if (sort === 'price-up') assert.deepEqual(prices, [...prices].sort((a, b) => a - b));
    if (sort === 'price-down') assert.deepEqual(prices, [...prices].sort((a, b) => b - a));
  }
  assert.notDeepEqual(ids(filterShelf(rows, f({ sort: 'name' }))), ids(filterShelf(rows, NO_FILTER)));
  assert.equal(rows[0].item.id, itemsForTab(CATALOG, 'apparel')[0].id, 'sorting leaves the shelf itself alone');
});

test('往季: greyed with the month it comes back, never for sale, named under the list and found by search; owned it is just owned', () => {
  const rows = shelf('apparel');
  const pumpkin = rows.find(r => r.item.id === 'apparel.head.pumpkin-hat-orange')!;
  assert.deepEqual(pumpkin.status, { kind: 'outOfSeason', returns: '10 月再来' });
  assert.equal(statusText(pumpkin.status, '金币'), '过季了，10 月再来');
  assert.equal(canStartPurchase(pumpkin.status), false);
  assert.ok(!ids(filterShelf(rows, NO_FILTER)).includes(pumpkin.item.id));
  assert.deepEqual(ids(pastLeftOut(rows, NO_FILTER)).sort(), ['apparel.head.flower-crown-spring', 'apparel.head.pumpkin-hat-orange']);
  assert.deepEqual(ids(pastLeftOut(rows, f({ group: 'top' }))), [], 'only of the part that is looked at');
  assert.deepEqual(pastLeftOut(rows, f({ query: '帽' })), [], 'the search lists it already');
  assert.deepEqual(ids(filterShelf(rows, f({ season: 'past' }))).sort(), ids(pastLeftOut(rows, NO_FILTER)).sort());
  assert.deepEqual(ids(filterShelf(rows, f({ season: 'now' }))), ['apparel.head.santa-hat-red']);
  const mine = shelf('apparel', { inventory: [own('apparel.head.pumpkin-hat-orange', 'member:a')] });
  assert.equal(mine.find(r => r.item.id === pumpkin.item.id)!.status.kind, 'owned');
  assert.ok(ids(filterShelf(mine, NO_FILTER)).includes(pumpkin.item.id));
  // Without a day (the callers from before) nothing is out of season.
  const data = { catalog: CATALOG, members: {}, inventory: [], balances: { treasury: 0, members: { a: 999 } } };
  assert.equal(shopItemStatus(data as never, pumpkin.item, 'a').kind, 'buyable');
  assert.equal(shopItemStatus(data as never, pumpkin.item, null, XMAS).kind, 'outOfSeason');
});

test('seasons: both days count, over the new year too; the words', () => {
  const winter = { availability: { from: '12-01', to: '01-10' } };
  const at = (month: number, day: number) => seasonState(winter, { month, day }).kind;
  assert.deepEqual([at(11, 30), at(12, 1), at(12, 31), at(1, 1), at(1, 10), at(1, 11)], ['out', 'in', 'in', 'in', 'in', 'out']);
  assert.equal(seasonState({}, XMAS).kind, 'always');
  assert.equal(seasonText(winter), '12 月 1 日—1 月 10 日限定');
  assert.equal(seasonText({}), null);
  assert.equal(seasonReturnText(winter, { month: 6, day: 1 }), '12 月再来');
  assert.equal(seasonReturnText({ availability: { from: '12-25', to: '12-31' } }, XMAS), '12 月 25 日再来');
  assert.equal(seasonReturnText(winter, XMAS), null);
});

test('hits in the other tabs, by tab, only while searching', () => {
  const hits = hitsElsewhere(CATALOG, [], SHOP_TABS, 'apparel', '咖啡');
  assert.deepEqual(hits.map(h => h.id).includes('apparel'), false);
  const furniture = hits.find(h => h.id === 'furniture')!;
  assert.equal(furniture.count, filterShelf(shelf('furniture'), f({ query: '咖啡' })).length);
  assert.ok(furniture.count >= 2);
  assert.deepEqual(hitsElsewhere(CATALOG, [], SHOP_TABS, 'apparel', ' '), []);
});

test('how many filters are on: not the order, not the search', () => {
  assert.equal(filterCount(f({ sort: 'name', query: '帽', group: 'head' })), 0);
  assert.equal(filterCount(f({ affordable: true, own: 'missing', season: 'now', set: 'coder', price: 'to-200' })), 5);
  assert.equal(isFiltering(f({ sort: 'name' })), false);
  for (const one of [{ query: '帽' }, { group: 'head' }, { affordable: true }, { price: 'to-200' }] as const) assert.equal(isFiltering(f(one)), true);
});

test('sets: whose things count by who pays; a set without items is not shown; retired only for who has it; no price for the whole', () => {
  const inventory = [own('apparel.hand.mug-coffee', 'member:a', 1), own('apparel.top.hoodie-blue', 'member:b'), own('furniture.coffee-machine', 'treasury'), own('furniture.coffee-machine', 'treasury', 2)];
  const sets = shopSets(CATALOG, inventory, 'a');
  assert.deepEqual(sets.map(s => [s.id, s.progress.owned, s.progress.total, s.progress.complete]), [['coder', 1, 3, false], ['cafe', 2, 3, false]]);
  assert.deepEqual(shopSets(CATALOG, inventory, 'b').map(s => s.progress.owned), [1, 1]);
  assert.deepEqual(setProgress(CATALOG, inventory, 'cafe', null).missing, ['apparel.hand.mug-coffee', 'decor.wall.brick']);
  assert.equal(setProgressText(sets[0].progress), '已有 1 / 3 件');
  const all = shopSets(CATALOG, [...inventory, own('decor.wall.brick', 'treasury')], 'a')[1];
  assert.equal(setProgressText(all.progress), '集齐了，一共 3 件');
  const retired = { ...CATALOG, items: CATALOG.items.map(i => (i.id === 'apparel.top.hoodie-blue' ? { ...i, retired: true } : i)) };
  assert.equal(shopSets(retired, inventory, 'a')[0].items.length, 2);
  assert.equal(shopSets(retired, inventory, 'b')[0].items.length, 3);
  assert.deepEqual(shopSets({ ...CATALOG, sets: undefined }, inventory, 'a'), [], 'a catalog without sets: no 套装 at all');
  assert.ok(setMatches(sets[0], '忘了') && setMatches(sets[0], '耳机') && !setMatches(sets[0], '咖啡机'));
});

test('整套试穿 shows one thing for each place at once and names what it cannot show', () => {
  const item = (id: string) => CATALOG.items.find(i => i.id === id)!;
  const { shown, unseen } = setPreview(['apparel.head.headphones-black', 'apparel.head.cap-blue', 'apparel.top.hoodie-blue', 'decor.wall.brick', 'decor.window.stars', 'furniture.fridge'].map(item));
  assert.deepEqual(shown.map(p => (p.kind === 'look' ? p.place : p.slot)), ['head', 'top', 'wall', 'window']);
  assert.equal(shown[0].assetKey, item('apparel.head.headphones-black').assetKey);
  assert.deepEqual(unseen, ['蓝色棒球帽', '冰箱']);
  const inUse = { floor: { assetKey: 'floor-key' }, wall: { assetKey: 'wall-key' } };
  assert.deepEqual(decorChoiceOf(inUse, [{ slot: 'wall', assetKey: 'w' }, { slot: 'window', assetKey: 'v' }]), { floor: 'floor-key', wall: 'w', window: 'v' });
  assert.deepEqual(decorChoiceOf(inUse, []), { floor: 'floor-key', wall: 'wall-key' });
});

test('a long list: only the rows in view and a few around them are drawn, and always the ones to keep', () => {
  assert.deepEqual(shelfRows([1, 2, 3, 4, 5], 3), [[1, 2, 3], [4, 5]]);
  const offsets = shelfOffsets([100, undefined, 50], 80);
  assert.deepEqual(offsets, [0, 100 + SHELF_GAP, 100 + 80 + 2 * SHELF_GAP, 230 + 2 * SHELF_GAP]);
  assert.deepEqual(shelfOffsets([], 80), [0]);
  const long = shelfOffsets(Array.from({ length: 246 }, () => 90), 90);
  const step = 90 + SHELF_GAP;
  const middle = shelfWindow(long, 100 * step, 7 * step, [3, 245, -1, 999]);
  assert.ok(middle.length <= 7 + 2 * 4 + 1 + 2, String(middle.length));
  assert.deepEqual([middle[0], middle.at(-1)], [3, 245]);
  for (let i = 100; i < 107; i++) assert.ok(middle.includes(i), 'in view: ' + i);
  for (let top = 0; top < long.at(-1)!; top += 37) {
    const drawn = shelfWindow(long, top, 700);
    assert.ok(long[drawn[0]] <= top && long[drawn.at(-1)! + 1] >= Math.min(top + 700, long.at(-1)!), 'nothing blank at ' + top);
  }
  assert.deepEqual(shelfWindow([0], 0, 700), []);
});

test('arrow keys: up and down by lines, left and right only among tiles, no key falls off the ends', () => {
  const to = (key: string, at: number, cols: number) => shelfKeyTarget(key, at, 8, cols);
  assert.deepEqual([to('ArrowDown', 0, 1), to('ArrowDown', 7, 1), to('ArrowUp', 0, 1), to('ArrowRight', 0, 1)], [1, 7, 0, null]);
  assert.deepEqual([to('ArrowDown', 1, 3), to('ArrowDown', 5, 3), to('ArrowDown', 6, 3), to('ArrowUp', 4, 3), to('ArrowUp', 2, 3), to('ArrowRight', 7, 3), to('ArrowLeft', 3, 3)], [4, 7, 6, 1, 2, 7, 2]);
  assert.deepEqual([to('Home', 5, 3), to('End', 0, 3), to('PageDown', 0, 1), to('PageUp', 6, 1), to('x', 0, 1)], [0, 7, 5, 1, null]);
  assert.equal(shelfKeyTarget('Home', 0, 0, 1), null);
});

test('a screen reader hears the name, the kind, the price, who pays, the season and the state', () => {
  const item = (id: string) => CATALOG.items.find(i => i.id === id)!;
  assert.equal(spokenItem(item('apparel.head.cap-blue'), '可以买', 0, '金币'), '蓝色棒球帽，头饰，120 金币，成员钱包付，可以买');
  assert.equal(spokenItem(item('apparel.head.santa-hat-red'), '余额不够，还差 60 金币', 0, '金币'), '圣诞帽，头饰，260 金币，成员钱包付，12 月 1 日—1 月 10 日限定，余额不够，还差 60 金币');
  assert.equal(spokenItem(item('furniture.fridge'), '可以买', 2, '金币'), '冰箱，茶水，1,100 金币，公司金库付，可以买，已有 2 件');
  assert.equal(spokenItem(item('apparel.head.cap-blue'), '已拥有', 1, '金币'), '蓝色棒球帽，头饰，120 金币，成员钱包付，已拥有');
  assert.match(spokenItem(item('furniture.golden-sign'), '还差 3 次', 0, '金币'), /，不出售，还差 3 次$/);
  const free = CATALOG.items.find(i => i.payer === 'free')!;
  assert.equal(spokenItem(free, '免费，在换装里选用', 0, '金币'), `${free.name}，免费，在换装里选用`);
});

test('the wide shop: 3 tiles a line, 2 in a narrower view, not offered where it would gain nothing; it draws back for a try-on it would cover', () => {
  assert.deepEqual(shopSpread(true, 1440, false), { canWiden: true, wide: true, cols: 3 });
  assert.deepEqual(shopSpread(false, 1440, false), { canWiden: true, wide: false, cols: 1 });
  assert.deepEqual(shopSpread(true, 640, false), { canWiden: true, wide: true, cols: 2 });
  assert.deepEqual(shopSpread(true, 420, false), { canWiden: false, wide: false, cols: 1 });
  assert.equal(shopSpread(true, ROOM_BESIDE_WIDE - 1, true).wide, false);
  assert.equal(shopSpread(true, ROOM_BESIDE_WIDE, true).wide, true);
});

test('the panel asks the kernel about money: no price or balance is added up in the new parts, and the confirmation keeps its words', () => {
  const read = (name: string) => readFileSync(new URL('../src/components/world/' + name, import.meta.url), 'utf8');
  for (const name of ['shopFilter.ts', 'ShopFilters.tsx', 'ShopList.tsx', 'ShopSets.tsx', 'shopSeason.ts']) assert.doesNotMatch(read(name), /\.balances\b|shortfall|reduce\(/, name);
  assert.match(read('shopModel.ts'), /（以实际结算为准）/);
  assert.match(read('ShopPanel.tsx'), /filterShelf\(shelf, active, flowItem\)/);
});
