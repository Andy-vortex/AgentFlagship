// The fake kernel's layout routes answer as crates/kernel/src/world/layout.rs: the same refusals in the same order,
// the same free cells per level, one event per real change; and its milestones follow the K4 contract.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import type { WorldServerEvent } from '@agent-office/shared';
import { EQUIPMENT_SLOTS, MAX_FURNITURE_PLACEMENTS, MILESTONES } from '@agent-office/shared/world';
import { ROOM_CHAIN } from '../src/office3d/logic/officeWorld.ts';
import type { OfficeLevel } from '../src/office3d/logic/officePlan.ts';
import { createHttpWorldAdapter, type WorldResult } from '../src/world/api.ts';
import { FIXTURE_CATALOG, FIXTURE_ROOM_CHAIN, createFixtureWorld, type FixtureWorldOptions } from '../src/world/fixture.ts';
import { cellFree } from '../src/world/fixtureGrid.ts';

const treasury = { kind: 'treasury' as const };

function setup(options: FixtureWorldOptions = {}) {
  const fx = createFixtureWorld({ seed: false, agents: ['a', 'b'], now: () => 1000, ...options });
  const api = createHttpWorldAdapter(fx.fetch);
  const events: WorldServerEvent[] = [];
  fx.subscribe((e) => events.push(e));
  let n = 0;
  const pay = (times = 1) => fx.paySalaries('run-' + (n += 1), Array.from({ length: times }, (_, i) => ({ taskId: 't' + i, agentId: 'a', baseTier: 3 as const })));
  const buy = async (itemId: string, agentId?: string) =>
    value(await api.purchase({ itemId, payer: agentId ? { kind: 'member', agentId } : treasury, requestId: 'request-' + (n += 1) })).owned.id;
  return { fx, api, events, pay, buy };
}

function value<T>(r: WorldResult<T>): T {
  assert.ok(r.ok, r.ok ? '' : JSON.stringify(r.error));
  return r.value;
}

const code = (r: WorldResult<unknown>) => (r.ok ? 'ok' : r.error.kind === 'world' ? `${r.error.status} ${r.error.code}` : r.error.kind);

test('fixture layout: the free cells of every level are the kernel\'s (office-grid.json)', () => {
  const table = JSON.parse(readFileSync(new URL('../../../crates/kernel/assets/office-grid.json', import.meta.url), 'utf8')) as {
    levels: Array<{ level: OfficeLevel; cols: number; rows: number; cells: string[] }>;
  };
  assert.equal(table.levels.length, 7);
  for (const { level, cols, rows, cells } of table.levels) {
    // One cell beyond each edge too: outside the building nothing is free.
    for (let row = -1; row <= rows; row++) {
      for (let col = -1; col <= cols; col++) assert.equal(cellFree(level, col, row), cells[row]?.[col] === '.', `level ${level}, ${col},${row}`);
    }
  }
  assert.deepEqual(FIXTURE_ROOM_CHAIN, ROOM_CHAIN);
});

test('fixture layout: put out, move, put away; one event per real change with the same layout as the answer', async () => {
  const { api, events, pay, buy } = setup();
  pay(30);
  const [plant, sofa] = [await buy('furniture.plant'), await buy('furniture.sofa')];
  assert.deepEqual(value(await api.getWorld()).layout, { level: 0, placements: [], decor: {}, revision: 0 });
  events.length = 0;
  const first = value(await api.placeFurniture(plant, { col: 0, row: 10, rotation: 0, revision: 0 })).layout;
  assert.deepEqual(first, { level: 0, placements: [{ ownedId: plant, itemId: 'furniture.plant', col: 0, row: 10, rotation: 0 }], decor: {}, revision: 1 });
  assert.deepEqual(events, [{ type: 'WORLD_LAYOUT_UPDATED', layout: first }]);
  assert.equal(value(await api.placeFurniture(plant, { col: 0, row: 10, rotation: 0, revision: 0 })).layout.revision, 1, 'already exactly there: 200 whatever the revision');
  assert.equal(code(await api.placeFurniture(plant, { col: 1, row: 10, rotation: 0, revision: 0 })), '409 LAYOUT_CONFLICT');
  value(await api.placeFurniture(sofa, { col: 4, row: 10, rotation: 90, revision: 1 }));
  const moved = value(await api.placeFurniture(plant, { col: 1, row: 10, rotation: 270, revision: 2 })).layout;
  assert.deepEqual(moved.placements.map((p) => p.ownedId), [plant, sofa], 'a moved piece keeps its turn in the list');
  assert.equal(code(await api.putAwayFurniture(plant, 2)), '409 LAYOUT_CONFLICT');
  assert.equal(value(await api.putAwayFurniture(plant, 3)).layout.revision, 4);
  assert.equal(value(await api.putAwayFurniture(plant, 3)).layout.revision, 4, 'not there: nothing changes even with stale revision');
  assert.equal(events.length, 4);
});

test('fixture layout: every refusal, in the kernel\'s order, changes nothing', async () => {
  const { api, events, pay, buy } = setup({ catalog: { ...FIXTURE_CATALOG, items: FIXTURE_CATALOG.items.map((i) => (i.id === 'furniture.plant' ? { ...i, price: 1 } : i)) } });
  pay(60);
  const [sofa, wood, cap] = [await buy('furniture.sofa'), await buy('decor.floor-wood'), await buy('apparel.head.cap-blue', 'a')];
  events.length = 0;
  const at = { col: 0, row: 10, rotation: 0 as const, revision: 0 };
  assert.equal(code(await api.placeFurniture('own_x', at)), '400 INVALID_LAYOUT');
  assert.equal(code(await api.placeFurniture(sofa, { ...at, col: 0.5 })), '400 INVALID_LAYOUT');
  assert.equal(code(await api.placeFurniture(sofa, { ...at, rotation: 45 as never })), '400 INVALID_LAYOUT');
  assert.equal(code(await api.placeFurniture(sofa, { ...at, revision: -1 })), '400 INVALID_LAYOUT');
  assert.equal(code(await api.placeFurniture('own_00000000000000ff', at)), '404 OWNED_ITEM_NOT_FOUND');
  assert.equal(code(await api.placeFurniture(cap, at)), '400 NOT_PLACEABLE');
  assert.equal(code(await api.placeFurniture(wood, at)), '400 NOT_PLACEABLE');
  assert.equal(code(await api.placeFurniture(sofa, { ...at, col: 99, revision: 7 })), '409 LAYOUT_CONFLICT', 'the revision comes before the room');
  assert.equal(code(await api.placeFurniture(sofa, { ...at, col: 17 })), '409 PLACEMENT_OUT_OF_ROOM', 'two cells wide at the last column');
  assert.equal(code(await api.placeFurniture(sofa, { ...at, row: 0 })), '409 PLACEMENT_OUT_OF_ROOM', 'on built-in furniture');
  assert.equal(code(await api.chooseDecor('roof' as never, wood, 0)), '400 INVALID_LAYOUT');
  assert.equal(code(await api.chooseDecor('floor', 'own_x', 0)), '400 INVALID_LAYOUT');
  assert.equal(code(await api.chooseDecor('floor', wood, -1)), '400 INVALID_LAYOUT');
  assert.equal(code(await api.chooseDecor('floor', 'own_00000000000000ff', 0)), '404 OWNED_ITEM_NOT_FOUND');
  assert.equal(code(await api.chooseDecor('wall', wood, 0)), '400 DECOR_SLOT_MISMATCH');
  assert.equal(code(await api.chooseDecor('floor', sofa, 0)), '400 DECOR_SLOT_MISMATCH');
  assert.equal(code(await api.clearDecor('roof' as never, 0)), '400 INVALID_LAYOUT');
  assert.equal(code(await api.clearDecor('floor', -1)), '400 INVALID_LAYOUT');
  assert.equal(code(await api.putAwayFurniture(sofa, -1)), '400 INVALID_LAYOUT');
  assert.deepEqual(events, []);
  assert.equal(value(await api.getWorld()).layout.revision, 0);
  // The limit counts pieces that stand; one that stands can still be moved.
  let revision = 0;
  const ids: string[] = [];
  for (let i = 0; i < MAX_FURNITURE_PLACEMENTS; i++) {
    ids.push(await buy('furniture.plant'));
    revision = value(await api.placeFurniture(ids[i], { col: 0, row: 10, rotation: 0, revision })).layout.revision;
  }
  assert.equal(code(await api.placeFurniture(sofa, { ...at, revision })), '409 PLACEMENT_LIMIT');
  assert.equal(code(await api.placeFurniture(ids[0], { col: 1, row: 10, rotation: 0, revision })), 'ok');
});

test('fixture layout: decor is chosen, kept and cleared; all nine slots can be worn', async () => {
  const { api, events, pay, buy } = setup();
  pay(40);
  const wood = await buy('decor.floor-wood');
  events.length = 0;
  assert.equal(code(await api.chooseDecor('floor', wood, 1)), '409 LAYOUT_CONFLICT');
  const on = value(await api.chooseDecor('floor', wood, 0)).layout;
  assert.deepEqual([on.decor, on.revision], [{ floor: { ownedId: wood, itemId: 'decor.floor-wood', assetKey: 'decor.floor.wood' } }, 1]);
  assert.equal(value(await api.chooseDecor('floor', wood, 0)).layout.revision, 1, 'already there: retry with stale revision succeeds');
  assert.equal(code(await api.clearDecor('floor', 0)), '409 LAYOUT_CONFLICT');
  assert.deepEqual(value(await api.clearDecor('floor', 1)).layout, { level: 0, placements: [], decor: {}, revision: 2 });
  assert.equal(value(await api.clearDecor('floor', 1)).layout.revision, 2, 'already default: retry with stale revision succeeds');
  assert.equal(events.length, 2);
  for (const slot of EQUIPMENT_SLOTS) {
    const item = FIXTURE_CATALOG.items.find((i) => i.slot === slot && !i.retired)!;
    assert.ok(item, 'the offline page sells something for ' + slot);
    const owned = await buy(item.id, 'a');
    assert.equal(value(await api.equip('a', slot, owned)).member.equipment[slot]?.ownedId, owned, slot);
  }
});

test('fixture milestones: reached once; the coins and items come in LEDGER_APPENDED, before WORLD_MILESTONE', async () => {
  const reward = { id: 'furniture.opening-plaque', category: 'furniture' as const, name: '开业纪念牌', price: 500, payer: 'treasury' as const, stackable: false, reward: true, footprint: { w: 1, d: 1 }, assetKey: 'furniture.plant.green' };
  const { fx, api, events, pay } = setup({ milestones: true, catalog: { ...FIXTURE_CATALOG, items: [...FIXTURE_CATALOG.items, reward] } });
  pay();
  assert.deepEqual(events.map((e) => e.type), ['LEDGER_APPENDED', 'WORLD_MILESTONE']);
  const [ledger, told] = events as [Extract<WorldServerEvent, { type: 'LEDGER_APPENDED' }>, Extract<WorldServerEvent, { type: 'WORLD_MILESTONE' }>];
  assert.deepEqual(ledger.entries.map((e) => [e.kind, e.treasuryDelta, e.bonus?.milestoneId]), [['salary', 60, undefined], ['bonus', 200, 'delivery-1'], ['bonus', 300, 'tier3-clean-1']]);
  assert.equal(ledger.balances.treasury, 560);
  assert.deepEqual(told.milestones.map((m) => [m.id, m.agentId, m.bonus, m.backfilled]), [
    ['delivery-1', null, 200, false], ['tier3-clean-1', null, 300, false], ['member-delivery-1', 'a', 0, false], ['member-clean-1', 'a', 0, false],
  ]);
  events.length = 0;
  pay(49);
  const item = (events[0] as typeof ledger).acquired;
  assert.deepEqual(item?.map((o) => [o.itemId, o.owner]), [[reward.id, 'treasury']]);
  assert.deepEqual((events[0] as typeof ledger).entries.filter((e) => e.kind === 'reward').map((e) => [e.agentId, e.gross, e.treasuryDelta, e.reward?.milestoneId]), [[null, 500, 0, 'delivery-50']]);
  const snap = value(await api.getWorld());
  assert.deepEqual(snap.memberStats.a, { deliveries: 50, cleanTier3: 50, reworkedDelivered: 0, firstPaidAt: 1000, joinedAt: null,
    badges: ['member-delivery-1', 'member-clean-1', 'member-delivery-10', 'member-delivery-50', 'member-clean-10'] });
  assert.ok(snap.milestones.every((m) => MILESTONES.some((d) => d.id === m.id)));
  assert.equal(new Set(snap.milestones.map((m) => m.id + m.agentId)).size, snap.milestones.length);
  events.length = 0;
  fx.setAgents(['a', 'b', 'c', 'd', 'e']);
  assert.deepEqual(events.map((e) => (e.type === 'WORLD_MILESTONE' ? e.milestones.map((m) => m.id) : e.type)), [['team-5']]);
});
