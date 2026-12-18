import assert from 'node:assert/strict';
import { after, before, describe, it, type TestContext } from 'node:test';
import {
  approveNextPlan, grantTestCommand, policyFor, startFlowKernel, startFlowKernelOnCopy, task, until, waitForDelivery, WORKER, WORKING_REASONS,
  type FlowKernel, type PlanTask, type Script, type WorkerRule,
} from '../src/flow.js';
import type { EventSocket } from '../src/kernel.js';

// Salaries (stage 3): a merged run pays each of its tasks once, at its tier less one per rework,
// with 10% to the treasury; a run that is not merged pays nothing; saving a run again or restarting
// the kernel pays nothing more. The ledger is read through GET /api/world/ledger and the snapshot,
// the payment is announced by one LEDGER_APPENDED.
//
// Rules: design/stage2-3-world-data.md 3.1 (tiers, rework count, amounts, idempotency, what is not
// paid), world-rulings.md 2 (base pay 100, tiers 100/200/300, treasury gross×10/100 rounded down)
// and 3 (only the member who delivered a task is paid), docs/kernel-contract/world-operations.json
// (ledger query) and packages/shared/src/world.ts (LedgerEntry, WorldSnapshot.ledgerHead).
//
// The world routes exist in the Rust kernel only; a kernel that has them lists `world` in
// AO_KERNEL_FEATURES, otherwise the file is skipped.
//
// Not covered here, because no request can bring it about: the kernel stopping after a run merged
// but before its salaries were written (the startup back-pay of design 3.1 point 7 and 2.5); and
// NO_CHANGES runs. Both belong to the payroll unit tests.

const features = (process.env.AO_KERNEL_FEATURES ?? '').split(',').map(f => f.trim());
const skip = features.includes('world') ? false : 'AO_KERNEL_FEATURES does not list world';

interface SalaryDetail { runId: string; taskId: string; sessionId: string; taskTitle: string; baseTier: number; reworkCount: number; finalTier: number }
interface LedgerEntry {
  id: number; kind: 'salary' | 'purchase'; createdAt: number; agentId: string | null; gross: number; memberDelta: number; treasuryDelta: number;
  salary?: SalaryDetail; purchase?: unknown;
}
interface LedgerPage { entries: LedgerEntry[]; nextBefore: number | null }
interface Balances { treasury: number; members: Record<string, number> }
interface Snapshot { balances: Balances; ledgerHead: number; inventory: unknown[]; catalogVersion: string }
interface LedgerEvent { type: 'LEDGER_APPENDED'; entries: LedgerEntry[]; balances: Balances; acquired?: unknown[] }

/** Design 3.1 point 5: gross = 100 × final tier; the treasury takes gross × 10 / 100 rounded down; the member the rest. */
function pay(baseTier: number, reworkCount: number) {
  const finalTier = Math.max(1, baseTier - reworkCount);
  const gross = 100 * finalTier;
  const treasury = Math.floor(gross * 10 / 100);
  return { finalTier, gross, treasury, member: gross - treasury };
}

/**
 * A task whose text the kernel's complexity rating (auto mode, the one dispatch uses; design 3.1
 * point 2) puts at the given tier: plain writing is low, two implementation words make it medium,
 * two architecture words on top make it high. One target file each.
 */
function tierTask(id: string, tier: 1 | 2 | 3, extra: Partial<PlanTask> = {}): PlanTask {
  const file = `pay/${id}.txt`;
  const title = tier === 3 ? `重构架构，实现并修复 ${file}` : tier === 2 ? `实现并修复 ${file}` : `写入 ${file}`;
  return task(id, file, { title, ...extra });
}

/**
 * The worker answer for a tierTask: writes its file, with other content on each attempt, so a task
 * redone (sent back, or redone because an earlier task was) always delivers a change.
 */
function writes(id: string, extra: Partial<WorkerRule> = {}): WorkerRule {
  const file = `pay/${id}.txt`;
  return {
    match: `[执行单] ${id} `, write: { [file]: `${id}\n` }, lines: [`已写入 ${file}`],
    attempts: [{}, { write: { [file]: `${id}, attempt 2\n` } }, { write: { [file]: `${id}, attempt 3\n` } }], ...extra,
  };
}

interface PayrollKernel { kernel: FlowKernel; events: EventSocket<any>; sessionId: string; consentRun: string }

/**
 * A flow kernel whose workspace `test` command has been granted: the first run stops before it for
 * consent (flow-run.test.ts), so that run ends unmerged; the next ones can merge.
 */
async function payrollKernel(t: TestContext | { after(fn: () => unknown): void }): Promise<PayrollKernel> {
  const kernel = await startFlowKernel(t, { script: { plan: { tasks: [tierTask('setup', 1)] }, workers: [writes('setup')] } });
  const events = await kernel.ws<any>();
  const sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id as string;
  assert.equal((await kernel.api('PUT /api/routing-policy', { body: policyFor(kernel.workspace) })).status, 200);
  const consentRun = await grantTestCommand(kernel, events, sessionId);
  return { kernel, events, sessionId, consentRun };
}

/** Plans and approves the script's tasks, and waits until the run's receipt says one of `reasons`. */
async function runPlan(k: PayrollKernel, script: Script, reasons: readonly string[] = ['MERGED']) {
  k.kernel.setScript(script);
  const runId = await approveNextPlan(k.kernel, k.events, k.sessionId);
  const receipt = await waitForDelivery(k.kernel, k.sessionId, runId, reasons);
  return { runId, receipt };
}

/**
 * Checks, before any world request, what the run did: each task's thread ended at the given
 * attempt (1 + the times it was sent back or redone).
 */
async function assertThreads(k: PayrollKernel, runId: string, tasks: PlanTask[], expected: Record<string, { attempt: number }>) {
  const detail = await k.kernel.api<any>('GET /api/sessions/{id}', { params: { id: k.sessionId } });
  const threads = (detail.body.session.threads as Array<{ title: string; runId?: string; attempt?: number }>)
    .filter(th => th.runId === runId);
  for (const t of tasks) {
    const thread = threads.find(th => th.title === t.title);
    assert.ok(thread, 'a thread for ' + t.id + ' in ' + JSON.stringify(threads.map(th => th.title)));
    assert.equal(thread.attempt, expected[t.id].attempt, 'attempt of the thread of ' + t.id);
  }
}

async function ledgerPage(kernel: FlowKernel, query: Record<string, string> = {}): Promise<LedgerPage> {
  const page = await kernel.api<LedgerPage>('GET /api/world/ledger', { query });
  assert.equal(page.status, 200, JSON.stringify(page.body));
  return page.body;
}

/** Every ledger entry, newest first, read page by page. */
async function wholeLedger(kernel: FlowKernel): Promise<LedgerEntry[]> {
  const all: LedgerEntry[] = [];
  let before: number | null = null;
  for (;;) {
    const page = await ledgerPage(kernel, { limit: '200', ...(before === null ? {} : { before: String(before) }) });
    all.push(...page.entries);
    if (page.nextBefore === null) return all;
    before = page.nextBefore;
  }
}

async function worldSnapshot(kernel: FlowKernel): Promise<Snapshot> {
  const world = await kernel.api<Snapshot>('GET /api/world');
  assert.equal(world.status, 200, JSON.stringify(world.body));
  return world.body;
}

/** Asserts one salary per task of the run, each at the tier the table gives, to the worker. */
function assertSalaries(entries: LedgerEntry[], runId: string, sessionId: string, tasks: PlanTask[], expected: Record<string, { base: 1 | 2 | 3; rework: number }>) {
  const paid = entries.filter(e => e.salary?.runId === runId);
  assert.deepEqual(paid.map(e => e.salary!.taskId).sort(), tasks.map(t => t.id).sort(), 'one salary per task');
  for (const entry of paid) {
    const t = tasks.find(x => x.id === entry.salary!.taskId)!;
    const want = expected[t.id];
    const amounts = pay(want.base, want.rework);
    assert.equal(entry.kind, 'salary');
    assert.equal(entry.agentId, WORKER, 'paid to the member who delivered');
    assert.equal(entry.purchase, undefined);
    assert.deepEqual(entry.salary, {
      runId, taskId: t.id, sessionId, taskTitle: t.title, baseTier: want.base, reworkCount: want.rework, finalTier: amounts.finalTier,
    }, 'salary detail of ' + t.id);
    assert.deepEqual({ gross: entry.gross, member: entry.memberDelta, treasury: entry.treasuryDelta },
      { gross: amounts.gross, member: amounts.member, treasury: amounts.treasury }, 'amounts of ' + t.id);
    assert.equal(entry.memberDelta + entry.treasuryDelta, entry.gross);
  }
}

/** Balances as the sums of the ledger's deltas (members without an entry are absent). */
function sums(entries: LedgerEntry[]): Balances {
  const members: Record<string, number> = {};
  let treasury = 0;
  for (const e of entries) {
    treasury += e.treasuryDelta;
    if (e.agentId !== null) members[e.agentId] = (members[e.agentId] ?? 0) + e.memberDelta;
  }
  return { treasury, members };
}

const ledgerEvents = (events: EventSocket<any>, runId: string): LedgerEvent[] =>
  events.events.filter(e => e.type === 'LEDGER_APPENDED' && (e as LedgerEvent).entries.some(x => x.salary?.runId === runId)) as LedgerEvent[];

/**
 * Waits for an event the kernel sends after everything it sent before: renames the session and
 * waits for that SESSION_UPDATED. Events of earlier work arrive before it on the same socket.
 */
async function barrier(k: PayrollKernel, label: string) {
  const title = 'barrier ' + label;
  assert.equal((await k.kernel.api('PATCH /api/sessions/{id}', { params: { id: k.sessionId }, body: { title } })).status, 200);
  await k.events.waitFor('SESSION_UPDATED', e => e.session.id === k.sessionId && e.session.title === title);
}

// One kernel runs a three-task plan (one task per tier, none sent back) to MERGED. The cases read
// copies of its data folder, so none depends on another.
describe('a merged run pays each task once at its tier', { skip }, () => {
  const cleanups: Array<() => unknown> = [];
  const fixture = { after: (fn: () => unknown) => { cleanups.push(fn); } };
  // A chain, so one member runs at a time and no task spills over to a member whose CLI is not scripted.
  const tasks = [tierTask('high', 3), tierTask('mid', 2, { dependsOn: ['high'] }), tierTask('low', 1, { dependsOn: ['mid'] })];
  let seed: PayrollKernel;
  let runId = '';
  before(async () => {
    seed = await payrollKernel(fixture);
    ({ runId } = await runPlan(seed, { plan: { tasks }, workers: tasks.map(t => writes(t.id)) }));
    await assertThreads(seed, runId, tasks, { high: { attempt: 1 }, mid: { attempt: 1 }, low: { attempt: 1 } });
    await seed.kernel.stop();
  }, { timeout: 300_000 });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });
  const copy = (t: TestContext) => startFlowKernelOnCopy(t, seed.kernel);

  it('one salary per task: 300, 200 and 100 for the high, medium and low task, 10% of each to the treasury', { timeout: 120_000 }, async t => {
    const kernel = await copy(t);
    const entries = await wholeLedger(kernel);
    assertSalaries(entries, runId, seed.sessionId, tasks, { high: { base: 3, rework: 0 }, mid: { base: 2, rework: 0 }, low: { base: 1, rework: 0 } });
    assert.equal(entries.length, 3, 'nothing else in the ledger');
    assert.ok(entries.every(e => Number.isInteger(e.id) && e.id > 0 && Number.isInteger(e.createdAt)));
  });

  it('the first run, stopped before its check for consent and never merged, paid nothing', { timeout: 120_000 }, async t => {
    const kernel = await copy(t);
    const entries = await wholeLedger(kernel);
    assert.deepEqual(entries.filter(e => e.salary?.runId === seed.consentRun), []);
  });

  it('balances in GET /api/world are the ledger sums: the member 540, the treasury 60; ledgerHead is the newest id', { timeout: 120_000 }, async t => {
    const kernel = await copy(t);
    const world = await worldSnapshot(kernel);
    const entries = await wholeLedger(kernel);
    assert.deepEqual(world.balances, sums(entries));
    assert.deepEqual(world.balances, { treasury: 60, members: { [WORKER]: 540 } });
    assert.equal(world.ledgerHead, Math.max(...entries.map(e => e.id)));
    assert.deepEqual(world.inventory, []);
  });

  it('a restart pays nothing more: ledger and balances are unchanged', { timeout: 120_000 }, async t => {
    const kernel = await copy(t);
    const before = await wholeLedger(kernel);
    const world = await worldSnapshot(kernel);
    await kernel.stop();
    const again = await kernel.restart();
    assert.deepEqual(await wholeLedger(again), before);
    assert.deepEqual(await worldSnapshot(again), world);
  });

  it('ledger pages: newest first, limit and before, nextBefore, by member and by treasury', { timeout: 120_000 }, async t => {
    const kernel = await copy(t);
    const all = await ledgerPage(kernel);
    assert.equal(all.entries.length, 3);
    assert.equal(all.nextBefore, null, 'no more entries');
    const ids = all.entries.map(e => e.id);
    assert.deepEqual(ids, [...ids].sort((a, b) => b - a), 'newest first');
    const first = await ledgerPage(kernel, { limit: '2' });
    assert.deepEqual(first.entries.map(e => e.id), ids.slice(0, 2));
    assert.equal(first.nextBefore, ids[1], 'nextBefore is the last id of the page');
    const second = await ledgerPage(kernel, { limit: '2', before: String(first.nextBefore) });
    assert.deepEqual(second.entries.map(e => e.id), ids.slice(2));
    assert.equal(second.nextBefore, null);
    const exact = await ledgerPage(kernel, { limit: '3' });
    assert.deepEqual(exact.entries.map(e => e.id), ids);
    assert.equal(exact.nextBefore, null, 'a full last page has no next page');
    assert.deepEqual((await ledgerPage(kernel, { before: String(ids[0]) })).entries.map(e => e.id), ids.slice(1), 'before is exclusive');
    assert.deepEqual((await ledgerPage(kernel, { before: String(ids[2]) })), { entries: [], nextBefore: null });
    assert.deepEqual((await ledgerPage(kernel, { agentId: WORKER })).entries.map(e => e.id), ids);
    assert.deepEqual(await ledgerPage(kernel, { agentId: 'claude' }), { entries: [], nextBefore: null }, 'a member without entries');
    const treasury = await ledgerPage(kernel, { account: 'treasury' });
    assert.deepEqual(treasury.entries.map(e => e.id), ids, 'every salary moves the treasury');
    assert.ok(treasury.entries.every(e => e.treasuryDelta !== 0));
    const limited = await ledgerPage(kernel, { account: 'treasury', limit: '1' });
    assert.deepEqual(limited.entries.map(e => e.id), ids.slice(0, 1));
    assert.equal(limited.nextBefore, ids[0]);
  });

  it('a ledger query outside the contract is 400 INVALID_LEDGER_QUERY', { timeout: 120_000 }, async t => {
    const kernel = await copy(t);
    const bad: Array<Record<string, string>> = [
      { limit: '0' }, { limit: '201' }, { limit: '-1' }, { limit: 'abc' },
      { before: '0' }, { before: '-3' }, { before: 'abc' },
      { account: 'member' }, { account: 'treasury', agentId: WORKER },
    ];
    for (const query of bad) {
      const answer = await kernel.api<any>('GET /api/world/ledger', { query });
      assert.equal(answer.status, 400, JSON.stringify(query) + ' → ' + JSON.stringify(answer.body));
      assert.equal(answer.body.code, 'INVALID_LEDGER_QUERY', JSON.stringify(query));
    }
    const good: Array<Record<string, string>> = [{ limit: '1' }, { limit: '200' }, { before: '1' }, { agentId: 'no-such-member' }];
    for (const query of good) {
      assert.equal((await kernel.api('GET /api/world/ledger', { query })).status, 200, JSON.stringify(query));
    }
  });
});

describe('payments of single runs', { skip }, () => {
  it('a payment is announced by one LEDGER_APPENDED whose entries and balances match the ledger and the snapshot; saving the run again pays nothing', { timeout: 300_000 }, async t => {
    const k = await payrollKernel(t);
    const tasks = [tierTask('once', 3)];
    const { runId, receipt } = await runPlan(k, { plan: { tasks }, workers: [writes('once')] });
    await assertThreads(k, runId, tasks, { once: { attempt: 1 } });
    const entries = await wholeLedger(k.kernel);
    const event = await k.events.waitFor('LEDGER_APPENDED', e => (e as LedgerEvent).entries.some(x => x.salary?.runId === runId)) as LedgerEvent;
    assertSalaries(entries, runId, k.sessionId, tasks, { once: { base: 3, rework: 0 } });
    assert.deepEqual(event.entries, entries.filter(e => e.salary?.runId === runId), 'the event carries the entries as the ledger lists them');
    assert.equal(event.acquired, undefined, 'a salary acquires nothing');
    const world = await worldSnapshot(k.kernel);
    assert.deepEqual(event.balances, world.balances);
    assert.deepEqual(world.balances, { treasury: 30, members: { [WORKER]: 270 } });
    assert.equal(world.ledgerHead, Math.max(...entries.map(e => e.id)));
    // The delivery check saves the run again (a new revision of a merged run).
    const check = await k.kernel.api<any>('POST /api/sessions/{id}/deliveries/{runId}/check', {
      params: { id: k.sessionId, runId }, body: { revision: receipt.revision, candidate: receipt.candidate } });
    assert.equal(check.status, 200, JSON.stringify(check.body));
    await barrier(k, runId);
    assert.equal(ledgerEvents(k.events, runId).length, 1, 'one LEDGER_APPENDED for the run');
    assert.deepEqual(await wholeLedger(k.kernel), entries);
    assert.deepEqual((await worldSnapshot(k.kernel)).balances, world.balances);
    assert.deepEqual(k.events.invalid.map(e => e.message), []);
  });

  it('a task the review sends back once is paid one tier lower; its dependent task, redone only because of it, is not', { timeout: 300_000 }, async t => {
    const k = await payrollKernel(t);
    const tasks = [tierTask('first', 3), tierTask('next', 3, { dependsOn: ['first'] })];
    const { runId } = await runPlan(k, {
      plan: { tasks }, review: { verdicts: ['NEEDS_REWORK', 'PASS'] },
      workers: [writes('first'), writes('next')],
    });
    assert.deepEqual(k.kernel.calls().filter(c => c.event === 'verdict').map(c => c.verdict), ['NEEDS_REWORK', 'PASS'], 'two reviews');
    await assertThreads(k, runId, tasks, { first: { attempt: 2 }, next: { attempt: 2 } });
    const entries = await wholeLedger(k.kernel);
    assertSalaries(entries, runId, k.sessionId, tasks, { first: { base: 3, rework: 1 }, next: { base: 3, rework: 0 } });
    assert.deepEqual((await worldSnapshot(k.kernel)).balances, { treasury: 20 + 30, members: { [WORKER]: 180 + 270 } });
  });

  it('a medium task the review sends back twice is paid at the floor of tier 1', { timeout: 300_000 }, async t => {
    const k = await payrollKernel(t);
    const tasks = [tierTask('twice', 2)];
    const { runId } = await runPlan(k, {
      plan: { tasks }, review: { verdicts: ['NEEDS_REWORK', 'NEEDS_REWORK', 'PASS'] },
      workers: [writes('twice')],
    });
    assert.deepEqual(k.kernel.calls().filter(c => c.event === 'verdict').map(c => c.verdict), ['NEEDS_REWORK', 'NEEDS_REWORK', 'PASS']);
    await assertThreads(k, runId, tasks, { twice: { attempt: 3 } });
    assertSalaries(await wholeLedger(k.kernel), runId, k.sessionId, tasks, { twice: { base: 2, rework: 2 } });
  });

  it('a task whose own delivery check failed once (the worker wrote nothing) counts one rework', { timeout: 300_000 }, async t => {
    const k = await payrollKernel(t);
    const tasks = [tierTask('retry', 3)];
    const { runId } = await runPlan(k, { plan: { tasks }, workers: [writes('retry', { attempts: [{ write: {}, lines: ['什么也没写'] }, { write: { 'pay/retry.txt': 'retry, attempt 2\n' } }] })] });
    assert.deepEqual(k.kernel.calls().filter(c => c.event === 'attempt' && c.match === '[执行单] retry ').map(c => c.index), [0, 1], 'the worker ran twice');
    await assertThreads(k, runId, tasks, { retry: { attempt: 2 } });
    assertSalaries(await wholeLedger(k.kernel), runId, k.sessionId, tasks, { retry: { base: 3, rework: 1 } });
  });

  it('a run the review blocks is not merged and pays nothing', { timeout: 300_000 }, async t => {
    const k = await payrollKernel(t);
    const tasks = [tierTask('blocked', 3)];
    const { runId } = await runPlan(k, { plan: { tasks }, workers: [writes('blocked')], review: { verdict: 'BLOCKED' } },
      ['INSUFFICIENT_EVIDENCE', 'BLOCKED']);
    assert.deepEqual(k.kernel.calls().filter(c => c.event === 'review').length, 1);
    await barrier(k, runId);
    assert.deepEqual(await ledgerPage(k.kernel), { entries: [], nextBefore: null });
    const world = await worldSnapshot(k.kernel);
    assert.deepEqual(world.balances, { treasury: 0, members: {} });
    assert.equal(world.ledgerHead, 0);
    assert.deepEqual(k.events.events.filter(e => e.type === 'LEDGER_APPENDED'), []);
  });

  it('a run stopped while its worker runs is not merged and pays nothing', { timeout: 300_000 }, async t => {
    const k = await payrollKernel(t);
    k.kernel.setScript({ plan: { tasks: [tierTask('stopped', 3)] }, workers: [writes('stopped', { hang: true })] });
    const runId = await approveNextPlan(k.kernel, k.events, k.sessionId);
    await until(() => k.kernel.calls().some(c => c.event === 'hang'), 'the worker is running');
    assert.equal((await k.kernel.api('POST /api/sessions/{id}/stop-all', { params: { id: k.sessionId } })).status, 200);
    const receipt = await waitForDelivery(k.kernel, k.sessionId, runId, d => !WORKING_REASONS.includes(d.reason));
    assert.notEqual(receipt.reason, 'MERGED');
    await barrier(k, runId);
    assert.deepEqual(await ledgerPage(k.kernel), { entries: [], nextBefore: null });
    assert.deepEqual((await worldSnapshot(k.kernel)).balances, { treasury: 0, members: {} });
    assert.deepEqual(k.events.events.filter(e => e.type === 'LEDGER_APPENDED'), []);
  });

  it('a run interrupted by a kernel stop pays nothing; resumed and published after the restart it pays once, and a further restart pays nothing more', { timeout: 300_000 }, async t => {
    const k = await payrollKernel(t);
    const tasks = [tierTask('resumed', 2)];
    k.kernel.setScript({ plan: { tasks }, workers: [writes('resumed', { hang: true })] });
    const runId = await approveNextPlan(k.kernel, k.events, k.sessionId);
    await until(() => k.kernel.calls().some(c => c.event === 'hang'), 'the worker is running');
    await k.kernel.stop();

    const folders = { root: k.kernel.root, home: k.kernel.home, workspace: k.kernel.workspace };
    const second = await startFlowKernel(t, { reuse: folders });
    const r: PayrollKernel = { kernel: second, events: await second.ws<any>(), sessionId: k.sessionId, consentRun: k.consentRun };
    assert.equal((await waitForDelivery(second, k.sessionId, runId, ['INTERRUPTED'])).integration, 'none');
    assert.deepEqual(await ledgerPage(second), { entries: [], nextBefore: null }, 'an interrupted run is not paid');

    second.setScript({ workers: [writes('resumed')] });
    type Recovery = { runId: string; revision: number; expectedSha: string; actions: string[] };
    const recovery = async (action: string) => until(async () => {
      const list = await second.api<Recovery[]>('GET /api/sessions/{id}/recoveries', { params: { id: k.sessionId } });
      return list.body.find(x => x.runId === runId && x.actions.includes(action));
    }, `the run offers ${action}`, 120_000);
    const act = async (action: string) => {
      const preview = await recovery(action);
      const body = { action, revision: preview.revision, expectedSha: preview.expectedSha, idempotencyKey: action + '-' + runId };
      const answer = await second.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: k.sessionId, runId }, body });
      assert.equal(answer.status, 200, action + ': ' + JSON.stringify(answer.body));
    };
    await act('resume');
    await waitForDelivery(second, k.sessionId, runId, ['AWAITING_MERGE']);
    assert.deepEqual(await ledgerPage(second), { entries: [], nextBefore: null }, 'reviewed but not merged: not paid');
    await act('publish');
    await waitForDelivery(second, k.sessionId, runId, ['MERGED']);
    const entries = await wholeLedger(second);
    await r.events.waitFor('LEDGER_APPENDED', e => (e as LedgerEvent).entries.some(x => x.salary?.runId === runId));
    assertSalaries(entries, runId, k.sessionId, tasks, { resumed: { base: 2, rework: 0 } });
    await barrier(r, runId);
    assert.equal(ledgerEvents(r.events, runId).length, 1);
    await second.stop();

    const third = await startFlowKernel(t, { reuse: folders });
    assert.deepEqual(await wholeLedger(third), entries, 'a restart pays nothing more');
  });
});
