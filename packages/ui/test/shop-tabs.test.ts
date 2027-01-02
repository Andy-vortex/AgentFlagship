// Block U14: the shop's tabs for 个人装备 / 设施 / 宠物 show only while the catalog has something in them; hand-held
// things and gear can be put on since block K3 (U0), a slot this build does not know says 即将开放; milestone rewards
// are labelled, never offered for sale (and the fake kernel refuses them as the kernel does).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import type { OwnedItem, WorldCatalog, WorldCatalogItem, WorldMemberProfile } from '@agent-office/shared';
import { APPAREL_SLOTS, EQUIPMENT_SLOTS } from '@agent-office/shared/world';
import {
  SHOP_TABS, TABS_WHEN_STOCKED, canStartPurchase, equipRoute, equipSoonText, itemsForTab, itemsInGroup, paidByMember, purchaseFailure, rewardText, shopGroups, shopItemStatus, shownShopTabs, shownTab,
  statusText,
} from '../src/components/world/shopModel.ts';
import { itemIcon } from '../src/components/world/itemIcons.ts';
import { createHttpWorldAdapter, setWorldAdapter } from '../src/world/api.ts';
import { createFixtureWorld, FIXTURE_CATALOG } from '../src/world/fixture.ts';
import { useWorldStore } from '../src/world/store.ts';
import { CATALOG_COUNTS } from './fixtures/catalogCounts.ts';

const CATALOG = JSON.parse(readFileSync(new URL('../../../crates/kernel/assets/world-catalog.json', import.meta.url), 'utf8')) as WorldCatalog;
const COUNTS = JSON.parse(readFileSync(new URL('./fixtures/shop-counts.json', import.meta.url), 'utf8')) as typeof import('./fixtures/shop-counts.json');
const own = (id: string, itemId: string, owner: OwnedItem['owner']): OwnedItem => ({ id, itemId, owner, acquiredAt: 1, ledgerId: 1 });
const member = (agentId: string, over: Partial<WorldMemberProfile> = {}): WorldMemberProfile => (
  { agentId, displayName: null, characterKey: null, tonePreset: 'default', toneText: '', catchphrase: '', equipment: {}, revision: 0, updatedAt: null, known: true, ...over });

// Items of the new kinds, shaped as the kernel's catalog rules want them (category decides the payer).
const CHAIR: WorldCatalogItem = { id: 'gear.chair.ergonomic', category: 'gear', name: '人体工学椅', price: 300, payer: 'member', slot: 'chair', stackable: false, assetKey: 'chair.ergonomic.default' };
const MUG: WorldCatalogItem = { id: 'apparel.hand.mug-white', category: 'apparel', name: '白色马克杯', price: 80, payer: 'member', slot: 'hand', stackable: false, assetKey: 'hand.mug.white' };
const TEA: WorldCatalogItem = { id: 'facility.tea-room', category: 'facility', name: '茶水间', price: 1500, payer: 'treasury', stackable: false, assetKey: 'facility.tea-room.default' };
const CAT: WorldCatalogItem = { id: 'pet.cat-orange', category: 'pet', name: '橘猫', price: 800, payer: 'treasury', stackable: false, assetKey: 'pet.cat-orange.default' };
const CROWN: WorldCatalogItem = { id: 'apparel.head.crown-gold', category: 'apparel', name: '金色皇冠', price: 400, payer: 'member', slot: 'head', stackable: false, assetKey: 'head.crown.gold', reward: true };
const TROPHY: WorldCatalogItem = { id: 'furniture.trophy-100', category: 'furniture', name: '百单奖杯', price: 1500, payer: 'treasury', stackable: false, footprint: { w: 1, d: 1 }, assetKey: 'furniture.trophy-100.default', reward: true };
/** The catalog as far as it goes without gear, facilities and pets. */
const BARE: WorldCatalog = { ...CATALOG, items: CATALOG.items.filter(i => !['gear', 'facility', 'pet'].includes(i.category)) };
const withItems = (...items: WorldCatalogItem[]): WorldCatalog => ({ ...BARE, items: [...BARE.items, ...items] });

test('U1: 个人装备、设施、宠物 show only while the catalog lists something in them; the other five always show', () => {
  const ids = (c: WorldCatalog | null, inv: OwnedItem[] = []) => shownShopTabs(c, inv).map(t => t.id);
  assert.deepEqual([...TABS_WHEN_STOCKED].sort(), ['facility', 'gear', 'pet']);
  assert.deepEqual(ids(CATALOG), SHOP_TABS.map(t => t.id), 'today\'s catalog has something for all eight');
  assert.deepEqual(ids(BARE), ['character', 'apparel', 'furniture', 'decor', 'room'], 'nothing of the three kinds: the five tabs');
  assert.deepEqual(ids(null), ['character', 'apparel', 'furniture', 'decor', 'room'], 'no catalog yet: still the five');
  assert.deepEqual(ids(withItems(CHAIR)), ['character', 'apparel', 'gear', 'furniture', 'decor', 'room']);
  assert.deepEqual(ids(withItems(TEA, CAT)), ['character', 'apparel', 'furniture', 'decor', 'room', 'facility', 'pet']);
  assert.deepEqual(ids(withItems(CHAIR, TEA, CAT)), SHOP_TABS.map(t => t.id), 'all eight in SHOP_TABS order');
  // A retired pet nobody owns lists nothing, so its tab stays away; owned, it lists and the tab shows.
  const retiredCat = withItems({ ...CAT, retired: true });
  assert.deepEqual(ids(retiredCat), ['character', 'apparel', 'furniture', 'decor', 'room']);
  assert.deepEqual(ids(retiredCat, [own('own_1', CAT.id, 'treasury')]), ['character', 'apparel', 'furniture', 'decor', 'room', 'pet']);
});

test('U2: a tab asked for that is not shown falls back to 服装; gear is paid by the member like clothes', () => {
  const five = shownShopTabs(BARE);
  assert.equal(shownTab('pet', five), 'apparel');
  assert.equal(shownTab('gear', five), 'apparel');
  assert.equal(shownTab('room', five), 'room');
  assert.equal(shownTab('pet', shownShopTabs(withItems(CAT))), 'pet');
  assert.deepEqual(SHOP_TABS.map(t => [t.id, paidByMember(t.id)]), [
    ['character', false], ['apparel', true], ['gear', true], ['furniture', false], ['decor', false], ['room', false], ['facility', false], ['pet', false],
  ]);
});

test('U3: 「现在换上」 for all nine slots the equipment routes take; a slot this build does not know says 即将开放', async () => {
  for (const slot of APPAREL_SLOTS) assert.equal(equipRoute({ category: 'apparel', slot }), 'now', slot);
  assert.deepEqual(EQUIPMENT_SLOTS.filter(slot => !(APPAREL_SLOTS as readonly string[]).includes(slot)), ['hand', 'chair', 'monitor', 'deskset']);
  assert.equal(equipRoute(MUG), 'now');
  for (const slot of ['chair', 'monitor', 'deskset'] as const) assert.equal(equipRoute({ category: 'gear', slot }), 'now', slot);
  assert.equal(equipRoute({ category: 'gear', slot: 'lamp' as never }), 'soon', 'from a catalog newer than this build');
  assert.equal(equipRoute({ category: 'furniture' }), null);
  assert.equal(equipRoute({ category: 'apparel' }), null, 'no slot: nothing to wear it in');
  assert.equal(equipSoonText('hand'), '「手持」的穿戴即将开放：买到的先收着，开放后就能换上。');
  assert.equal(equipSoonText('lamp' as never), '「这个位置」的穿戴即将开放：买到的先收着，开放后就能换上。');
  // Why: the equipment routes take exactly these slots (block K3; the fake kernel as the kernel, world/equip.rs check_path).
  const fx = createFixtureWorld({ now: () => 1000 });
  const put = (slot: string) => fx.fetch('/api/world/members/claude/equipment/' + slot, { method: 'PUT', body: JSON.stringify({ ownedId: 'own_0000000000000001' }) });
  for (const slot of EQUIPMENT_SLOTS) assert.equal((await (await put(slot)).json() as { code: string }).code, 'OWNED_ITEM_NOT_FOUND', slot);
  const answer = await put('lamp');
  assert.equal(answer.status, 400);
  assert.equal((await answer.json() as { code: string }).code, 'INVALID_EQUIPMENT');
});

test('U4: a milestone reward is labelled 里程碑奖励 and never offered for sale; once owned it shows as owned', () => {
  const data = {
    catalog: withItems(CROWN, TROPHY),
    members: { a: member('a') },
    inventory: [] as OwnedItem[],
    balances: { treasury: 99_999, members: { a: 99_999 } },
  };
  assert.deepEqual(shopItemStatus(data, CROWN, 'a'), { kind: 'reward' }, 'rich enough, still not for sale');
  assert.deepEqual(shopItemStatus(data, CROWN, null), { kind: 'reward' }, 'nobody chosen: still a reward, not 先选给谁买');
  assert.deepEqual(shopItemStatus(data, TROPHY, 'a'), { kind: 'reward' });
  assert.equal(canStartPurchase({ kind: 'reward' }), false);
  assert.equal(statusText({ kind: 'reward' }, '金币'), '里程碑奖励：达成后自动发放，不能购买');
  const won = { ...data, inventory: [own('own_1', CROWN.id, 'member:a'), own('own_2', TROPHY.id, 'treasury')] };
  assert.deepEqual(shopItemStatus(won, CROWN, 'a'), { kind: 'owned' });
  assert.deepEqual(shopItemStatus(won, TROPHY, 'a'), { kind: 'owned' });
  const worn = { ...won, members: { a: member('a', { equipment: { head: { ownedId: 'own_1', itemId: CROWN.id, assetKey: CROWN.assetKey } } }) } };
  assert.deepEqual(shopItemStatus(worn, CROWN, 'a'), { kind: 'equipped' });
  // Not a reward: unchanged.
  assert.deepEqual(shopItemStatus(data, { ...CROWN, reward: undefined }, 'a'), { kind: 'buyable' });
});

test('U4b: gear in use says 正在用, clothes 正穿着; each only while it is in its slot', () => {
  const data = {
    catalog: withItems(CHAIR, MUG),
    members: { a: member('a', { equipment: { chair: { ownedId: 'own_1', itemId: CHAIR.id, assetKey: CHAIR.assetKey }, hand: { ownedId: 'own_2', itemId: MUG.id, assetKey: MUG.assetKey } } }) },
    inventory: [own('own_1', CHAIR.id, 'member:a'), own('own_2', MUG.id, 'member:a'), own('own_3', CHAIR.id, 'member:b')],
    balances: { treasury: 0, members: {} },
  };
  assert.equal(statusText(shopItemStatus(data, CHAIR, 'a'), '金币'), '已拥有 · 正在用');
  assert.equal(statusText(shopItemStatus(data, MUG, 'a'), '金币'), '已拥有 · 正穿着');
  assert.equal(statusText(shopItemStatus(data, CHAIR, 'b'), '金币'), '已拥有');
});

test('U5: the panel and the row use the U14 rules (tabs shown, equip only when the route takes it, reward badge, 即将开放 button)', () => {
  const panel = readFileSync(new URL('../src/components/world/ShopPanel.tsx', import.meta.url), 'utf8');
  const row = readFileSync(new URL('../src/components/world/ShopItemRow.tsx', import.meta.url), 'utf8');
  assert.match(panel, /shownShopTabs\(world\.catalog, world\.inventory\)/);
  assert.doesNotMatch(panel, /SHOP_TABS\.map\(/, 'the tab strip lists the shown tabs, not all eight');
  assert.match(panel, /onEquip=\{equipRoute\(item\) === 'now' \?/);
  assert.doesNotMatch(panel, /onEquip=\{item\.category === 'apparel'/);
  assert.match(panel, /const header = paidByMember\(tab\)/);
  assert.match(row, /status\.kind === 'reward' \? \(\s*<span className="o3d-shop-item__badge" data-testid="shop-reward">/);
  assert.match(row, /data-testid="shop-equip-soon" disabled/);
  assert.match(row, /穿上（即将开放）/);
});

test('U6: the fake kernel refuses a reward with ITEM_NOT_FOR_SALE (as the kernel), and the shop words it', async () => {
  useWorldStore.getState().reset();
  const fx = createFixtureWorld({ now: () => 1000, catalog: { ...FIXTURE_CATALOG, items: [...FIXTURE_CATALOG.items, { ...CROWN, price: 60 }] } });
  setWorldAdapter({ ...createHttpWorldAdapter(fx.fetch), subscribe: fx.subscribe });
  await useWorldStore.getState().load();
  await useWorldStore.getState().loadCatalog();
  const payer = { kind: 'member' as const, agentId: 'claude' };
  const outcome = await useWorldStore.getState().purchase(CROWN.id, payer);
  assert.equal(outcome.ok, false);
  if (outcome.ok) return;
  assert.equal(outcome.error.kind === 'world' ? outcome.error.code : outcome.error.kind, 'ITEM_NOT_FOR_SALE');
  const shown = purchaseFailure(outcome.error, { item: CROWN, data: useWorldStore.getState(), payer, currency: '金币' });
  assert.match(shown.headline, /里程碑奖励/);
  assert.equal(useWorldStore.getState().inventory.some(o => o.itemId === CROWN.id), false, 'nothing bought');
});

test('a milestone reward says how to get it: which milestone, for whom, and how much is still missing', () => {
  const item = (id: string) => CATALOG.items.find(i => i.id === id)!;
  const stats = (n: number) => ({ a: { deliveries: n }, b: { deliveries: 7 } });
  assert.equal(rewardText(item('furniture.opening-plaque'), stats(20)), '公司累计交付 50 次时送（里程碑「小有名气」）；还差 23 次');
  assert.equal(rewardText(item('apparel.desk.trophy-100'), stats(20)), '公司累计交付 100 次时送（里程碑「百单老店」），每位交付过的成员一件；还差 73 次');
  assert.equal(rewardText(item('apparel.desk.trophy-100'), stats(93)), '里程碑「百单老店」已达成：成员第一次交付后就会收到一件');
  assert.equal(rewardText(item('furniture.statue-1000'), {}), '公司累计交付 1000 次时送（里程碑「千单传奇」）；还差 1000 次');
  assert.equal(rewardText({ id: 'furniture.from-the-future' }, {}), statusText({ kind: 'reward' }, '金币'));
  // All four, and nothing else, are rewards; no purchase can be started for them.
  const rewards = CATALOG.items.filter(i => i.reward);
  assert.equal(rewards.length, COUNTS.rewards);
  for (const reward of rewards) {
    assert.match(rewardText(reward, {}), /里程碑「/, reward.id);
    const data = { catalog: CATALOG, members: {}, inventory: [], balances: { treasury: 99_999, members: { a: 99_999 } } };
    assert.equal(canStartPurchase(shopItemStatus(data as never, reward, 'a')), false, reward.id);
  }
});

test('a long tab can be narrowed: clothes by slot, furniture by zone, decor by place, each group with its count', () => {
  const groups = (tab: 'apparel' | 'furniture' | 'decor' | 'room' | 'character') => shopGroups(itemsForTab(CATALOG, tab)).map(g => `${g.label} ${g.count}`);
  assert.deepEqual(groups('apparel'), COUNTS.groups.apparel);
  assert.deepEqual(groups('furniture'), COUNTS.groups.furniture);
  assert.deepEqual(groups('decor'), COUNTS.groups.decor);
  assert.deepEqual([groups('room'), groups('character')], [[], []], 'nothing to choose between');
  const furniture = itemsForTab(CATALOG, 'furniture');
  assert.ok(itemsInGroup(furniture, 'pantry').every(i => i.zone === 'pantry'));
  assert.equal(itemsInGroup(furniture, 'pantry').length, COUNTS.pantry);
  assert.equal(itemsInGroup(furniture, null).length, CATALOG_COUNTS.furniture);
  assert.equal(itemsInGroup(furniture, 'hand').length, CATALOG_COUNTS.furniture, 'a group of another tab hides nothing');
});

test('the small picture beside an item is its own kind: no clothes, no gear, no furniture, no room, no pet without one, and a book is no cup', () => {
  const pictured = CATALOG.items.filter(i => !['character', 'decor'].includes(i.category));
  assert.deepEqual(pictured.filter(i => !itemIcon(i)).map(i => i.id), []);
  const same = (a: string, b: string) => itemIcon({ id: a }) === itemIcon({ id: b });
  assert.ok(!same('apparel.hand.book-red', 'apparel.hand.mug-coffee') && !same('furniture.floor-lamp', 'furniture.lounge-sofa') && !same('furniture.fridge', 'furniture.coffee-table'));
  assert.ok(!same('apparel.bottom.pants-denim', 'apparel.top.hoodie-blue'), 'trousers are no T-shirt');
  assert.ok(same('furniture.square-floor-lamp', 'furniture.floor-lamp') && same('furniture.corner-sofa', 'furniture.lounge-sofa'));
  const rooms = CATALOG.items.filter(i => i.category === 'room');
  assert.equal(new Set(rooms.map(itemIcon)).size, 6, 'each room its own');
  assert.equal(itemIcon({ id: 'pet.dragon' }), null, 'something newer than this build: the shop\'s general picture');
});
