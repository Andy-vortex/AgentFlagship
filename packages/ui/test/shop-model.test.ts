import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import type { OwnedItem, WorldCatalog, WorldCatalogItem, WorldMemberProfile } from '@agent-office/shared';
import { CATALOG_COUNTS } from './fixtures/catalogCounts.ts';
import {
  CATALOG_OUTDATED_TEXT, SHOP_TABS, balanceAfterText, canStartPurchase, catalogOutdated, confirmText, itemsForTab, missingRequirements, ownedCountForItem, ownedCountText, payerFor, payerKindText,
  shopItemStatus, shopMembers, statusText, type ShopItemStatus,
} from '../src/components/world/shopModel.ts';

const CATALOG = JSON.parse(readFileSync(new URL('../../../crates/kernel/assets/world-catalog.json', import.meta.url), 'utf8')) as WorldCatalog;
const item = (id: string) => CATALOG.items.find(i => i.id === id) as WorldCatalogItem;
const own = (id: string, itemId: string, owner: OwnedItem['owner']): OwnedItem => ({ id, itemId, owner, acquiredAt: 1, ledgerId: 1 });

function member(agentId: string, over: Partial<WorldMemberProfile> = {}): WorldMemberProfile {
  return { agentId, displayName: null, characterKey: null, tonePreset: 'default', toneText: '', catchphrase: '', equipment: {}, revision: 0, updatedAt: null, known: true, ...over };
}

test('tabs: one per catalog category, in the order of CatalogCategory (人物、服装、个人装备、家具、装修、扩建、设施、宠物)', () => {
  assert.deepEqual(SHOP_TABS.map(t => t.label), ['人物', '服装', '个人装备', '家具', '装修', '扩建', '设施', '宠物']);
  assert.deepEqual(SHOP_TABS.map(t => t.id), ['character', 'apparel', 'gear', 'furniture', 'decor', 'room', 'facility', 'pet']);
  const counts = SHOP_TABS.map(t => itemsForTab(CATALOG, t.id).length);
  assert.deepEqual(counts, SHOP_TABS.map(t => CATALOG_COUNTS[t.id]));
  assert.equal(itemsForTab(null, 'apparel').length, 0);
});

test('order: clothes by slot then price; expansions by unlock order; ties by name then id', () => {
  const apparel = itemsForTab(CATALOG, 'apparel');
  const slots = apparel.map(i => i.slot);
  assert.deepEqual([...new Set(slots)], ['top', 'bottom', 'head', 'face', 'desk', 'hand']);
  const tops = apparel.filter(i => i.slot === 'top').map(i => i.price);
  assert.deepEqual(tops, [...tops].sort((a, b) => a - b));
  assert.deepEqual(itemsForTab(CATALOG, 'room').map(i => i.id), ['room.open-plan', 'room.lounge', 'room.meeting-room', 'room.rooftop', 'room.lobby', 'room.executive']);
  const same = itemsForTab({ items: [
    { ...item('furniture.books'), id: 'furniture.b', name: '书 B' },
    { ...item('furniture.books'), id: 'furniture.a', name: '书 B' },
    { ...item('furniture.books'), id: 'furniture.c', name: '书 A' },
  ] }, 'furniture');
  assert.deepEqual(same.map(i => i.id), ['furniture.c', 'furniture.a', 'furniture.b']);
});

test('retired items show only while somebody owns a copy', () => {
  const retired: WorldCatalog = { ...CATALOG, items: CATALOG.items.map(i => (i.id === 'apparel.head.cap-blue' ? { ...i, retired: true } : i)) };
  assert.ok(!itemsForTab(retired, 'apparel').some(i => i.id === 'apparel.head.cap-blue'));
  assert.ok(itemsForTab(retired, 'apparel', [own('own_1', 'apparel.head.cap-blue', 'member:a')]).some(i => i.id === 'apparel.head.cap-blue'));
});

test('who pays comes from the catalog: clothes from the member, the rest from the treasury, characters are free', () => {
  assert.deepEqual(payerFor(item('apparel.head.cap-blue'), 'a'), { kind: 'member', agentId: 'a' });
  assert.equal(payerFor(item('apparel.head.cap-blue'), null), null);
  assert.deepEqual(payerFor(item('furniture.books'), 'a'), { kind: 'treasury' });
  assert.deepEqual(payerFor(item('room.open-plan'), null), { kind: 'treasury' });
  assert.equal(payerFor(item('character.male-a'), 'a'), null);
  assert.deepEqual(['apparel.head.cap-blue', 'decor.wall.brick', 'character.male-a'].map(id => payerKindText(item(id))), ['成员钱包付', '公司金库付', '免费']);
});

test('item state for the chosen member: free, buyable, short of coins, owned, worn, locked, retired, no member', () => {
  const data = {
    catalog: CATALOG,
    members: { a: member('a', { equipment: { head: { ownedId: 'own_1', itemId: 'apparel.head.cap-blue', assetKey: 'head.cap.blue' } } }), b: member('b') },
    inventory: [own('own_1', 'apparel.head.cap-blue', 'member:a'), own('own_2', 'apparel.top.shirt-red', 'member:a')],
    balances: { treasury: 2500, members: { a: 100, b: 500 } },
  };
  const s = (id: string, m: string | null = 'a') => shopItemStatus(data, item(id), m);
  assert.deepEqual(s('character.male-a'), { kind: 'free' });
  assert.deepEqual(s('apparel.head.cap-blue'), { kind: 'equipped' });
  assert.deepEqual(s('apparel.top.shirt-red'), { kind: 'owned' });
  assert.deepEqual(s('apparel.head.cap-blue', 'b'), { kind: 'buyable' }, 'b does not own a copy');
  assert.deepEqual(s('apparel.head.headphones-black'), { kind: 'insufficient', short: 200 });
  assert.deepEqual(s('apparel.head.headphones-black', null), { kind: 'needMember' });
  assert.deepEqual(s('room.open-plan'), { kind: 'buyable' });
  assert.deepEqual(s('room.lounge'), { kind: 'locked', requires: ['大开间'] });
  assert.deepEqual(missingRequirements({ ...data, inventory: [...data.inventory, own('own_9', 'room.open-plan', 'treasury')] }, item('room.lounge')), []);
  const retired = { ...data, catalog: { ...CATALOG, items: CATALOG.items.map(i => (i.id === 'furniture.books' ? { ...i, retired: true } : i)) } };
  assert.deepEqual(shopItemStatus(retired, { ...item('furniture.books'), retired: true }, 'a'), { kind: 'retired' });
  // Furniture that stacks stays buyable until maxOwned.
  const two = { ...data, inventory: [own('own_5', 'furniture.speaker', 'treasury'), own('own_6', 'furniture.speaker', 'treasury')] };
  assert.deepEqual(shopItemStatus({ ...data, inventory: [own('own_5', 'furniture.speaker', 'treasury')] }, item('furniture.speaker'), 'a'), { kind: 'buyable' });
  assert.deepEqual(shopItemStatus(two, item('furniture.speaker'), 'a'), { kind: 'owned' });
});

test('the 买 button: only where a purchase can be tried; the kernel decides for short, and what is locked waits for its turn', () => {
  const cases: Array<[ShopItemStatus, boolean]> = [
    [{ kind: 'buyable' }, true], [{ kind: 'insufficient', short: 5 }, true], [{ kind: 'locked', requires: [] }, false], [{ kind: 'locked', requires: ['大开间'] }, false],
    [{ kind: 'free' }, false], [{ kind: 'owned' }, false], [{ kind: 'equipped' }, false], [{ kind: 'retired' }, false], [{ kind: 'needMember' }, false],
  ];
  for (const [status, can] of cases) assert.equal(canStartPurchase(status), can, status.kind);
});

test('words: state text, the confirmation line, never ¥ or $', () => {
  assert.equal(statusText({ kind: 'insufficient', short: 1800 }, '金币'), '余额不够，还差 1,800 金币');
  assert.equal(statusText({ kind: 'locked', requires: ['大开间', '休息区升级'] }, '金币'), '未解锁：先买「大开间」「休息区升级」');
  assert.equal(statusText({ kind: 'equipped' }, '金币'), '已拥有 · 正穿着');
  assert.equal(
    confirmText(item('apparel.head.cap-blue'), { kind: 'member', agentId: 'a' }, '小林', 230, '金币'),
    '用小林的钱包买「蓝色棒球帽」，120 金币。买后大约剩 110（以实际结算为准）。',
  );
  assert.equal(
    confirmText(item('apparel.head.cap-blue'), { kind: 'member', agentId: 'a' }, 'Claude Code', 230, '金币'),
    '用 Claude Code 的钱包买「蓝色棒球帽」，120 金币。买后大约剩 110（以实际结算为准）。',
  );
  assert.equal(confirmText(item('room.open-plan'), { kind: 'treasury' }, '公司金库', 12400, '金币'), '用公司金库买「大开间」，2,000 金币。买后大约剩 10,400（以实际结算为准）。');
  assert.match(confirmText(item('room.open-plan'), { kind: 'treasury' }, '公司金库', 500, '金币'), /还差 1,500；确认后以实际结算为准/);
  for (const t of SHOP_TABS) assert.doesNotMatch(t.note, /[¥$]/);
  // After buying: the kernel's balance, not an estimate; nothing for a duplicate answer.
  const balances = { treasury: 9000, members: { a: 77 } };
  assert.equal(balanceAfterText({ balances, duplicate: false }, { kind: 'member', agentId: 'a' }, '小林', '金币'), '小林的钱包现在 77 金币。');
  assert.equal(balanceAfterText({ balances, duplicate: false }, { kind: 'member', agentId: 'a' }, 'Claude Code', '金币'), 'Claude Code 的钱包现在 77 金币。');
  assert.equal(balanceAfterText({ balances, duplicate: false }, { kind: 'treasury' }, '公司金库', '金币'), '公司金库现在 9,000 金币。');
  assert.equal(balanceAfterText({ balances, duplicate: true }, { kind: 'treasury' }, '公司金库', '金币'), null);
  const panel = readFileSync(new URL('../src/components/world/ShopPanel.tsx', import.meta.url), 'utf8');
  assert.match(panel, /joinWithName\(\[memberName,\s*'的钱包'\]\)/);
});

test('catalog version changed: the snapshot names another version than the catalog on screen', () => {
  assert.equal(catalogOutdated({ catalog: CATALOG, catalogVersion: '2027.3' }), false);
  assert.equal(catalogOutdated({ catalog: CATALOG, catalogVersion: '2027.4' }), true);
  assert.equal(catalogOutdated({ catalog: null, catalogVersion: '2027.3' }), false);
  assert.match(CATALOG_OUTDATED_TEXT, /目录刚更新/);
});

test('owned count: stackable and member items count copies and format as 「已有 N 件」', () => {
  const inv = [
    own('own_1', 'furniture.speaker', 'treasury'),
    own('own_2', 'furniture.speaker', 'treasury'),
    own('own_3', 'apparel.head.cap-blue', 'member:a'),
  ];
  assert.equal(ownedCountForItem({ inventory: inv }, item('furniture.books'), 'a'), 0);
  assert.equal(ownedCountForItem({ inventory: inv }, item('furniture.speaker'), 'a'), 2);
  assert.equal(ownedCountForItem({ inventory: inv }, item('apparel.head.cap-blue'), 'a'), 1);
  assert.equal(ownedCountForItem({ inventory: inv }, item('apparel.head.cap-blue'), 'b'), 0);
  assert.equal(ownedCountForItem({ inventory: inv }, item('character.male-a'), 'a'), 0);
  assert.equal(ownedCountText(0), null);
  assert.equal(ownedCountText(1), '已有 1 件');
  assert.equal(ownedCountText(3), '已有 3 件');

  const panel = readFileSync(new URL('../src/components/world/ShopPanel.tsx', import.meta.url), 'utf8');
  const row = readFileSync(new URL('../src/components/world/ShopItemRow.tsx', import.meta.url), 'utf8');
  assert.match(panel, /ownedCountForItem\(/);
  assert.match(row, /ownedCountText\(/);
});

test('members to buy for: current members and known profiles by name; uninstalled ones left out', () => {
  const members = { a: member('a', { displayName: '小林' }), gone: member('gone', { known: false }), z: member('z') };
  const list = shopMembers(members, [{ id: 'a', displayName: 'Claude' }, { id: 'b', displayName: 'Codex' }, { id: 'c', displayName: 'Aider', installed: false }]);
  assert.deepEqual(list, [{ agentId: 'b', name: 'Codex' }, { agentId: 'z', name: 'z' }, { agentId: 'a', name: '小林（Claude）' }]);
});
