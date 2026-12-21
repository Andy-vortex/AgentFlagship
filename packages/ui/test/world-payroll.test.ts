// Block B16: payday toast rules (merge window, wording, read out once), the first-expansion banner, and
// the data layer's live-versus-fetched split, end to end through the fake kernel's payroll switch.
import assert from 'node:assert/strict';
import test from 'node:test';
import type { LedgerEntry, OwnedItem, WorldServerEvent } from '@agent-office/shared';
import type { LedgerAnnouncement } from '../src/world/store.ts';
import type { PayItem, PayrollBatch } from '../src/components/world/payrollFeedback.ts';
import {
  MAX_TOASTS,
  MERGE_WINDOW_MS,
  TOAST_SHOW_MS,
  addPay,
  batchSentence,
  batchesToSpeak,
  createMilestoneTracker,
  expansionSentence,
  firstExpansion,
  inventoryBefore,
  liveText,
  nextPayrollTick,
  payItems,
  visibleBatches,
} from '../src/components/world/payrollFeedback.ts';
import { createHttpWorldAdapter, setWorldAdapter } from '../src/world/api.ts';
import { FIXTURE_CATALOG, createFixtureWorld } from '../src/world/fixture.ts';
import { memberNameText, selectMemberName } from '../src/world/model.ts';
import { subscribeLedgerAppended, useWorldStore } from '../src/world/store.ts';
import { routeWorldEvent } from '../src/world/events.ts';

function salary(id: number, agentId: string, memberDelta: number, treasuryDelta: number, taskTitle = '修登录页'): LedgerEntry {
  return {
    id, kind: 'salary', createdAt: 1000, agentId, gross: memberDelta + treasuryDelta, memberDelta, treasuryDelta,
    salary: { runId: 'r', taskId: 't' + id, sessionId: 's', taskTitle, baseTier: 1, reworkCount: 0, finalTier: 1 },
  };
}

function purchase(id: number, agentId: string | null, itemId: string): LedgerEntry {
  return { id, kind: 'purchase', createdAt: 1000, agentId, gross: 60, memberDelta: agentId ? -60 : 0, treasuryDelta: agentId ? 0 : -60, purchase: { itemId, ownedId: 'own_' + id, requestId: 'req-' + id } };
}

const item = (entryId: number, agentId: string, memberDelta = 27, treasuryDelta = 3): PayItem =>
  ({ entryId, agentId, taskTitle: '任务 ' + entryId, memberDelta, treasuryDelta });

const names: Record<string, string> = { a: '小林', b: '小王', c: '小周', d: '小陈', e: '小吴' };
const nameOf = (id: string) => names[id] ?? id;

// ---- merge window ---------------------------------------------------------------------------

test('payroll toast: 5 salaries within 3 seconds become one toast', () => {
  let batches: PayrollBatch[] = [];
  ['a', 'b', 'c', 'd', 'e'].forEach((agent, i) => { batches = addPay(batches, [item(i + 1, agent, 18, 2)], 10_000 + i * 700); });
  assert.equal(batches.length, 1);
  assert.equal(batches[0].items.length, 5);
  assert.equal(batchSentence(batches[0].items, nameOf), '5 位成员领了薪水，共 +90 金币');
});

test('payroll toast: salaries across the window make two toasts', () => {
  let batches = addPay([], [item(1, 'a')], 0);
  batches = addPay(batches, [item(2, 'b')], MERGE_WINDOW_MS - 1);
  batches = addPay(batches, [item(3, 'c')], MERGE_WINDOW_MS);
  assert.deepEqual(batches.map((b) => b.items.map((i) => i.entryId)), [[1, 2], [3]]);
  assert.equal(batches[1].openedAt, MERGE_WINDOW_MS);
  // The window starts at the first salary of a toast: it is not stretched by later ones.
  assert.equal(batches[0].closesAt, MERGE_WINDOW_MS);
});

test('payroll toast: one event with several salaries (one payroll) is one toast; a repeated entry counts once', () => {
  let batches = addPay([], payItems([salary(1, 'a', 270, 30), salary(2, 'b', 180, 20)]), 0);
  batches = addPay(batches, payItems([salary(2, 'b', 180, 20)]), 100);
  assert.equal(batches.length, 1);
  assert.equal(batches[0].items.length, 2);
  assert.equal(batchSentence(batches[0].items, nameOf), '2 位成员领了薪水，共 +450 金币');
});

test('payroll toast: one member paid several times', () => {
  const batch = addPay([], [item(1, 'a', 270, 30), item(2, 'a', 180, 20)], 0)[0];
  assert.equal(batchSentence(batch.items, nameOf), '小林 领了 2 笔薪水，共 +450 金币');
  const mixed = addPay([], [item(1, 'a'), item(2, 'a'), item(3, 'b')], 0)[0];
  assert.equal(batchSentence(mixed.items, nameOf), '2 位成员领了 3 笔薪水，共 +81 金币');
});

test('payroll toast: a single salary uses the single sentence (member share, treasury share, currency from the catalog)', () => {
  assert.equal(batchSentence([item(1, 'a', 27, 3)], nameOf), '小林 完成了《任务 1》，+27 金币（金库 +3）');
  assert.equal(batchSentence([item(1, 'a', 2700, 300)], nameOf, '星币'), '小林 完成了《任务 1》，+2,700 星币（金库 +300）');
  assert.equal(batchSentence([{ ...item(1, 'a', 90, 0), taskTitle: '  ' }], nameOf), '小林 完成了一个任务，+90 金币');
  assert.equal(batchSentence([], nameOf), '');
});

test('payroll toast: amounts are the kernel\'s, never recomputed (gross is not used)', () => {
  const [one] = payItems([{ ...salary(1, 'a', 271, 29), gross: 999 }]);
  assert.equal(one.memberDelta, 271);
  assert.equal(one.treasuryDelta, 29);
  assert.match(batchSentence([one], nameOf), /\+271 金币（金库 \+29）/);
});

test('payroll toast: purchases and unknown kinds are not salaries', () => {
  const odd = { ...salary(3, 'a', 1, 0), kind: 'adjust' } as unknown as LedgerEntry;
  assert.deepEqual(payItems([purchase(1, 'a', 'apparel.head.cap-blue'), odd, { ...salary(2, 'a', 1, 0), agentId: null }]), []);
  assert.equal(addPay([], [], 0).length, 0);
});

test('payroll toast: at most three toasts; each leaves after the window plus the show time', () => {
  let batches: PayrollBatch[] = [];
  for (let i = 0; i < 5; i++) batches = addPay(batches, [item(i + 1, 'a')], i * MERGE_WINDOW_MS);
  assert.equal(batches.length, MAX_TOASTS);
  assert.deepEqual(batches.map((b) => b.id), [3, 4, 5]);
  const first = batches[0];
  assert.equal(first.hideAt, first.openedAt + MERGE_WINDOW_MS + TOAST_SHOW_MS);
  assert.deepEqual(visibleBatches(batches, first.hideAt).map((b) => b.id), [4, 5]);
});

test('payroll toast: read out once per toast, when its window closes', () => {
  const batches = addPay([], [item(1, 'a')], 0);
  const spoken = new Set<number>();
  assert.deepEqual(batchesToSpeak(batches, spoken, MERGE_WINDOW_MS - 1), []);
  assert.equal(nextPayrollTick(batches, spoken, 0), MERGE_WINDOW_MS);
  const due = batchesToSpeak(batches, spoken, MERGE_WINDOW_MS);
  assert.deepEqual(due.map((b) => b.id), [1]);
  spoken.add(1);
  assert.deepEqual(batchesToSpeak(batches, spoken, MERGE_WINDOW_MS + 10), [], 'not twice');
  assert.equal(nextPayrollTick(batches, spoken, MERGE_WINDOW_MS), MERGE_WINDOW_MS + TOAST_SHOW_MS, 'next: the toast goes');
  assert.equal(nextPayrollTick([], spoken, 0), null);
});

test('payroll toast: names follow the B12b rule (display name, the tool in brackets when it differs)', () => {
  const agents = [{ id: 'claude', displayName: 'Claude Code' }, { id: 'codex', displayName: 'Codex' }];
  const members = { claude: { displayName: '小林' } } as unknown as Parameters<typeof selectMemberName>[0]['members'];
  const named = (id: string) => memberNameText(selectMemberName({ members }, id, agents));
  assert.equal(batchSentence([item(1, 'claude')], named), '小林（Claude Code） 完成了《任务 1》，+27 金币（金库 +3）');
  assert.equal(batchSentence([item(1, 'codex')], named), 'Codex 完成了《任务 1》，+27 金币（金库 +3）');
  assert.equal(batchSentence([item(1, 'gone')], named), 'gone 完成了《任务 1》，+27 金币（金库 +3）');
});

// ---- first expansion ---------------------------------------------------------------------------

const categories = new Map(FIXTURE_CATALOG.items.map((i) => [i.id, i.category]));
const categoryOf = (id: string) => categories.get(id) ?? null;
const owned = (n: number, itemId: string, owner: OwnedItem['owner'] = 'treasury'): OwnedItem =>
  ({ id: 'own_' + String(n).padStart(16, '0'), itemId, owner, acquiredAt: n, ledgerId: n });

test('first expansion: only when nothing owned before was an expansion', () => {
  const room1 = owned(5, 'room.expansion-1');
  assert.equal(firstExpansion([room1], [owned(1, 'furniture.sofa')], categoryOf), room1);
  assert.equal(firstExpansion([owned(6, 'room.expansion-2')], [room1], categoryOf), null, 'second expansion');
  assert.equal(firstExpansion([owned(7, 'furniture.plant')], [], categoryOf), null, 'not an expansion');
  assert.equal(firstExpansion([owned(8, 'room.unknown')], [], categoryOf), null, 'unknown to the catalog');
  // A purchase answer is applied before it is announced: the item itself is not "owned before".
  assert.equal(firstExpansion([room1], inventoryBefore([owned(1, 'furniture.sofa'), room1], [room1]), categoryOf), room1);
});

test('first expansion: the banner shows once per run of the app', () => {
  const tracker = createMilestoneTracker();
  const nameOf = (id: string) => FIXTURE_CATALOG.items.find((i) => i.id === id)?.name ?? '';
  assert.equal(tracker.check([owned(1, 'furniture.sofa')], [], categoryOf, nameOf), null);
  assert.equal(tracker.shown, false);
  assert.equal(tracker.check([owned(2, 'room.expansion-1')], [], categoryOf, nameOf), '公司买下了「第一次扩建」。新房间这一版还画不出来，办公室暂时看起来不变。');
  assert.equal(tracker.check([owned(3, 'room.expansion-1')], [], categoryOf, nameOf), null, 'only once');
  assert.equal(expansionSentence(''), '公司买下了第一次扩建。新房间这一版还画不出来，办公室暂时看起来不变。');
});

// ---- the data layer: live entries toast, fetched ones do not ---------------------------------------

const store = () => useWorldStore.getState();

function install(options: Parameters<typeof createFixtureWorld>[0] = {}) {
  store().reset();
  const fx = createFixtureWorld({ seed: false, agents: ['a', 'b', 'c', 'd', 'e'], now: () => 1000, ...options });
  setWorldAdapter({ ...createHttpWorldAdapter(fx.fetch), subscribe: fx.subscribe });
  return fx;
}

function listen() {
  const seen: LedgerAnnouncement[] = [];
  return { seen, stop: subscribeLedgerAppended((a) => seen.push(a)) };
}

test('payroll data: the fake kernel\'s payroll switch reaches the toast; 5 payrolls in 3 seconds are one toast', async () => {
  const fx = install();
  await store().load();
  const { seen, stop } = listen();
  let batches: PayrollBatch[] = [];
  ['a', 'b', 'c', 'd', 'e'].forEach((agentId, i) => {
    fx.paySalaries('run-' + i, [{ taskId: 't', agentId, baseTier: 1, taskTitle: '任务' }]);
    const news = seen.at(-1) as LedgerAnnouncement;
    batches = addPay(batches, payItems(news.entries), 5000 + i * 500);
  });
  stop();
  assert.equal(seen.length, 5);
  assert.ok(seen.every((a) => a.source === 'event'));
  assert.equal(batches.length, 1);
  assert.equal(batchSentence(batches[0].items, nameOf), '5 位成员领了薪水，共 +400 金币');
  assert.deepEqual(store().balances, { treasury: 100, members: { a: 80, b: 80, c: 80, d: 80, e: 80 } });
});

test('payroll data: after a reconnect, salaries missed while disconnected update balances and the ledger but are not announced', async () => {
  const fx = install({ eventDelivery: 'manual' });
  store().connectionChanged('connected');
  await store().load();
  await store().loadLedger();
  const { seen, stop } = listen();
  store().connectionChanged('disconnected');
  fx.paySalaries('run-missed', [{ taskId: 't1', agentId: 'a', baseTier: 3 }, { taskId: 't2', agentId: 'b', baseTier: 2 }]);
  fx.emitted.length = 0; // never delivered to this client
  store().connectionChanged('connected');
  await store().load();
  await new Promise((r) => setTimeout(r, 0));
  await store().loadLedger();
  await store().loadLedger({ agentId: 'a' });
  assert.deepEqual(store().balances, { treasury: 100, members: { a: 240, b: 160 } });
  assert.deepEqual(store().ledgers.all.entries.map((e) => e.id), [2, 1]);
  assert.equal(seen.length, 0, 'fetched entries never toast');
  // A live payroll after that is announced, and only its own entry.
  fx.paySalaries('run-live', [{ taskId: 't3', agentId: 'c', baseTier: 1 }]);
  routeWorldEvent(fx.emitted[fx.emitted.length - 1]); // only this one reaches the client (the missed ones stay queued, undelivered)
  stop();
  assert.deepEqual(seen.map((a) => a.entries.map((e) => e.id)), [[3]]);
});

test('payroll data: a live expansion purchase is announced with the item it added; the tracker shows the banner once', async () => {
  const fx = install();
  await store().load();
  await store().loadCatalog();
  fx.paySalaries('run-rich', Array.from({ length: 100 }, (_, i) => ({ taskId: 't' + i, agentId: 'a', baseTier: 3 as const })));
  const { seen, stop } = listen();
  const tracker = createMilestoneTracker();
  const check = (a: LedgerAnnouncement) => tracker.check(a.acquired, inventoryBefore(store().inventory, a.acquired), categoryOf, (id) => id);
  const sofa = await store().purchase('furniture.sofa', { kind: 'treasury' });
  assert.ok(sofa.ok);
  const room = await store().purchase('room.expansion-1', { kind: 'treasury' });
  assert.ok(room.ok, JSON.stringify(room));
  stop();
  const purchases = seen.filter((a) => a.entries.some((e) => e.kind === 'purchase'));
  assert.equal(purchases.length, 2, 'each purchase once (the answer and the event are the same entry)');
  assert.equal(check(purchases[0]), null);
  assert.match(check(purchases[1]) ?? '', /第一次扩建/);
  assert.equal(check(purchases[1]), null);
});

test('payroll data: events while the world is unavailable announce nothing', async () => {
  const fx = install();
  fx.setUnavailable(404);
  await store().load();
  const { seen, stop } = listen();
  const event: WorldServerEvent = { type: 'LEDGER_APPENDED', entries: [salary(1, 'a', 90, 10)], balances: { treasury: 10, members: { a: 90 } } };
  routeWorldEvent(event);
  stop();
  assert.equal(store().status, 'unavailable');
  assert.equal(seen.length, 0);
});

test('N8: the same sentence twice is still read out (the live region\'s text changes)', () => {
  const first = liveText('', '小林领了薪水');
  assert.equal(first, '小林领了薪水');
  const again = liveText(first, '小林领了薪水');
  assert.notEqual(again, first, 'text changes, so a screen reader reads it again');
  assert.equal(again.trim(), '小林领了薪水', 'only an invisible space differs');
  assert.equal(liveText(again, '小林领了薪水'), '小林领了薪水', 'and back');
  assert.equal(liveText(again, '另一句'), '另一句');
});
