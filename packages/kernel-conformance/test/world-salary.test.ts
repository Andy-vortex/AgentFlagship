import assert from 'node:assert/strict';
import { after, before, describe, it, type TestContext } from 'node:test';
import {
  approveNextPlan, grantTestCommand, policyFor, seenOn, startFlowKernel, startFlowKernelOnCopy, task, until, waitForDelivery, WORKER, WORKING_REASONS,
  type DeliveryReceipt, type FlowKernel, type PlanTask, type ReviewVerdict, type Script, type WorkerRule,
} from '../src/flow.js';
import { kernelFeatures, type EventSocket, type Kernel } from '../src/kernel.js';

// Salaries (stage 3): a merged run pays each of its tasks once, at its tier less one per rework,
// with 20% to the treasury; a run that is not merged pays nothing; saving a run again or restarting
// the kernel pays nothing more. The ledger is read through GET /api/world/ledger and the snapshot,
// the payment is announced by one LEDGER_APPENDED.
//
// Rules: design/stage2-3-world-data.md 3.1 (tiers, rework count, amounts, idempotency, what is not
// paid), world-rulings.md 2 (base pay 100, tiers 100/200/300, treasury gross×20/100 rounded down)
// and 3 (only the member who delivered a task is paid), docs/kernel-contract/world-operations.json
// (ledger query) and packages/shared/src/world.ts (LedgerEntry, WorldSnapshot.ledgerHead).
//
// One fixture kernel runs every run of this file one after another (one kernel start, one consent
// run), and records what the cases need: the ledger and the snapshot right before and right after
// each run, each run's LEDGER_APPENDED events, the review verdicts the stub gave and the attempt each
// thread ended at. A case asserts on its own run's records, so it sees exactly the entries and
// balance changes that run made; cases that need a kernel of their own start one on a copy of the
// fixture's data folder. A run that went wrong fails only the cases about that run.
//
// The world routes exist in the Rust kernel only; a kernel that has them lists `world` in
// AO_KERNEL_FEATURES, otherwise the file is skipped.
//
// Not covered here, because no request can bring it about: the kernel stopping after a run merged
// but before its salaries were written (the startup back-pay of design 3.1 point 7 and 2.5); and
// NO_CHANGES runs. Both belong to the payroll unit tests.

const features = kernelFeatures();
const skip = features.includes('world') ? false : 'AO_KERNEL_FEATURES does not list world';

interface SalaryDetail { runId: string; taskId: string; sessionId: string; taskTitle: string; baseTier: number; reworkCount: number; finalTier: number; payMultiplierPct: number }
interface LedgerEntry {
  id: number; kind: 'salary' | 'purchase' | 'bonus' | 'reward'; createdAt: number; agentId: string | null; gross: number; memberDelta: number; treasuryDelta: number;
  salary?: SalaryDetail; purchase?: unknown; bonus?: { milestoneId: string };
}
interface LedgerPage { entries: LedgerEntry[]; nextBefore: number | null }
interface Balances { treasury: number; members: Record<string, number> }
interface Snapshot { balances: Balances; ledgerHead: number; inventory: unknown[]; catalogVersion: string }
interface LedgerEvent { type: 'LEDGER_APPENDED'; entries: LedgerEntry[]; balances: Balances; acquired?: unknown[] }

/**
 * Design 3.1 point 5 and ruling Q5: gross = 100 × final tier × the position's multiplier; the
 * treasury takes gross × 20 / 100 rounded down; the member the rest.
 */
function pay(baseTier: number, reworkCount: number, multiplier: number) {
  const finalTier = Math.max(1, baseTier - reworkCount);
  const gross = Math.floor(100 * finalTier * multiplier / 100);
  const treasury = Math.floor(gross * 20 / 100);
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

async function ledgerPage(kernel: Kernel, query: Record<string, string> = {}): Promise<LedgerPage> {
  const page = await kernel.api<LedgerPage>('GET /api/world/ledger', { query });
  assert.equal(page.status, 200, JSON.stringify(page.body));
  return page.body;
}

/** Every ledger entry, newest first, read page by page. */
async function wholeLedger(kernel: Kernel): Promise<LedgerEntry[]> {
  const all: LedgerEntry[] = [];
  let cursor: number | null = null;
  for (;;) {
    const page: LedgerPage = await ledgerPage(kernel, { limit: '200', ...(cursor === null ? {} : { before: String(cursor) }) });
    all.push(...page.entries);
    if (page.nextBefore === null) return all;
    cursor = page.nextBefore;
  }
}

async function worldSnapshot(kernel: Kernel): Promise<Snapshot> {
  const world = await kernel.api<Snapshot>('GET /api/world');
  assert.equal(world.status, 200, JSON.stringify(world.body));
  return world.body;
}

/** Asserts one salary per task of the run, each at the tier the table gives, to the worker (WORKER). */
function assertSalaries(entries: LedgerEntry[], runId: string, sessionId: string, tasks: PlanTask[], expected: Record<string, { base: 1 | 2 | 3; rework: number }>, multiplier = 100) {
  const paid = entries.filter(e => e.salary?.runId === runId);
  assert.deepEqual(paid.map(e => e.salary!.taskId).sort(), tasks.map(t => t.id).sort(), 'one salary per task');
  for (const entry of paid) {
    const t = tasks.find(x => x.id === entry.salary!.taskId)!;
    const want = expected[t.id];
    const amounts = pay(want.base, want.rework, multiplier);
    assert.equal(entry.kind, 'salary');
    assert.equal(entry.agentId, WORKER, 'paid to the member who delivered');
    assert.equal(entry.purchase, undefined);
    assert.deepEqual(entry.salary, {
      runId, taskId: t.id, sessionId, taskTitle: t.title, baseTier: want.base, reworkCount: want.rework, finalTier: amounts.finalTier,
      payMultiplierPct: multiplier,
    }, 'salary detail of ' + t.id);
    assert.deepEqual({ gross: entry.gross, member: entry.memberDelta, treasury: entry.treasuryDelta },
      { gross: amounts.gross, member: amounts.member, treasury: amounts.treasury }, 'amounts of ' + t.id);
    assert.equal(entry.memberDelta + entry.treasuryDelta, entry.gross);
  }
}

/** What the first merged run's milestones pay into the treasury: the first delivery, the first of the hardest tier without a rework. */
const FIRST_BONUSES = [['delivery-1', 200], ['tier3-clean-1', 300]] as const;
const FIRST_BONUS_SUM = 500;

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

/** b − a, member by member (members at 0 change left out). */
function difference(a: Balances, b: Balances): Balances {
  const members: Record<string, number> = {};
  for (const id of new Set([...Object.keys(a.members), ...Object.keys(b.members)])) {
    const change = (b.members[id] ?? 0) - (a.members[id] ?? 0);
    if (change !== 0) members[id] = change;
  }
  return { treasury: b.treasury - a.treasury, members };
}

/** What the fixture saw of the world at one moment. */
interface WorldState { ledger: LedgerEntry[]; world: Snapshot }
async function worldState(kernel: Kernel): Promise<WorldState> {
  return { world: await worldSnapshot(kernel), ledger: await wholeLedger(kernel) };
}

/** One run of the fixture and what was recorded around it. */
interface RunRecord {
  runId: string;
  tasks: PlanTask[];
  receipt?: DeliveryReceipt;
  /** The world right before the run was planned. */
  before?: WorldState;
  /** The world once the run ended (for a merged run: settled and its LEDGER_APPENDED received). */
  after?: WorldState;
  /** LEDGER_APPENDED events with an entry of this run, counted after the run was saved again where it was. */
  ledgerEvents: LedgerEvent[];
  /** LEDGER_APPENDED events of any run sent while this run was going on. */
  anyLedgerEvents: number;
  /** Verdicts the stub gave to this run's reviews. */
  verdicts: string[];
  /** Attempt each task's thread ended at. */
  attempts: Record<string, number>;
  /** Anything else a case needs. */
  extra: Record<string, unknown>;
  error?: unknown;
}

interface Fixture { kernel: FlowKernel; events: EventSocket<any>; sessionId: string }

/** The attempt each task's thread of the run ended at (read before any world request of the run). */
async function threadAttempts(f: Fixture, runId: string, tasks: PlanTask[]): Promise<Record<string, number>> {
  const detail = await f.kernel.api<any>('GET /api/sessions/{id}', { params: { id: f.sessionId } });
  const threads = (detail.body.session.threads as Array<{ title: string; runId?: string; attempt?: number }>).filter(th => th.runId === runId);
  return Object.fromEntries(tasks.map(t => [t.id, threads.find(th => th.title === t.title)?.attempt ?? -1]));
}

/**
 * Renames the session and waits for that SESSION_UPDATED: events the kernel sent before arrive
 * before it on the same socket.
 */
async function barrier(f: Fixture, label: string) {
  const title = 'barrier ' + label;
  assert.equal((await f.kernel.api('PATCH /api/sessions/{id}', { params: { id: f.sessionId }, body: { title } })).status, 200);
  await f.events.waitFor('SESSION_UPDATED', e => e.session.id === f.sessionId && e.session.title === title);
}

/**
 * Waits for the facts that end a merged run on the socket, after event number `from`: the run's
 * result message (EXECUTION_FEEDBACK) and the session's completion (SESSION_UPDATED COMPLETED) after
 * it. The kernel settles the run right after these (orchestrator/finish.rs, ops-scheduling.ts); the
 * receipt carries no field that says so.
 */
async function runFinished(f: Fixture, from: number) {
  await until(() => {
    const later = f.events.events.slice(from);
    const feedback = later.findIndex(e => e.type === 'MESSAGE_ADDED' && e.message.sessionId === f.sessionId && e.message.type === 'EXECUTION_FEEDBACK');
    return feedback >= 0 && later.slice(feedback).some(e => e.type === 'SESSION_UPDATED' && e.session.id === f.sessionId && e.session.planStatus === 'COMPLETED');
  }, 'the run\'s result message and the session completed', 120_000);
}

const ledgerEventsOf = (events: EventSocket<any>, runId: string, from = 0): LedgerEvent[] =>
  events.events.slice(from).filter(e => e.type === 'LEDGER_APPENDED' && (e as LedgerEvent).entries.some(x => x.salary?.runId === runId)) as LedgerEvent[];

/** Pads a verdict sequence with the reviews the kernel already had (the stub counts every review). */
function verdictsFrom(kernel: FlowKernel, sequence: ReviewVerdict[]): { reviewsBefore: number; verdicts: ReviewVerdict[] } {
  const reviewsBefore = kernel.calls().filter(c => c.event === 'review').length;
  return { reviewsBefore, verdicts: [...Array<ReviewVerdict>(reviewsBefore).fill('PASS'), ...sequence] };
}
const verdictsSince = (kernel: FlowKernel, reviewsBefore: number) =>
  kernel.calls().filter(c => c.event === 'verdict' && Number(c.index) >= reviewsBefore).map(c => String(c.verdict));

describe('salaries', { skip }, () => {
  const cleanups: Array<() => unknown> = [];
  const fixtureT = { after: (fn: () => unknown) => { cleanups.push(fn); } };
  let folders: { root: string; home: string; workspace: string };
  let sessionId = '';
  let consentRun = '';
  let fixtureError: unknown;
  const runs: Record<string, RunRecord> = {};
  /** How long each part of the fixture took, printed once it is done. */
  const timings: string[] = [];
  const sockets: Array<EventSocket<any>> = [];
  const listen = async (kernel: FlowKernel) => {
    const socket = await kernel.ws<any>();
    sockets.push(socket);
    return socket;
  };
  const tiers = [tierTask('high', 3), tierTask('mid', 2, { dependsOn: ['high'] }), tierTask('low', 1, { dependsOn: ['mid'] })];
  const retryTasks = [tierTask('retry', 3)];
  const reworkTasks = [tierTask('first', 3), tierTask('next', 3, { dependsOn: ['first'] })];
  const twiceTasks = [tierTask('twice', 2)];
  const multipliedTasks = [tierTask('multiplied', 2)];
  const blockedTasks = [tierTask('blocked', 3)];
  const stoppedTasks = [tierTask('stopped', 3)];
  const resumedTasks = [tierTask('resumed', 2)];

  /** Runs `body` for one run, recording into runs[name]; an error is kept for that run's cases. */
  async function step(f: Fixture, name: string, tasks: PlanTask[], body: (r: RunRecord) => Promise<void>) {
    const record: RunRecord = { runId: '', tasks, ledgerEvents: [], anyLedgerEvents: 0, verdicts: [], attempts: {}, extra: {} };
    runs[name] = record;
    const started = Date.now();
    try {
      record.before = await worldState(f.kernel);
      await body(record);
    } catch (error) {
      record.error = error;
    }
    timings.push(`${name} ${((Date.now() - started) / 1000).toFixed(1)} s${record.error ? ' (failed)' : ''}`);
  }

  /** Plans the script, approves it and waits until the receipt says one of `reasons`; records receipt and attempts. */
  async function plan(f: Fixture, record: RunRecord, script: Script, reasons: readonly string[] | ((d: DeliveryReceipt) => boolean)) {
    f.kernel.setScript(script);
    record.runId = await approveNextPlan(f.kernel, f.events, f.sessionId);
    record.receipt = await waitForDelivery(f.kernel, f.sessionId, record.runId, reasons);
  }

  /** A merged run: waits until it settled and its LEDGER_APPENDED arrived, then records the world. */
  async function merged(f: Fixture, record: RunRecord, from: number) {
    await runFinished(f, from);
    await f.events.waitFor('LEDGER_APPENDED', e => (e as LedgerEvent).entries.some(x => x.salary?.runId === record.runId));
    record.attempts = await threadAttempts(f, record.runId, record.tasks);
    record.after = await worldState(f.kernel);
  }

  /** Ends a run's records: a barrier, then the LEDGER_APPENDED events seen since `from`. */
  async function close(f: Fixture, record: RunRecord, from: number) {
    await barrier(f, record.runId || 'run');
    record.ledgerEvents = ledgerEventsOf(f.events, record.runId, from);
    record.anyLedgerEvents = f.events.events.slice(from).filter(e => e.type === 'LEDGER_APPENDED').length;
  }

  before(async () => {
    try {
      const first = await startFlowKernel(fixtureT, { script: { plan: { tasks: [tierTask('setup', 1)] }, workers: [writes('setup')] } });
      folders = { root: first.root, home: first.home, workspace: first.workspace };
      let f: Fixture = { kernel: first, events: await listen(first), sessionId: '' };
      sessionId = f.sessionId = (await first.api<any>('GET /api/bootstrap')).body.activeSession.session.id as string;
      assert.equal((await first.api('PUT /api/routing-policy', { body: policyFor(first.workspace) })).status, 200);
      const consentStarted = Date.now();
      consentRun = await grantTestCommand(first, f.events, sessionId);
      timings.push(`start and consent ${((Date.now() - consentStarted) / 1000).toFixed(1)} s`);

      // Three tasks, one per tier, none sent back; then saved again by the delivery check.
      await step(f, 'tiers', tiers, async r => {
        const from = f.events.events.length;
        await plan(f, r, { plan: { tasks: tiers }, workers: tiers.map(t => writes(t.id)) }, ['MERGED']);
        await merged(f, r, from);
        // The run is settled (its stored state written) shortly after those events, with nothing on the
        // socket to say so. Until then the check answers 409 DELIVERY_CONFLICT; wait (60 s at most)
        // for it to answer, with the latest receipt each time, and accept no other answer meanwhile.
        const check = await until(async () => {
          const latest = await waitForDelivery(f.kernel, sessionId, r.runId, ['MERGED']);
          const answer = await f.kernel.api<any>('POST /api/sessions/{id}/deliveries/{runId}/check', {
            params: { id: sessionId, runId: r.runId }, body: { revision: latest.revision, candidate: latest.candidate } });
          if (answer.status === 409 && answer.body.code === 'DELIVERY_CONFLICT') return undefined;
          return { status: answer.status, body: answer.body };
        }, 'the delivery check of the settled run', 60_000);
        r.extra.check = check;
        await close(f, r, from);
        r.extra.worldEvents = f.events.events.slice(from).filter(e => e.type === 'LEDGER_APPENDED' || (e.type === 'WORLD_MILESTONE' && !e.milestones.every((m: any) => m.id.startsWith('team-'))));
        r.extra.afterCheck = await worldState(f.kernel);
      });

      // A task whose first attempt wrote nothing: its own delivery check sends it back once.
      await step(f, 'retry', retryTasks, async r => {
        const from = f.events.events.length;
        await plan(f, r, { plan: { tasks: retryTasks }, workers: [writes('retry', { attempts: [{ write: {}, lines: ['什么也没写'] }, { write: { 'pay/retry.txt': 'retry, attempt 2\n' } }] })] }, ['MERGED']);
        r.extra.workerCalls = f.kernel.calls().filter(c => c.event === 'attempt' && c.match === '[执行单] retry ').map(c => c.index);
        await merged(f, r, from);
        await close(f, r, from);
      });

      // The review sends the first task back once; the next one is redone only because of it.
      await step(f, 'reworkOnce', reworkTasks, async r => {
        const from = f.events.events.length;
        const { reviewsBefore, verdicts } = verdictsFrom(f.kernel, ['NEEDS_REWORK', 'PASS']);
        await plan(f, r, { plan: { tasks: reworkTasks }, review: { verdicts }, workers: reworkTasks.map(t => writes(t.id)) }, ['MERGED']);
        r.verdicts = verdictsSince(f.kernel, reviewsBefore);
        await merged(f, r, from);
        await close(f, r, from);
      });

      // The review sends a medium task back twice.
      await step(f, 'reworkTwice', twiceTasks, async r => {
        const from = f.events.events.length;
        const { reviewsBefore, verdicts } = verdictsFrom(f.kernel, ['NEEDS_REWORK', 'NEEDS_REWORK', 'PASS']);
        await plan(f, r, { plan: { tasks: twiceTasks }, review: { verdicts }, workers: twiceTasks.map(t => writes(t.id)) }, ['MERGED']);
        r.verdicts = verdictsSince(f.kernel, reviewsBefore);
        await merged(f, r, from);
        await close(f, r, from);
      });

      // The member holds a position at 137 % while the run is paid; then the position goes to 300 %
      // and is taken away again. Nothing is enforced.
      await step(f, 'multiplied', multipliedTasks, async r => {
        const setPosition = async (payMultiplierPct: number, held: boolean) => {
          const org = (await f.kernel.api<any>('GET /api/org')).body;
          const only = (value: any, keys: string[]) => Object.fromEntries(keys.map(key => [key, value[key]]));
          const from = org.positions.find((p: any) => p.id === 'pos.staff').payMultiplierPct;
          const body = {
            revision: org.revision, enforced: org.enforced, rules: org.rules, departments: [],
            payChanges: [{ positionId: 'pos.staff', from, to: payMultiplierPct }],
            positions: org.positions.map((p: any) => ({
              ...only(p, ['id', 'name', 'rank', 'badge', 'grants', 'duties', 'sortOrder']), payMultiplierPct: p.id === 'pos.staff' ? payMultiplierPct : p.payMultiplierPct,
            })),
            members: held ? [{ agentId: WORKER, positionId: 'pos.staff', departmentId: null, reportsTo: null, personalDuty: '', limits: {} }] : [],
          };
          const answer = await f.kernel.api<any>('PUT /api/org', { body });
          assert.equal(answer.status, 200, JSON.stringify(answer.body));
          return answer.body;
        };
        const org = await setPosition(137, true);
        r.extra.enforced = org.enforced;
        const from = f.events.events.length;
        await plan(f, r, { plan: { tasks: multipliedTasks }, workers: multipliedTasks.map(t => writes(t.id)) }, ['MERGED']);
        await merged(f, r, from);
        await setPosition(300, true);
        r.extra.raised = await worldState(f.kernel);
        await setPosition(100, false);
        r.extra.removed = await worldState(f.kernel);
        await close(f, r, from);
      });

      // The review blocks the run.
      await step(f, 'blocked', blockedTasks, async r => {
        const from = f.events.events.length;
        const reviewsBefore = f.kernel.calls().filter(c => c.event === 'review').length;
        await plan(f, r, { plan: { tasks: blockedTasks }, workers: [writes('blocked')], review: { verdict: 'BLOCKED' } }, ['INSUFFICIENT_EVIDENCE', 'BLOCKED']);
        r.extra.reviews = f.kernel.calls().filter(c => c.event === 'review').length - reviewsBefore;
        await close(f, r, from);
        r.after = await worldState(f.kernel);
      });

      // Interrupted by a kernel stop; after the restart resumed, reviewed and published.
      await step(f, 'resumed', resumedTasks, async r => {
        const hangsBefore = f.kernel.calls().filter(c => c.event === 'hang').length;
        f.kernel.setScript({ plan: { tasks: resumedTasks }, workers: [writes('resumed', { hang: true })] });
        r.runId = await approveNextPlan(f.kernel, f.events, sessionId);
        await until(() => f.kernel.calls().filter(c => c.event === 'hang').length > hangsBefore, 'the worker is running');
        await f.kernel.stop();
        const second = await startFlowKernel(fixtureT, { reuse: folders });
        f = { kernel: second, events: await listen(second), sessionId };
        r.extra.interrupted = await waitForDelivery(second, sessionId, r.runId, ['INTERRUPTED']);
        r.extra.whileInterrupted = await worldState(second);
        second.setScript({ workers: [writes('resumed')] });
        type Recovery = { runId: string; revision: number; expectedSha: string; actions: string[] };
        const act = async (action: string) => {
          const preview = await until(async () => {
            const list = await second.api<Recovery[]>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId } });
            return list.body.find(x => x.runId === r.runId && x.actions.includes(action));
          }, `the run offers ${action}`, 120_000);
          const body = { action, revision: preview.revision, expectedSha: preview.expectedSha, idempotencyKey: action + '-' + r.runId, ...seenOn(preview, action) };
          const answer = await second.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: sessionId, runId: r.runId }, body });
          assert.equal(answer.status, 200, action + ': ' + JSON.stringify(answer.body));
        };
        await act('resume');
        await waitForDelivery(second, sessionId, r.runId, ['AWAITING_MERGE']);
        r.extra.whileReviewed = await worldState(second);
        const from = f.events.events.length;
        await act('publish');
        r.receipt = await waitForDelivery(second, sessionId, r.runId, ['MERGED']);
        await f.events.waitFor('LEDGER_APPENDED', e => (e as LedgerEvent).entries.some(x => x.salary?.runId === r.runId));
        r.after = await worldState(second);
        await close(f, r, from);
      });
      // Stop-all while the worker runs (last: a stopped run is left behind in the session).
      await step(f, 'stopped', stoppedTasks, async r => {
        const from = f.events.events.length;
        const hangsBefore = f.kernel.calls().filter(c => c.event === 'hang').length;
        f.kernel.setScript({ plan: { tasks: stoppedTasks }, workers: [writes('stopped', { hang: true })] });
        r.runId = await approveNextPlan(f.kernel, f.events, sessionId);
        await until(() => f.kernel.calls().filter(c => c.event === 'hang').length > hangsBefore, 'the worker is running');
        assert.equal((await f.kernel.api('POST /api/sessions/{id}/stop-all', { params: { id: sessionId } })).status, 200);
        r.receipt = await waitForDelivery(f.kernel, sessionId, r.runId, d => !WORKING_REASONS.includes(d.reason));
        await close(f, r, from);
        r.after = await worldState(f.kernel);
      });

      await f.kernel.stop();
    } catch (error) {
      fixtureError = error;
    }
    console.log('# fixture: ' + timings.join(', '));
  }, { timeout: 20 * 60_000 });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  /** The records of one run; rethrows what went wrong in the fixture for it. */
  function recordOf(name: string): RunRecord & Required<Pick<RunRecord, 'before' | 'after'>> {
    if (fixtureError) throw fixtureError;
    const record = runs[name];
    assert.ok(record, 'the fixture ran ' + name);
    if (record.error) throw record.error;
    assert.ok(record.before && record.after, 'the world was recorded around ' + name);
    return record as RunRecord & Required<Pick<RunRecord, 'before' | 'after'>>;
  }
  /** Entries the run added: everything in the ledger after it that was not there before it. */
  const added = (r: { before: WorldState; after: WorldState }) => r.after.ledger.filter(e => !r.before.ledger.some(b => b.id === e.id));
  const copy = (t: TestContext) => {
    if (fixtureError) throw fixtureError;
    return startFlowKernelOnCopy(t, folders);
  };

  it('a merged run pays one salary per task: 300, 200 and 100 for the high, medium and low task, 20% of each to the treasury', () => {
    const r = recordOf('tiers');
    assert.deepEqual(r.attempts, { high: 1, mid: 1, low: 1 }, 'no task was sent back');
    const entries = added(r);
    assertSalaries(entries, r.runId, sessionId, tiers, { high: { base: 3, rework: 0 }, mid: { base: 2, rework: 0 }, low: { base: 1, rework: 0 } });
    const bonuses = entries.filter(e => e.kind !== 'salary').reverse();
    assert.deepEqual(bonuses.map(e => [e.kind, e.agentId, e.gross, e.memberDelta, e.treasuryDelta, e.bonus?.milestoneId]),
      FIRST_BONUSES.map(([id, coins]) => ['bonus', null, coins, 0, coins, id]), 'the milestones this run reached');
    assert.equal(entries.length, 3 + 2, 'nothing else entered the ledger');
    assert.ok(entries.every(e => Number.isInteger(e.id) && e.id > 0 && Number.isInteger(e.createdAt)));
  });

  it('the first run, stopped before its check for consent and never merged, paid nothing', () => {
    const r = recordOf('tiers');
    assert.deepEqual(r.before.ledger, [], 'the ledger was empty after the consent run');
    assert.deepEqual(r.before.world.balances, { treasury: 0, members: {} });
    assert.equal(r.before.world.ledgerHead, 0);
    assert.deepEqual(r.after.ledger.filter(e => e.salary?.runId === consentRun), []);
  });

  it('balances in GET /api/world are the ledger sums: the member 480, the treasury 120 and the bonuses; ledgerHead is the newest id', () => {
    const r = recordOf('tiers');
    assert.deepEqual(r.after.world.balances, sums(r.after.ledger));
    assert.deepEqual(difference(r.before.world.balances, r.after.world.balances), { treasury: 120 + FIRST_BONUS_SUM, members: { [WORKER]: 480 } });
    assert.deepEqual(r.after.world.balances, { treasury: 120 + FIRST_BONUS_SUM, members: { [WORKER]: 480 } });
    assert.equal(r.after.world.ledgerHead, Math.max(...r.after.ledger.map(e => e.id)));
    assert.deepEqual(r.after.world.inventory, []);
  });

  it('a payment is announced by one LEDGER_APPENDED whose entries and balances match the ledger and the snapshot; saving the run again pays nothing', () => {
    const r = recordOf('tiers');
    assert.equal(r.ledgerEvents.length, 1, 'one LEDGER_APPENDED for the run');
    assert.equal(r.anyLedgerEvents, 1, 'and no other');
    const [event] = r.ledgerEvents;
    // ws.md: an event lists its entries oldest first (ascending id); the ledger pages list them newest first.
    assert.deepEqual(event.entries, [...added(r)].reverse(), 'the event carries the entries as the ledger has them, oldest first');
    assert.equal(event.acquired, undefined, 'a salary acquires nothing');
    assert.deepEqual(event.balances, r.after.world.balances);
    // The delivery check, once the run settled, saves the merged run again (a new revision).
    assert.deepEqual(r.extra.check, { status: 200, body: { ok: true, duplicate: true } });
    const again = r.extra.afterCheck as WorldState;
    assert.deepEqual(again.ledger, r.after.ledger);
    assert.deepEqual(again.world.balances, r.after.world.balances);
    assert.equal(again.world.ledgerHead, r.after.world.ledgerHead);
  });

  it('the milestones the first run reached are announced once, after its LEDGER_APPENDED, and are in the snapshot', async () => {
    const r = recordOf('tiers');
    const events = r.extra.worldEvents as any[];
    assert.deepEqual(events.map(e => e.type), ['LEDGER_APPENDED', 'WORLD_MILESTONE']);
    const { milestones } = events[1];
    assert.deepEqual(milestones.map((m: any) => [m.id, m.agentId, m.bonus, m.backfilled]).sort(), [
      ...FIRST_BONUSES.map(([id, coins]) => [id, null, coins, false]),
      ['member-clean-1', WORKER, 0, false], ['member-delivery-1', WORKER, 0, false],
    ].sort());
    const world = r.after.world as any;
    for (const m of milestones) assert.deepEqual(world.milestones.find((x: any) => x.id === m.id && x.agentId === m.agentId), m);
    const paid = added(r).filter(e => e.kind === 'salary');
    assert.deepEqual(world.memberStats[WORKER], {
      deliveries: 3, cleanTier3: 1, reworkedDelivered: 0, firstPaidAt: Math.min(...paid.map(e => e.createdAt)), joinedAt: null,
      badges: milestones.filter((m: any) => m.agentId === WORKER).map((m: any) => m.id),
    });
  });

  it('a task whose own delivery check failed once (the worker wrote nothing) counts one rework', () => {
    const r = recordOf('retry');
    assert.deepEqual(r.extra.workerCalls, [0, 1], 'the worker ran twice');
    assert.deepEqual(r.attempts, { retry: 2 });
    const entries = added(r);
    assertSalaries(entries, r.runId, sessionId, retryTasks, { retry: { base: 3, rework: 1 } });
    assert.equal(entries.length, 1);
    assert.deepEqual(difference(r.before.world.balances, r.after.world.balances), { treasury: 40, members: { [WORKER]: 160 } });
  });

  it('a task the review sends back once is paid one tier lower; its dependent task, redone only because of it, is not', () => {
    const r = recordOf('reworkOnce');
    assert.deepEqual(r.verdicts, ['NEEDS_REWORK', 'PASS'], 'two reviews');
    assert.deepEqual(r.attempts, { first: 2, next: 2 });
    const entries = added(r);
    assertSalaries(entries, r.runId, sessionId, reworkTasks, { first: { base: 3, rework: 1 }, next: { base: 3, rework: 0 } });
    assert.equal(entries.length, 2);
    assert.deepEqual(difference(r.before.world.balances, r.after.world.balances), { treasury: 40 + 60, members: { [WORKER]: 160 + 240 } });
    assert.equal(r.ledgerEvents.length, 1);
  });

  it('a medium task the review sends back twice is paid at the floor of tier 1', () => {
    const r = recordOf('reworkTwice');
    assert.deepEqual(r.verdicts, ['NEEDS_REWORK', 'NEEDS_REWORK', 'PASS']);
    assert.deepEqual(r.attempts, { twice: 3 });
    const entries = added(r);
    assertSalaries(entries, r.runId, sessionId, twiceTasks, { twice: { base: 2, rework: 2 } });
    assert.equal(entries.length, 1);
    assert.deepEqual(difference(r.before.world.balances, r.after.world.balances), { treasury: 20, members: { [WORKER]: 80 } });
  });

  it('a member whose position pays 137 % gets 274 for a medium task, the treasury 20% rounded down; changing the position later changes no entry', () => {
    const r = recordOf('multiplied');
    assert.equal(r.extra.enforced, false);
    const entries = added(r);
    assertSalaries(entries, r.runId, sessionId, multipliedTasks, { multiplied: { base: 2, rework: 0 } }, 137);
    assert.equal(entries.length, 1);
    assert.deepEqual(difference(r.before.world.balances, r.after.world.balances), { treasury: 54, members: { [WORKER]: 220 } });
    assert.deepEqual(r.ledgerEvents.map(e => e.entries), [entries]);
    for (const later of [r.extra.raised, r.extra.removed] as WorldState[]) {
      assert.deepEqual(later.ledger, r.after.ledger);
      assert.deepEqual(later.world.balances, r.after.world.balances);
    }
  });

  it('a run the review blocks is not merged and pays nothing', () => {
    const r = recordOf('blocked');
    assert.equal(r.extra.reviews, 1);
    assert.deepEqual(r.after.ledger, r.before.ledger);
    assert.deepEqual(r.after.world.balances, r.before.world.balances);
    assert.equal(r.after.world.ledgerHead, r.before.world.ledgerHead);
    assert.equal(r.anyLedgerEvents, 0, 'no LEDGER_APPENDED');
  });

  it('a run stopped while its worker runs is not merged and pays nothing', () => {
    const r = recordOf('stopped');
    assert.notEqual(r.receipt?.reason, 'MERGED');
    assert.deepEqual(r.after.ledger, r.before.ledger);
    assert.deepEqual(r.after.world.balances, r.before.world.balances);
    assert.equal(r.anyLedgerEvents, 0, 'no LEDGER_APPENDED');
  });

  it('a run interrupted by a kernel stop pays nothing; resumed and published after the restart it pays once', () => {
    const r = recordOf('resumed');
    assert.equal((r.extra.interrupted as DeliveryReceipt).integration, 'none');
    assert.deepEqual((r.extra.whileInterrupted as WorldState).ledger, r.before.ledger, 'an interrupted run is not paid');
    assert.deepEqual((r.extra.whileReviewed as WorldState).ledger, r.before.ledger, 'reviewed but not merged: not paid');
    const entries = added(r);
    assertSalaries(entries, r.runId, sessionId, resumedTasks, { resumed: { base: 2, rework: 0 } });
    assert.equal(entries.length, 1);
    assert.equal(r.ledgerEvents.length, 1);
  });

  it('a restart pays nothing more: ledger and balances are unchanged', { timeout: 120_000 }, async t => {
    const r = recordOf('resumed');
    const kernel = await copy(t);
    const ledger = await wholeLedger(kernel);
    assert.deepEqual(ledger, r.after.ledger, 'the ledger as the fixture left it');
    const world = await worldSnapshot(kernel);
    await kernel.stop();
    const again = await kernel.restart();
    assert.deepEqual(await wholeLedger(again), ledger);
    assert.deepEqual(await worldSnapshot(again), world);
  });

  it('ledger pages: newest first, limit and before, nextBefore, by member and by treasury', { timeout: 120_000 }, async t => {
    const kernel = await copy(t);
    const all = await wholeLedger(kernel);
    const ids = all.map(e => e.id);
    assert.ok(ids.length >= 4, 'the fixture left several entries');
    assert.deepEqual(ids, [...ids].sort((a, b) => b - a), 'newest first');
    const full = await ledgerPage(kernel);
    assert.deepEqual(full.entries.map(e => e.id), ids.slice(0, 50));
    assert.equal(full.nextBefore, ids.length > 50 ? ids[49] : null, 'default limit 50; no more entries');
    const first = await ledgerPage(kernel, { limit: '2' });
    assert.deepEqual(first.entries.map(e => e.id), ids.slice(0, 2));
    assert.equal(first.nextBefore, ids[1], 'nextBefore is the last id of the page');
    const second = await ledgerPage(kernel, { limit: '2', before: String(first.nextBefore) });
    assert.deepEqual(second.entries.map(e => e.id), ids.slice(2, 4));
    const rest = await ledgerPage(kernel, { limit: '200', before: String(ids[1]) });
    assert.deepEqual(rest.entries.map(e => e.id), ids.slice(2));
    assert.equal(rest.nextBefore, null, 'the last page has no next page');
    const exact = await ledgerPage(kernel, { limit: String(ids.length) });
    assert.deepEqual(exact.entries.map(e => e.id), ids);
    assert.equal(exact.nextBefore, null, 'a full last page has no next page');
    assert.deepEqual((await ledgerPage(kernel, { before: String(ids[0]) })).entries.map(e => e.id), ids.slice(1, 51), 'before is exclusive');
    assert.deepEqual((await ledgerPage(kernel, { before: String(ids.at(-1)) })), { entries: [], nextBefore: null });
    assert.deepEqual((await ledgerPage(kernel, { agentId: WORKER, limit: '200' })).entries.map(e => e.id),
      all.filter(e => e.kind === 'salary').map(e => e.id), 'every salary went to the worker');
    assert.deepEqual(await ledgerPage(kernel, { agentId: 'claude' }), { entries: [], nextBefore: null }, 'a member without entries');
    const treasury = await ledgerPage(kernel, { account: 'treasury', limit: '200' });
    assert.deepEqual(treasury.entries.map(e => e.id), ids, 'every salary and bonus moves the treasury');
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

  it('no event seen on the fixture\'s sockets broke the schema', () => {
    if (fixtureError) throw fixtureError;
    assert.deepEqual(sockets.flatMap(socket => socket.invalid.map(e => e.message)), []);
  });
});
