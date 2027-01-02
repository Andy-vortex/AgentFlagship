// The shop and the wardrobe against the fake kernel (world/fixture.ts) through the real client and the
// world store: buy → equip → the look changes → take it off; every error code has Chinese copy; one
// purchase is one ledger entry and one balance change; two clicks buy once.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import type { WorldCatalog, WorldCatalogItem, WorldErrorCode } from '@agent-office/shared';
import { WORLD_ERROR_CODES, createHttpWorldAdapter, describeWorldFailure, setWorldAdapter, type WorldApiError } from '../src/world/api.ts';
import { createFixtureWorld, FIXTURE_CATALOG, type FixtureWorldOptions } from '../src/world/fixture.ts';
import { useWorldStore } from '../src/world/store.ts';
import { purchaseFailure, shopItemStatus } from '../src/components/world/shopModel.ts';
import { defaultAppearance, resolveAppearance } from '../src/office3d/logic/appearance.ts';
import { toggleStep, wardrobeSlots } from '../src/office3d/logic/wardrobe.ts';
import { planOfficeRoom } from '../src/office3d/logic/officePlan.ts';
import { companyFurniture } from '../src/office3d/logic/companyFurniture.ts';

const store = () => useWorldStore.getState();
const item = (id: string) => FIXTURE_CATALOG.items.find(i => i.id === id) as WorldCatalogItem;
const ME = { kind: 'member' as const, agentId: 'claude' };

async function install(options: FixtureWorldOptions = {}) {
  store().reset();
  const fx = createFixtureWorld({ now: () => 1000, ...options });
  const api = createHttpWorldAdapter(fx.fetch);
  setWorldAdapter({ ...api, subscribe: fx.subscribe });
  await store().load();
  await store().loadCatalog();
  return { fx, api };
}

const purchases = (fx: ReturnType<typeof createFixtureWorld>) => fx.requests.filter(r => r.method === 'POST' && r.path === '/api/world/purchases');

test('buy → equip → the look changes at once → take it off (fake kernel, real client and store)', async () => {
  const { fx, api } = await install();
  const before = store().balances.members.claude;
  assert.equal(before, 320, 'seeded: 240 + 80');
  const cap = item('apparel.head.cap-blue');
  assert.deepEqual(shopItemStatus(store(), cap, 'claude'), { kind: 'buyable' });

  const bought = await store().purchase(cap.id, ME);
  assert.ok(bought.ok);
  assert.equal(store().balances.members.claude, before - cap.price, 'the balance is the kernel’s, after one charge');
  const ledger = await api.getLedger({ agentId: 'claude' });
  assert.ok(ledger.ok);
  const bought2 = ledger.value.entries.filter(e => e.kind === 'purchase');
  assert.equal(bought2.length, 1, 'one ledger entry');
  assert.equal(bought2[0].memberDelta, -cap.price);
  assert.deepEqual(shopItemStatus(store(), cap, 'claude'), { kind: 'owned' });

  const head = wardrobeSlots(store(), 'claude').find(s => s.slot === 'head')!;
  assert.equal(head.owned.length, 1);
  const step = toggleStep('head', head.equipped, head.owned[0].ownedId!);
  assert.equal(step.kind, 'equip');
  const pending = store().equip('claude', 'head', head.owned[0].ownedId!);
  // Optimistic: the look already shows the cap before the kernel answers.
  assert.equal(resolveAppearance(store().members.claude, 'claude').head, 'head.cap.blue');
  assert.ok((await pending).ok);
  assert.equal(resolveAppearance(store().members.claude, 'claude').head, 'head.cap.blue');
  assert.deepEqual(shopItemStatus(store(), cap, 'claude'), { kind: 'equipped' });
  assert.equal(fx.snapshot().members.find(m => m.agentId === 'claude')!.equipment.head?.assetKey, 'head.cap.blue', 'stored by the kernel');

  const worn = wardrobeSlots(store(), 'claude').find(s => s.slot === 'head')!;
  assert.deepEqual(toggleStep('head', worn.equipped, worn.owned[0].ownedId!), { kind: 'unequip', slot: 'head' });
  assert.ok((await store().unequip('claude', 'head')).ok);
  assert.equal(resolveAppearance(store().members.claude, 'claude').head, null);
  assert.deepEqual(resolveAppearance(store().members.claude, 'claude'), defaultAppearance('claude'));
  assert.equal(store().balances.members.claude, before - cap.price, 'equipping is free');
});

test('an equip the kernel refuses rolls the look back', async () => {
  const { fx } = await install();
  const bought = await store().purchase('apparel.head.cap-blue', ME);
  assert.ok(bought.ok);
  fx.failNext('equip', 'before');
  const pending = store().equip('claude', 'head', bought.response.owned.id);
  assert.equal(resolveAppearance(store().members.claude, 'claude').head, 'head.cap.blue');
  const outcome = await pending;
  assert.equal(outcome.ok, false);
  assert.equal(resolveAppearance(store().members.claude, 'claude').head, null);
  if (!outcome.ok) assert.match(describeWorldFailure('equipItem', outcome.error).headline, /^换装失败：连不上本地服务/);
});

test('two clicks while the first is on its way buy once: one request, one entry, one charge', async () => {
  const { fx, api } = await install();
  const before = store().balances.members.claude;
  const first = store().purchase('apparel.face.glasses-round', ME);
  const second = store().purchase('apparel.face.glasses-round', ME);
  assert.equal(first, second, 'the same answer, not a second request');
  assert.ok(store().purchases['member:claude|apparel.face.glasses-round']?.inFlight);
  const [a, b] = await Promise.all([first, second]);
  assert.ok(a.ok && b.ok);
  assert.equal(purchases(fx).length, 1);
  assert.equal(store().balances.members.claude, before - 90);
  const ledger = await api.getLedger({ agentId: 'claude' });
  assert.ok(ledger.ok);
  assert.equal(ledger.value.entries.filter(e => e.kind === 'purchase').length, 1);
  assert.equal(store().inventory.filter(o => o.itemId === 'apparel.face.glasses-round').length, 1);
  // A network failure before the kernel saw it keeps the request id: the retry is the same purchase, charged once.
  fx.failNext('purchase', 'before');
  const lost = await store().purchase('apparel.top.shirt-red', ME);
  assert.equal(lost.ok, false);
  if (!lost.ok) {
    assert.equal(lost.retryable, true);
    assert.match(purchaseFailure(lost.error, { item: item('apparel.top.shirt-red'), data: store(), payer: ME, currency: '金币' }).detail ?? '', /不会重复扣钱/);
  }
  const retry = await store().purchase('apparel.top.shirt-red', ME);
  assert.ok(retry.ok);
  const ids = fx.requests.filter(r => r.path === '/api/world/purchases' && (r.body as { itemId: string }).itemId === 'apparel.top.shirt-red').map(r => (r.body as { requestId: string }).requestId);
  assert.equal(new Set(ids).size, 1, 'one request id for both tries');
  assert.equal(store().inventory.filter(o => o.itemId === 'apparel.top.shirt-red').length, 1);
  assert.equal(store().balances.members.claude, before - 90 - 120);
});

test('every world error code has its own Chinese copy (no fallback text)', () => {
  for (const code of WORLD_ERROR_CODES) {
    const error: WorldApiError = { kind: 'world', status: 409, code, message: 'detail' };
    const copy = describeWorldFailure('purchaseItem', error);
    assert.equal(copy.known, true, code);
    assert.match(copy.headline, /^购买失败：[\u4e00-\u9fff]/, code);
    assert.doesNotMatch(copy.headline, /内容已经变化，和这次操作冲突|请求没有成功/, code);
    assert.match(copy.hint, /[\u4e00-\u9fff]/, code);
  }
});

/** The failure the shop shows for a purchase the fake kernel refuses. */
async function refused(itemId: string, payer: typeof ME | { kind: 'treasury' } | { kind: 'member'; agentId: string }, expect: WorldErrorCode) {
  const outcome = await store().purchase(itemId, payer);
  assert.equal(outcome.ok, false, itemId);
  if (outcome.ok) throw new Error('bought');
  assert.equal(outcome.error.kind === 'world' ? outcome.error.code : outcome.error.kind, expect);
  const shown = { ...item(itemId) ?? { id: itemId, category: 'apparel', name: itemId, price: 0, payer: 'member', stackable: false, assetKey: 'x.y.z' } } as WorldCatalogItem;
  return purchaseFailure(outcome.error, { item: shown, data: store(), payer, currency: '金币' });
}

test('purchase failures from the fake kernel, with the design’s extra lines', async () => {
  await install();
  const funds = await refused('furniture.sofa', { kind: 'treasury' }, 'INSUFFICIENT_FUNDS');
  assert.match(funds.headline, /^购买失败：余额不够：余额 240，价格 600/);
  assert.equal(funds.detail, '余额不够，还差 360 金币。');
  const locked = await refused('room.expansion-2', { kind: 'treasury' }, 'ITEM_LOCKED');
  assert.match(locked.headline, /还没解锁/);
  assert.equal(locked.detail, '这件还没解锁：先买「第一次扩建」。');
  assert.ok((await store().purchase('apparel.head.cap-blue', ME)).ok);
  assert.match((await refused('apparel.head.cap-blue', ME, 'ALREADY_OWNED')).headline, /已经有这件了/);
  const retired = await refused('apparel.head.beanie', ME, 'ITEM_RETIRED');
  assert.match(retired.headline, /已经下架/);
  assert.equal(retired.refreshCatalog, true, 'an out-of-date shop reads the catalog again');
  assert.equal((await refused('furniture.plant', ME, 'PAYER_MISMATCH')).hint, '服装和个人装备由成员自己的钱包付，家具、装修、扩建、设施和宠物由金库付。');
  assert.match((await refused('apparel.none', ME, 'ITEM_NOT_FOUND')).headline, /商店里没有这件商品/);
  assert.match((await refused('character.male-a', ME, 'INVALID_PURCHASE')).headline, /这次购买的内容无效/);
  assert.match((await refused('apparel.head.cap-blue', { kind: 'member', agentId: 'ghost' }, 'MEMBER_NOT_FOUND')).headline, /这个成员已经不存在/);
});

test('OWNED_LIMIT and IDEMPOTENCY_KEY_REUSED come back with their copy', async () => {
  const { fx, api } = await install();
  fx.paySalaries('run-rich', Array.from({ length: 50 }, (_, i) => ({ taskId: 'r' + i, agentId: 'claude', baseTier: 3 as const })));
  await store().load();
  assert.ok(store().balances.treasury >= 1300);
  assert.ok((await store().purchase('furniture.sofa', { kind: 'treasury' })).ok);
  assert.ok((await store().purchase('furniture.sofa', { kind: 'treasury' })).ok);
  assert.match((await refused('furniture.sofa', { kind: 'treasury' }, 'OWNED_LIMIT')).headline, /已经买到上限/);
  const first = await api.purchase({ itemId: 'furniture.plant', payer: { kind: 'treasury' }, requestId: 'same-request-1' });
  assert.ok(first.ok);
  const reused = await api.purchase({ itemId: 'decor.floor-wood', payer: { kind: 'treasury' }, requestId: 'same-request-1' });
  assert.ok(!reused.ok);
  if (!reused.ok) assert.match(describeWorldFailure('purchaseItem', reused.error).hint, /重新点一次「买」/);
});

test('equip refusals and a corrupt ledger have their copy too', async () => {
  const { fx, api } = await install();
  const mine = await store().purchase('apparel.head.cap-blue', ME);
  assert.ok(mine.ok);
  const cases: Array<[Promise<Awaited<ReturnType<typeof api.equip>>>, RegExp]> = [
    [api.equip('codex', 'head', mine.response.owned.id), /这件物品不属于这个成员/],
    [api.equip('claude', 'top', mine.response.owned.id), /这件物品不是这个位置的/],
    [api.equip('claude', 'head', 'own_00000000000000ff'), /这件物品已经不在了/],
    [api.equip('claude', 'head', 'bad'), /这件物品装不到这个位置/],
  ];
  for (const [call, copy] of cases) {
    const r = await call;
    assert.ok(!r.ok);
    if (!r.ok) assert.match(describeWorldFailure('equipItem', r.error).headline, copy);
  }
  fx.setCorrupt(true);
  store().reset();
  setWorldAdapter({ ...createHttpWorldAdapter(fx.fetch), subscribe: fx.subscribe });
  await store().load();
  assert.equal(store().status, 'error');
  assert.match(describeWorldFailure('loadWorld', store().error!).headline, /^加载小世界失败：小世界的账本和余额对不上，暂时停用/);
});

test('a snapshot with a newer catalog version reads the catalog again', async () => {
  const { fx } = await install();
  let catalogReads = fx.requests.filter(r => r.path === '/api/world/catalog').length;
  assert.equal(catalogReads, 1);
  // The store holds an older catalog than the one the snapshot names.
  useWorldStore.setState({ catalog: { ...FIXTURE_CATALOG, version: 'fixture.0' } });
  await store().load();
  await new Promise(r => setTimeout(r, 0));
  catalogReads = fx.requests.filter(r => r.path === '/api/world/catalog').length;
  assert.equal(catalogReads, 2);
  assert.equal(store().catalog?.version, FIXTURE_CATALOG.version);
});

test('with the kernel catalog 2027.1: expansions unlock in order; furniture goes to the store room, placeable only with a model', async () => {
  const catalog = JSON.parse(readFileSync(new URL('../../../crates/kernel/assets/world-catalog.json', import.meta.url), 'utf8')) as WorldCatalog;
  const { fx } = await install({ catalog });
  fx.paySalaries('run-rich', Array.from({ length: 300 }, (_, i) => ({ taskId: 'r' + i, agentId: 'claude', baseTier: 3 as const })));
  await store().load();
  const TREASURY = { kind: 'treasury' as const };
  const find = (id: string) => store().catalog!.items.find(i => i.id === id)!;
  assert.equal(shopItemStatus(store(), find('room.lounge'), null).kind, 'locked');
  assert.ok((await store().purchase('room.open-plan', TREASURY)).ok);
  assert.equal(shopItemStatus(store(), find('room.lounge'), null).kind, 'buyable');
  assert.ok((await store().purchase('furniture.kitchen-bar', TREASURY)).ok);
  assert.ok((await store().purchase('furniture.radio', TREASURY)).ok);
  const rows = companyFurniture(store().inventory, store().catalog, [], planOfficeRoom(null, 2));
  assert.deepEqual(rows.map(r => [r.item.id, r.model !== null, r.placement]), [['furniture.kitchen-bar', true, null], ['furniture.radio', true, null]]);
});
