import assert from 'node:assert/strict';
import test from 'node:test';
import type { OwnedItem, WorldCatalog, WorldMemberProfile } from '@agent-office/shared';
import { choiceLabel, toggleStep, wardrobeSlots } from '../../src/office3d/logic/wardrobe.ts';

const catalog: Pick<WorldCatalog, 'items'> = { items: [
  { id: 'character.male-a', category: 'character', name: '男生 A', price: 0, payer: 'free', stackable: false, assetKey: 'character.male-a.default' },
  { id: 'character.old', category: 'character', name: '旧人物', price: 0, payer: 'free', stackable: false, assetKey: 'character.old.default', retired: true },
  { id: 'apparel.head.cap-blue', category: 'apparel', name: '蓝色棒球帽', price: 120, payer: 'member', slot: 'head', stackable: false, assetKey: 'head.cap.blue' },
  { id: 'apparel.head.crown', category: 'apparel', name: '皇冠', price: 900, payer: 'member', slot: 'head', stackable: false, assetKey: 'head.crown.gold' },
  { id: 'apparel.head.beanie', category: 'apparel', name: '毛线帽', price: 80, payer: 'member', slot: 'head', stackable: false, assetKey: 'head.beanie.red', retired: true },
  { id: 'apparel.top.shirt-red', category: 'apparel', name: '红色上衣', price: 120, payer: 'member', slot: 'top', stackable: false, assetKey: 'top.shirt.red' },
] };

const own = (id: string, itemId: string, agentId = 'a'): OwnedItem => ({ id, itemId, owner: `member:${agentId}`, acquiredAt: 1, ledgerId: 1 });

function member(over: Partial<WorldMemberProfile> = {}): WorldMemberProfile {
  return { agentId: 'a', displayName: null, characterKey: null, tonePreset: 'default', toneText: '', catchphrase: '', equipment: {}, revision: 0, updatedAt: null, known: true, ...over };
}

test('wardrobe: each slot lists what this member owns (not others), what is worn, and unowned items to try on', () => {
  const inventory = [own('own_1', 'apparel.head.cap-blue'), own('own_2', 'apparel.head.crown'), own('own_3', 'apparel.top.shirt-red', 'b'), own('own_4', 'apparel.head.beanie')];
  const members = { a: member({ equipment: { head: { ownedId: 'own_2', itemId: 'apparel.head.crown', assetKey: 'head.crown.gold' } } }) };
  const slots = wardrobeSlots({ members, inventory, catalog }, 'a');
  assert.deepEqual(slots.map(s => s.slot), ['top', 'bottom', 'head', 'face', 'desk']);
  const head = slots.find(s => s.slot === 'head')!;
  assert.deepEqual(head.owned.map(c => [c.itemId, c.equipped, c.drawable, c.retired]), [
    ['apparel.head.cap-blue', false, true, false],
    ['apparel.head.crown', true, false, false],
    ['apparel.head.beanie', false, true, true],
  ]);
  assert.equal(head.equipped?.ownedId, 'own_2');
  assert.deepEqual(head.tryOn, [], 'owned and retired items are not offered for trying on');
  const top = slots.find(s => s.slot === 'top')!;
  assert.deepEqual(top.owned, [], 'b owns the shirt, not a');
  assert.deepEqual(top.tryOn.map(c => c.itemId), ['apparel.top.shirt-red']);
  assert.equal(top.tryOn[0].ownedId, undefined);
  // No catalog yet: nothing to list, no crash.
  assert.deepEqual(wardrobeSlots({ members, inventory, catalog: null }, 'a').flatMap(s => s.owned), []);
});

test('clicking an owned item equips it; clicking the one worn takes it off', () => {
  const worn = { ownedId: 'own_1', itemId: 'x', assetKey: 'head.cap.blue' };
  assert.deepEqual(toggleStep('head', null, 'own_1'), { kind: 'equip', slot: 'head', ownedId: 'own_1' });
  assert.deepEqual(toggleStep('head', worn, 'own_2'), { kind: 'equip', slot: 'head', ownedId: 'own_2' });
  assert.deepEqual(toggleStep('head', worn, 'own_1'), { kind: 'unequip', slot: 'head' });
});

test('labels say the state in words, and warn when an item has no look yet', () => {
  const [cap, crown] = wardrobeSlots({ members: { a: member() }, inventory: [own('own_1', 'apparel.head.cap-blue'), own('own_2', 'apparel.head.crown')], catalog }, 'a')
    .find(s => s.slot === 'head')!.owned;
  assert.equal(choiceLabel(cap, 'head'), '头饰：蓝色棒球帽，点一下穿上');
  assert.match(choiceLabel(crown, 'head'), /还没有外观，穿上后先显示默认样子/);
  assert.match(choiceLabel({ ...cap, equipped: true }, 'head'), /正在穿，点一下换回默认/);
});

test('wardrobe: 手持, 椅子, 显示器 and 桌面 show only while there is something for them; gear is used, not worn', () => {
  const chair = { id: 'gear.chair.ergo', category: 'gear' as const, name: '人体工学椅', price: 300, payer: 'member' as const, slot: 'chair' as const, stackable: false, assetKey: 'chair.ergo.default' };
  const mug = { ...chair, id: 'apparel.hand.mug', category: 'apparel' as const, name: '马克杯', slot: 'hand' as const, assetKey: 'hand.mug.white' };
  const slotsOf = (items: WorldCatalog['items'], inventory: OwnedItem[] = [], over: Partial<WorldMemberProfile> = {}) =>
    wardrobeSlots({ members: { a: member(over) }, inventory, catalog: { items: [...catalog.items, ...items] } }, 'a');
  assert.deepEqual(slotsOf([chair, mug]).map(s => s.slot), ['top', 'bottom', 'head', 'face', 'desk', 'hand', 'chair']);
  assert.deepEqual(slotsOf([chair]).at(-1)!.tryOn.map(c => [c.itemId, c.drawable]), [[chair.id, false]]);
  // Retired: only for who has one, and it can still be taken off.
  const retired = { ...chair, retired: true };
  assert.deepEqual(slotsOf([retired]).map(s => s.slot), ['top', 'bottom', 'head', 'face', 'desk']);
  const using = slotsOf([retired], [own('own_1', chair.id)], { equipment: { chair: { ownedId: 'own_1', itemId: chair.id, assetKey: chair.assetKey } } }).at(-1)!;
  assert.deepEqual([using.slot, using.label, using.owned[0].equipped], ['chair', '椅子', true]);
  assert.equal(choiceLabel(using.owned[0], 'chair'), '椅子：人体工学椅，正在用，点一下换回默认（这件还没有外观，用上后先显示默认样子）');
});
