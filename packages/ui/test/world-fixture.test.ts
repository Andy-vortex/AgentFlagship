import assert from 'node:assert/strict';
import test from 'node:test';
import type { WorldServerEvent } from '@agent-office/shared';
import type { WorldResult } from '../src/world/api.ts';
import type { FixtureWorldOptions } from '../src/world/fixture.ts';
import { createHttpWorldAdapter } from '../src/world/api.ts';
import { FIXTURE_CATALOG, createFixtureWorld } from '../src/world/fixture.ts';

function setup(options: FixtureWorldOptions = {}) {
  const fx = createFixtureWorld({ seed: false, agents: ['a', 'b'], now: () => 1000, ...options });
  const api = createHttpWorldAdapter(fx.fetch);
  const events: WorldServerEvent[] = [];
  fx.subscribe((e) => events.push(e));
  return { fx, api, events };
}

function code<T>(r: WorldResult<T>) {
  if (r.ok) return 'ok';
  return r.error.kind === 'world' ? `${r.error.status} ${r.error.code}` : r.error.kind;
}

function value<T>(r: WorldResult<T>): T {
  assert.ok(r.ok, JSON.stringify(r));
  return r.value;
}

const member = (agentId: string) => ({ kind: 'member' as const, agentId });
const treasury = { kind: 'treasury' as const };

test('fixture: a fresh world has the default profile, current members, no money', async () => {
  const { api } = setup();
  const snap = value(await api.getWorld());
  assert.equal(snap.world.displayName, '我的办公室');
  assert.equal(snap.world.revision, 1);
  assert.deepEqual(snap.members.map((m) => [m.agentId, m.revision, m.known, m.displayName]), [['a', 0, true, null], ['b', 0, true, null]]);
  assert.deepEqual(snap.balances, { treasury: 0, members: {} });
  assert.deepEqual(snap.inventory, []);
  assert.equal(snap.catalogVersion, FIXTURE_CATALOG.version);
  assert.equal(snap.ledgerHead, 0, 'an empty ledger');
  assert.deepEqual(value(await api.getCatalog()), FIXTURE_CATALOG);
});

test('fixture: the default seed pays salaries so the shop can be tried', async () => {
  const fx = createFixtureWorld();
  const snap = value(await createHttpWorldAdapter(fx.fetch).getWorld());
  assert.ok(snap.balances.treasury > 0);
  assert.ok(Object.values(snap.balances.members).every((v) => v > 0));
  assert.equal(fx.emitted.length, 0, 'seeding emits nothing');
});

test('fixture catalog: follows the catalog rules of the data draft (6.2)', () => {
  const ids = new Set<string>();
  for (const item of FIXTURE_CATALOG.items) {
    assert.ok(!ids.has(item.id), 'unique ' + item.id);
    ids.add(item.id);
    assert.match(item.id, /^[a-z0-9]+(\.[a-z0-9-]+)+$/);
    assert.match(item.assetKey, /^[a-z0-9]+(\.[a-z0-9-]+)+$/);
    assert.ok(Number.isInteger(item.price) && item.price >= 0 && item.price <= 100000);
    if (item.payer === 'free') assert.equal(item.price, 0);
    else assert.ok(item.price > 0 && item.price % 10 === 0, item.id);
    if (item.category === 'apparel') assert.ok(item.slot, item.id);
    if (item.category === 'character') assert.equal(item.payer, 'free');
    for (const r of item.requires ?? []) assert.equal(FIXTURE_CATALOG.items.find((i) => i.id === r)?.payer, 'treasury');
  }
});

test('fixture payroll: tiers, rework floor, the 20% treasury share, one event per run', async () => {
  const { fx, api, events } = setup();
  const entries = fx.paySalaries('run-1', [
    { taskId: 't1', agentId: 'a', baseTier: 3 },
    { taskId: 't2', agentId: 'b', baseTier: 2, reworkCount: 2 },
    { taskId: 't3', agentId: 'a', baseTier: 3, reworkCount: 1 },
  ]);
  assert.deepEqual(entries.map((e) => [e.gross, e.memberDelta, e.treasuryDelta, e.salary?.finalTier]), [
    [300, 240, 60, 3], [100, 80, 20, 1], [200, 160, 40, 2],
  ]);
  assert.equal(events.length, 1);
  assert.equal(events[0].type, 'LEDGER_APPENDED');
  assert.deepEqual(events[0].type === 'LEDGER_APPENDED' && events[0].balances, { treasury: 120, members: { a: 400, b: 80 } });
  assert.deepEqual(fx.paySalaries('run-1', [{ taskId: 't1', agentId: 'a', baseTier: 3 }]), [], 'same task twice: nothing');
  assert.equal(events.length, 1);
  const snap = value(await api.getWorld());
  assert.deepEqual(snap.balances, { treasury: 120, members: { a: 400, b: 80 } });
  assert.equal(snap.ledgerHead, 3, 'the highest ledger id in the snapshot');
});

test('fixture world profile: trims, validates, bumps revision, 409 on a stale revision', async () => {
  const { api, events } = setup();
  assert.equal(code(await api.updateWorldProfile({ displayName: '  ' })), '400 INVALID_WORLD_PROFILE');
  assert.equal(code(await api.updateWorldProfile({ displayName: 'x'.repeat(25) })), '400 INVALID_WORLD_PROFILE');
  assert.equal(code(await api.updateWorldProfile({ displayName: 'a\u202Eb' })), '400 INVALID_WORLD_PROFILE');
  assert.equal(code(await api.updateWorldProfile({ displayName: 'a\nb' })), '400 INVALID_WORLD_PROFILE');
  const ok = value(await api.updateWorldProfile({ displayName: ' 小屋 ', revision: 1 }));
  assert.deepEqual([ok.world.displayName, ok.world.revision], ['小屋', 2]);
  assert.equal(code(await api.updateWorldProfile({ displayName: '别处', revision: 1 })), '409 REVISION_CONFLICT');
  value(await api.updateWorldProfile({ displayName: '无版本号覆盖' }));
  assert.deepEqual(events.map((e) => e.type), ['WORLD_PROFILE_UPDATED', 'WORLD_PROFILE_UPDATED']);
  assert.equal(code(await api.updateWorldProfile({ displayName: '😀'.repeat(24) })), 'ok', 'counts characters, not UTF-16 units');
  const padded = value(await api.updateWorldProfile({ displayName: '  ' + 'x'.repeat(24) + '  ' })).world;
  assert.equal(padded.displayName, 'x'.repeat(24), 'stored trimmed; the limit applies to the trimmed name');
});

test('fixture member profile: fields, null restores default, validation, 404, revision', async () => {
  const { fx, api, events } = setup();
  const m1 = value(await api.updateMemberProfile('a', { displayName: '  小林  ', characterKey: 'character.male-b', tonePreset: 'warm', toneText: '温和', catchphrase: '好的', revision: 0 })).member;
  assert.deepEqual([m1.displayName, m1.characterKey, m1.tonePreset, m1.revision, m1.updatedAt], ['小林', 'character.male-b', 'warm', 1, 1000]);
  assert.equal(code(await api.updateMemberProfile('a', { catchphrase: ' ' + 'x'.repeat(20) + ' ' })), 'ok', 'limits apply after trimming');
  assert.equal(code(await api.updateMemberProfile('a', { displayName: '   ' })), '400 INVALID_MEMBER_PROFILE', 'blank after trimming');
  const m2 = value(await api.updateMemberProfile('a', { displayName: null, characterKey: null })).member;
  assert.deepEqual([m2.displayName, m2.characterKey, m2.toneText, m2.revision], [null, null, '温和', 3]);
  assert.equal(code(await api.updateMemberProfile('a', { catchphrase: 'x', revision: 2 })), '409 REVISION_CONFLICT');
  for (const bad of [{ displayName: 'x'.repeat(17) }, { characterKey: 'apparel.head.cap-blue' }, { tonePreset: 'loud' }, { toneText: 'x'.repeat(61) }, { catchphrase: 'a\tb' }]) {
    assert.equal(code(await api.updateMemberProfile('a', bad as never)), '400 INVALID_MEMBER_PROFILE', JSON.stringify(bad));
  }
  assert.equal(code(await api.updateMemberProfile('ghost', {})), '404 MEMBER_NOT_FOUND');
  assert.deepEqual(events.map((e) => e.type), ['MEMBER_PROFILE_UPDATED', 'MEMBER_PROFILE_UPDATED', 'MEMBER_PROFILE_UPDATED']);
  // An uninstalled member keeps its profile, with known = false, and can still be edited.
  fx.setAgents(['b']);
  const snap = value(await api.getWorld());
  assert.deepEqual(snap.members.map((m) => [m.agentId, m.known]), [['a', false], ['b', true]]);
  assert.equal(code(await api.updateMemberProfile('a', { catchphrase: '还在' })), 'ok');
});

test('fixture purchase: the worked example of data draft 3.4', async () => {
  const { fx, api, events } = setup();
  fx.paySalaries('run-1', [{ taskId: 't', agentId: 'a', baseTier: 3 }]); // a: 240
  events.length = 0;
  const req = { itemId: 'apparel.top.hoodie-blue', payer: member('a'), requestId: 'req-00000001' };
  const first = value(await api.purchase(req));
  assert.equal(first.duplicate, false);
  assert.equal(first.balances.members.a, 40);
  assert.deepEqual([first.entry.kind, first.entry.memberDelta, first.entry.treasuryDelta, first.entry.purchase?.requestId], ['purchase', -200, 0, 'req-00000001']);
  assert.match(first.owned.id, /^own_[0-9a-f]{16}$/);
  assert.equal(first.owned.owner, 'member:a');
  assert.deepEqual(events.map((e) => e.type === 'LEDGER_APPENDED' && e.acquired?.map((o) => o.id)), [[first.owned.id]]);
  assert.equal(code(await api.purchase({ ...req, requestId: 'req-00000002' })), '409 ALREADY_OWNED');
  const again = value(await api.purchase(req));
  assert.equal(again.duplicate, true);
  assert.deepEqual(again.entry, first.entry);
  assert.equal(events.length, 1, 'a duplicate emits nothing');
  assert.equal(value(await api.getWorld()).balances.members.a, 40);
  const hat = await api.purchase({ itemId: 'apparel.top.shirt-red', payer: member('a'), requestId: 'req-00000003' });
  assert.equal(code(hat), '409 INSUFFICIENT_FUNDS');
  assert.equal(!hat.ok && hat.error.message, '余额 40，价格 120');
  assert.equal(code(await api.purchase({ ...req, itemId: 'apparel.top.shirt-red' })), '409 IDEMPOTENCY_KEY_REUSED');
});

test('fixture purchase: every refusal of data draft 3.4 and 4.2', async () => {
  const { fx, api } = setup();
  fx.paySalaries('run-1', Array.from({ length: 50 }, (_, i) => ({ taskId: 't' + i, agentId: 'a', baseTier: 3 as const }))); // treasury 3000
  const buy = (itemId: string, payer: typeof treasury | ReturnType<typeof member>, requestId = 'r-' + Math.random().toString(36).slice(2, 12)) =>
    api.purchase({ itemId, payer, requestId });
  assert.equal(code(await buy('Bad Id', treasury)), '400 INVALID_PURCHASE');
  assert.equal(code(await buy('furniture.plant', treasury, 'short')), '400 INVALID_PURCHASE');
  assert.equal(code(await api.purchase({ itemId: 'furniture.plant', payer: { kind: 'nobody' } as never, requestId: 'abcdefgh' })), '400 INVALID_PURCHASE');
  assert.equal(code(await buy('character.male-a', member('a'))), '400 INVALID_PURCHASE');
  assert.equal(code(await buy('furniture.nothing', treasury)), '404 ITEM_NOT_FOUND');
  assert.equal(code(await buy('apparel.head.beanie', member('a'))), '409 ITEM_RETIRED');
  assert.equal(code(await buy('furniture.plant', member('a'))), '409 PAYER_MISMATCH');
  assert.equal(code(await buy('apparel.head.cap-blue', treasury)), '409 PAYER_MISMATCH');
  assert.equal(code(await buy('apparel.head.cap-blue', member('ghost'))), '404 MEMBER_NOT_FOUND');
  assert.equal(code(await buy('room.expansion-2', treasury)), '409 ITEM_LOCKED');
  assert.equal(code(await buy('furniture.sofa', treasury)), 'ok');
  assert.equal(code(await buy('furniture.sofa', treasury)), 'ok');
  assert.equal(code(await buy('furniture.sofa', treasury)), '409 OWNED_LIMIT');
  assert.equal(code(await buy('room.expansion-1', treasury)), '409 INSUFFICIENT_FUNDS', '3000 - 1200 left');
  const snap = value(await api.getWorld());
  assert.equal(snap.balances.treasury, 1800);
  assert.equal(snap.inventory.length, 2);
});

test('fixture purchase: a seasonal item is sold in its season only, over the new year too, and stays wearable after it', async () => {
  let at = new Date(2026, 11, 1, 12).getTime();
  const winter = { ...FIXTURE_CATALOG, items: FIXTURE_CATALOG.items.map((i) => (i.id === 'apparel.head.cap-blue' ? { ...i, availability: { from: '12-01', to: '01-10' } } : i)) };
  const { fx, api } = setup({ now: () => at, catalog: winter });
  fx.paySalaries('run-1', [{ taskId: 't1', agentId: 'a', baseTier: 3 }, { taskId: 't2', agentId: 'b', baseTier: 3 }]);
  const buy = (who: string, requestId: string) => api.purchase({ itemId: 'apparel.head.cap-blue', payer: member(who), requestId });
  const cap = value(await buy('a', 'season-0001')).owned;
  at = new Date(2027, 0, 11, 0, 1).getTime();
  const late = await buy('b', 'season-0002');
  assert.equal(code(late), '409 ITEM_OUT_OF_SEASON');
  assert.equal(!late.ok && late.error.message, '这件只在 12 月 1 日—1 月 10 日出售');
  assert.equal(code(await api.equip('a', 'head', cap.id)), 'ok', 'bought is bought');
  at = new Date(2027, 0, 10, 23, 59).getTime();
  assert.equal(code(await buy('b', 'season-0003')), 'ok', 'the last day counts');
});

test('fixture purchase: a given day decides what is in season, whatever the clock says; without one the clock does', async () => {
  let today: { month: number; day: number } | null = { month: 12, day: 20 };
  const winter = { ...FIXTURE_CATALOG, items: FIXTURE_CATALOG.items.map((i) => (i.id === 'apparel.head.cap-blue' ? { ...i, availability: { from: '12-01', to: '01-10' } } : i)) };
  const { fx, api } = setup({ now: () => new Date(2026, 5, 1, 12).getTime(), catalog: winter, today: () => today });
  fx.paySalaries('run-1', [{ taskId: 't1', agentId: 'a', baseTier: 3 }, { taskId: 't2', agentId: 'b', baseTier: 3 }]);
  const buy = (who: string, requestId: string) => api.purchase({ itemId: 'apparel.head.cap-blue', payer: member(who), requestId });
  assert.equal(code(await buy('a', 'given-0001')), 'ok');
  today = null;
  assert.equal(code(await buy('b', 'given-0002')), '409 ITEM_OUT_OF_SEASON');
});

test('fixture equipment: ownership, slot, idempotent unequip, events only on change', async () => {
  const { fx, api, events } = setup();
  fx.paySalaries('run-1', [{ taskId: 't1', agentId: 'a', baseTier: 3 }, { taskId: 't2', agentId: 'b', baseTier: 3 }]);
  const cap = value(await api.purchase({ itemId: 'apparel.head.cap-blue', payer: member('a'), requestId: 'cap-a-0001' })).owned;
  const capB = value(await api.purchase({ itemId: 'apparel.head.cap-blue', payer: member('b'), requestId: 'cap-b-0001' })).owned;
  events.length = 0;
  assert.equal(code(await api.equip('a', 'hat' as never, cap.id)), '400 INVALID_EQUIPMENT');
  assert.equal(code(await api.equip('a', 'head', 'own_x')), '400 INVALID_EQUIPMENT');
  assert.equal(code(await api.equip('ghost', 'head', cap.id)), '404 MEMBER_NOT_FOUND');
  assert.equal(code(await api.equip('a', 'head', 'own_00000000000000ff')), '404 OWNED_ITEM_NOT_FOUND');
  assert.equal(code(await api.equip('a', 'head', capB.id)), '409 NOT_OWNER');
  assert.equal(code(await api.equip('a', 'top', cap.id)), '409 SLOT_MISMATCH');
  const m = value(await api.equip('a', 'head', cap.id)).member;
  assert.deepEqual(m.equipment.head, { ownedId: cap.id, itemId: 'apparel.head.cap-blue', assetKey: 'head.cap.blue' });
  assert.deepEqual([m.revision, m.updatedAt], [1, 1000], 'a real equipment change bumps the revision');
  assert.equal(value(await api.equip('a', 'head', cap.id)).member.revision, 1, 'the same item again: no change, same revision');
  assert.equal(events.length, 1, 'equipping the same item again is no change');
  const off = value(await api.unequip('a', 'head')).member;
  assert.deepEqual([off.equipment.head, off.revision], [undefined, 2]);
  assert.equal(value(await api.unequip('a', 'head')).member.revision, 2, 'emptying an empty slot keeps the revision');
  assert.equal(events.length, 2, 'unequipping an empty slot is 200 without an event');
  assert.equal(code(await api.updateMemberProfile('a', { catchphrase: '旧版本', revision: 0 })), '409 REVISION_CONFLICT', 'equipping moved the revision under a stale edit');
  assert.equal(code(await api.unequip('ghost', 'head')), '404 MEMBER_NOT_FOUND');
  assert.equal(code(await api.unequip('a', 'hat' as never)), '400 INVALID_EQUIPMENT');
});

test('fixture ledger: filters, paging with before and nextBefore, query validation', async () => {
  const { fx, api } = setup();
  fx.paySalaries('run-1', [1, 2, 3, 4, 5].map((i) => ({ taskId: 't' + i, agentId: i % 2 ? 'a' : 'b', baseTier: 1 as const })));
  value(await api.purchase({ itemId: 'apparel.head.cap-blue', payer: member('a'), requestId: 'cap-a-0001' }));
  const all = value(await api.getLedger({ limit: 4 }));
  assert.deepEqual(all.entries.map((e) => e.id), [6, 5, 4, 3]);
  assert.equal(all.nextBefore, 3);
  const rest = value(await api.getLedger({ limit: 4, before: 3 }));
  assert.deepEqual([rest.entries.map((e) => e.id), rest.nextBefore], [[2, 1], null]);
  assert.deepEqual(value(await api.getLedger({ agentId: 'a' })).entries.map((e) => e.id), [6, 5, 3, 1]);
  assert.deepEqual(value(await api.getLedger({ account: 'treasury' })).entries.map((e) => e.id), [5, 4, 3, 2, 1], 'the member purchase does not move the treasury');
  for (const bad of [{ agentId: 'a', account: 'treasury' as const }, { limit: 0 }, { limit: 201 }, { before: 0 }, { account: 'bank' as never }]) {
    assert.equal(code(await api.getLedger(bad)), '400 INVALID_LEDGER_QUERY', JSON.stringify(bad));
  }
});

test('fixture: network failures before and after the commit, unavailable and corrupt modes', async () => {
  const { fx, api, events } = setup();
  fx.paySalaries('run-1', [{ taskId: 't', agentId: 'a', baseTier: 3 }]);
  events.length = 0;
  const req = { itemId: 'apparel.head.cap-blue', payer: member('a'), requestId: 'net-000001' };
  fx.failNext('purchase', 'before');
  assert.equal(code(await api.purchase(req)), 'network');
  assert.equal(events.length, 0, 'nothing committed');
  fx.failNext('purchase', 'after');
  assert.equal(code(await api.purchase(req)), 'network');
  assert.equal(events.length, 1, 'committed, the answer was lost');
  assert.equal(value(await api.purchase(req)).duplicate, true);
  fx.setCorrupt(true);
  assert.equal(code(await api.getWorld()), '503 WORLD_LEDGER_CORRUPT');
  fx.setCorrupt(false);
  fx.setUnavailable(404);
  assert.equal(code(await api.getWorld()), 'unavailable');
  assert.equal(code(await api.purchase(req)), 'unavailable');
  fx.setUnavailable(501);
  assert.equal(code(await api.getCatalog()), 'unavailable');
  fx.setUnavailable(null);
  assert.equal(code(await api.getWorld()), 'ok');
});

test('fixture: manual delivery holds events until flushed, in order', async () => {
  const { fx, api, events } = setup({ eventDelivery: 'manual' });
  value(await api.updateWorldProfile({ displayName: '一' }));
  value(await api.updateWorldProfile({ displayName: '二' }));
  assert.equal(events.length, 0);
  assert.equal(fx.flushEvents(), 2);
  assert.deepEqual(events.map((e) => e.type === 'WORLD_PROFILE_UPDATED' && e.world.displayName), ['一', '二']);
  assert.equal(fx.emitted.length, 2);
});

test('the habit is a text of the profile like the catchphrase: trimmed, at most 20 characters, one line', async () => {
  const { api } = setup();
  const saved = value(await api.updateMemberProfile('a', { habit: ' 咖啡控 ' }));
  assert.equal(saved.member.habit, '咖啡控');
  assert.equal(value(await api.updateMemberProfile('a', { catchphrase: '好' })).member.habit, '咖啡控', 'other edits keep it');
  for (const habit of ['x'.repeat(21), '咖\n啡']) assert.equal(code(await api.updateMemberProfile('a', { habit })), '400 INVALID_MEMBER_PROFILE');
});
