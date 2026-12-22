// Milestones and member statistics in the store (block K4's contract): the coins and items of a milestone come from
// LEDGER_APPENDED alone, WORLD_MILESTONE only says what was reached; statistics count every salary once.
import assert from 'node:assert/strict';
import test from 'node:test';
import type { LedgerEntry, MemberStats, WorldMilestone, WorldServerEvent, WorldSnapshot } from '@agent-office/shared';
import { createHttpWorldAdapter, setWorldAdapter } from '../src/world/api.ts';
import { createFixtureWorld, type FixtureWorldOptions } from '../src/world/fixture.ts';
import { applySnapshot, applyWorldEvent, initialWorldData, selectMemberStats, type WorldData } from '../src/world/model.ts';
import { subscribeLedgerAppended, subscribeMilestones, useWorldStore } from '../src/world/store.ts';

const store = () => useWorldStore.getState();
const reached = (id: string, agentId: string | null = null, over: Partial<WorldMilestone> = {}): WorldMilestone => ({ id, agentId, achievedAt: 1, backfilled: false, bonus: 0, ...over });
const salary = (id: number, agentId = 'a', reworkCount = 0, baseTier: 1 | 2 | 3 = 3): LedgerEntry => ({
  id, kind: 'salary', createdAt: id * 10, agentId, gross: 300, memberDelta: 240, treasuryDelta: 60,
  salary: { runId: 'r', taskId: 't' + id, sessionId: 's', taskTitle: 'x', baseTier, reworkCount, finalTier: 3 },
});
const stats = (over: Partial<MemberStats> = {}): MemberStats => ({ deliveries: 0, cleanTier3: 0, reworkedDelivered: 0, firstPaidAt: null, joinedAt: null, badges: [], ...over });
const snapshot = (over: Partial<WorldSnapshot> = {}): WorldSnapshot => ({
  world: { displayName: 'x', revision: 1, updatedAt: 0, economyStartedAt: 5 }, members: [], balances: { treasury: 0, members: {} }, inventory: [],
  catalogVersion: 'v', ledgerHead: 0, layout: { level: 0, placements: [], decor: {}, revision: 0 }, quarantined: 0, milestones: [], memberStats: {}, ...over,
});
const appended = (entries: LedgerEntry[], treasury = 0): WorldServerEvent => ({ type: 'LEDGER_APPENDED', entries, balances: { treasury, members: {} } });
const ready = (over: Partial<WorldSnapshot> = {}): WorldData => applySnapshot(initialWorldData(), snapshot(over));

async function install(options: FixtureWorldOptions = {}) {
  store().reset();
  const fx = createFixtureWorld({ seed: false, agents: ['a', 'b'], now: () => 1000, milestones: true, ...options });
  setWorldAdapter({ ...createHttpWorldAdapter(fx.fetch), subscribe: fx.subscribe });
  await store().load();
  return fx;
}

test('milestones: the bonus is counted once, from the ledger; the milestone event moves no money and adds no item', () => {
  const bonus: LedgerEntry = { id: 2, kind: 'bonus', createdAt: 10, agentId: null, gross: 200, memberDelta: 0, treasuryDelta: 200, bonus: { milestoneId: 'delivery-1' } };
  const paid = applyWorldEvent(ready(), appended([salary(1), bonus], 260));
  assert.equal(paid.balances.treasury, 260);
  const told = applyWorldEvent(paid, { type: 'WORLD_MILESTONE', milestones: [reached('delivery-1', null, { bonus: 200 })] });
  assert.equal(told.balances, paid.balances);
  assert.equal(told.inventory, paid.inventory);
  assert.equal(told.ledgerHead, paid.ledgerHead);
  assert.deepEqual(told.milestones.map((m) => m.id), ['delivery-1']);
  assert.equal(applyWorldEvent(told, { type: 'WORLD_MILESTONE', milestones: [reached('delivery-1', null, { bonus: 200 })] }), told, 'twice: nothing changes');
});

test('milestones: against the fake kernel the money and the items on screen are the kernel\'s, whatever is told twice', async () => {
  const fx = await install({ eventDelivery: 'manual' });
  const heard: string[] = [];
  const coins: number[] = [];
  const stop = [subscribeMilestones((list) => heard.push(...list.map((m) => m.id))), subscribeLedgerAppended((a) => coins.push(...a.entries.map((e) => e.treasuryDelta)))];
  fx.paySalaries('r1', [{ taskId: 't', agentId: 'a', baseTier: 3 }]);
  fx.flushEvents();
  for (const event of fx.emitted) store().receiveEvent(event);
  const kernel = fx.snapshot();
  assert.deepEqual(store().balances, kernel.balances);
  assert.equal(store().balances.treasury, 60 + 200 + 300);
  assert.deepEqual([store().milestones, store().memberStats], [kernel.milestones, kernel.memberStats]);
  assert.deepEqual(heard, ['delivery-1', 'tier3-clean-1', 'member-delivery-1', 'member-clean-1']);
  assert.deepEqual(coins, [60, 200, 300]);
  await store().load();
  assert.deepEqual(store().balances, kernel.balances);
  assert.deepEqual(store().memberStats, kernel.memberStats);
  assert.equal(heard.length, 4, 'a snapshot tells nothing again');
  for (const s of stop) s();
});

test('milestones: those found at kernel start are kept as badges and never told', async () => {
  await install();
  const heard: WorldMilestone[] = [];
  const stop = subscribeMilestones((list) => heard.push(...list));
  store().receiveEvent({ type: 'WORLD_MILESTONE', milestones: [reached('delivery-10', null, { backfilled: true }), reached('level-1')] });
  assert.deepEqual(heard.map((m) => m.id), ['level-1']);
  assert.deepEqual(store().milestones.map((m) => m.id), ['delivery-10', 'level-1']);
  stop();
  store().receiveEvent({ type: 'WORLD_MILESTONE', milestones: [reached('level-2')] });
  assert.equal(heard.length, 1);
});

test('milestones: another world tells its own, also those the old one had told', async () => {
  await install();
  const heard: string[] = [];
  const stop = subscribeMilestones((list) => heard.push(...list.map((m) => m.id)));
  const tell = () => store().receiveEvent({ type: 'WORLD_MILESTONE', milestones: [reached('level-1')] });
  tell();
  await store().load();
  tell();
  assert.deepEqual(heard, ['level-1'], 'the same world read again: once');
  const other = createFixtureWorld({ seed: false, agents: ['a'], now: () => 2000, milestones: true });
  setWorldAdapter(createHttpWorldAdapter(other.fetch));
  await store().load();
  tell();
  assert.deepEqual(heard, ['level-1', 'level-1']);
  stop();
});

test('member statistics: each later salary counts once, in any order, also behind a newer balance', () => {
  let d = ready({ ledgerHead: 3, memberStats: { a: stats({ deliveries: 2, cleanTier3: 1, firstPaidAt: 5, joinedAt: 1, badges: ['member-delivery-1'] }) } });
  d = applyWorldEvent(d, appended([salary(6, 'a', 1)], 9));
  d = applyWorldEvent(d, appended([salary(5), salary(4, 'b', 0, 2)], 1));
  assert.equal(d.balances.treasury, 9, 'the older balance is dropped');
  d = applyWorldEvent(d, appended([salary(6, 'a', 1), salary(3)], 9));
  assert.deepEqual(selectMemberStats(d, 'a'), stats({ deliveries: 4, cleanTier3: 2, reworkedDelivered: 1, firstPaidAt: 5, joinedAt: 1, badges: ['member-delivery-1'] }));
  assert.deepEqual(selectMemberStats(d, 'b'), stats({ deliveries: 1, firstPaidAt: 40 }));
  assert.equal(selectMemberStats(d, 'nobody').deliveries, 0);
  d = applyWorldEvent(d, { type: 'WORLD_MILESTONE', milestones: [reached('member-clean-1', 'a'), reached('delivery-1')] });
  assert.deepEqual(selectMemberStats(d, 'a').badges, ['member-delivery-1', 'member-clean-1'], 'the company\'s are nobody\'s badge');
});

test('member statistics: a snapshot replaces the counts up to its position and keeps the salaries after it', () => {
  const before = ready({ ledgerHead: 3, memberStats: { a: stats({ deliveries: 2 }) } });
  const d = applyWorldEvent(applyWorldEvent(before, appended([salary(4), salary(5)])), { type: 'WORLD_MILESTONE', milestones: [reached('team-5')] });
  const midway = applySnapshot(d, snapshot({ ledgerHead: 4, memberStats: { a: stats({ deliveries: 3 }) } }));
  assert.equal(selectMemberStats(midway, 'a').deliveries, 4);
  assert.deepEqual(midway.milestones.map((m) => m.id), ['team-5'], 'reached after the snapshot was taken: not lost');
  const late = applySnapshot(applySnapshot(d, snapshot({ ledgerHead: 5, memberStats: { a: stats({ deliveries: 4 }) } })), snapshot({ ledgerHead: 3, memberStats: { a: stats({ deliveries: 2 }) } }));
  assert.equal(selectMemberStats(late, 'a').deliveries, 4, 'an older snapshot does not count back');
  const other = snapshot({ ledgerHead: 1, memberStats: { a: stats({ deliveries: 1 }) } });
  other.world.economyStartedAt = 9;
  const fresh = applySnapshot(d, other);
  assert.deepEqual([selectMemberStats(fresh, 'a').deliveries, fresh.milestones], [1, []], 'another world keeps nothing');
  const old = snapshot();
  delete (old as Partial<WorldSnapshot>).milestones;
  delete (old as Partial<WorldSnapshot>).memberStats;
  assert.deepEqual([ready().milestones, applySnapshot(initialWorldData(), old).memberStats], [[], {}], 'a kernel without milestones');
});
