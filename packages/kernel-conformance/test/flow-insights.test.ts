import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { kernelLogTail, policyFor, requestPlan, startFlowKernel, task, until, WORKER, type FlowKernel, type PlanCardEvent, type Script } from '../src/flow.js';
import type { EventSocket } from '../src/kernel.js';

// Project insights and the usage of delivery receipts, through HTTP and WebSocket only: a project
// without finished runs has no observations; a run stopped at the consent gate and a merged run
// are observed (single member, their outcomes, the newest first) and profile the worker per role;
// the dispatch preview of the next plan cites that profile; the receipt of a run that made calls
// carries their tally, which the project card of the workbench adds up.
//
// Amounts depend on unit prices, which only API calls with an API-reported usage get, so this file
// checks their shape, not their values.

const script: Script = {
  plan: { tasks: [task('warmup', 'warmup.txt')] },
  workers: [
    { match: '[执行单] warmup ', write: { 'warmup.txt': 'warm\n' } },
    { match: '[执行单] core ', write: { 'src/core.ts': 'export const core = 1;\n' } },
  ],
};

type Cohort = { runs: number; passed: number; merged: number; retried: number; medianMs: number | null; timed: number };
type Profile = { member: string; role: string; tasks: number; first: number; returned: number; retried: number; medianMs: number | null;
  timed: number; quality?: { accepted: number; reworked: number; downstream: number; priced: number; amounts: Record<string, number> } };
type Insights = { schema: string; decisions: Record<string, number>; excluded: Record<string, number>; single: Cohort; team: Cohort;
  profiles: Profile[]; matched: unknown[]; recent: Array<{ mode: string; tasks: number; retried: boolean; outcome: string }> };
type Usage = { rows: Array<Record<string, unknown> & { amount: number | null }>; input: number; output: number; amounts: Record<string, number>;
  unpriced: number; missing: number; estimated: number };

const nonNegative = (value: unknown, label: string) => {
  assert.equal(typeof value, 'number', label);
  assert.ok((value as number) >= 0, label + ' is not negative');
};

describe('project insights and receipt usage', () => {
  let kernel: FlowKernel;
  let events: EventSocket<any>;
  let sessionId: string;
  const cleanups: Array<() => unknown> = [];
  before(async () => {
    kernel = await startFlowKernel({ after: (fn: () => unknown) => { cleanups.push(fn); } }, { script });
    events = await kernel.ws<any>();
    sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) })).status, 200);
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  const insights = async (): Promise<Insights> => {
    const res = await kernel.api<any>('GET /api/sessions/{id}/project-insights', { params: { id: sessionId } });
    assert.equal(res.status, 200);
    return res.body;
  };
  const deliveries = async (): Promise<Array<Record<string, any>>> =>
    (await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId }, headers: { 'X-Delivery-View': '1' } })).body.deliveries;
  const settled = (runId: string, reason: string) => until(async () => (await deliveries()).find(d => d.runId === runId && d.reason === reason),
    `${runId} ${reason}`, 150_000).catch(async error => {
    throw new Error(error.message + ': ' + JSON.stringify((await deliveries()).find(d => d.runId === runId)) + kernelLogTail(kernel), { cause: error });
  });
  const approve = async (card: PlanCardEvent) => {
    const res = await kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId },
      body: { planId: card.message.planPayload.planId, messageId: card.message.id } });
    assert.equal(res.status, 200, JSON.stringify(res.body));
    return 'run_' + card.message.planPayload.planId;
  };
  // Observations are read from settled snapshots; the receipt can be final a moment before that.
  const observed = (runs: number) => until(async () => { const view = await insights(); return view.single.runs >= runs ? view : undefined; },
    `${runs} observed runs`, 30_000);

  let merged: Record<string, any>;
  it('a project without finished runs has no observations', async () => {
    const view = await insights();
    assert.equal(view.schema, 'project-observations-v1');
    const empty = { runs: 0, passed: 0, merged: 0, retried: 0, medianMs: null, timed: 0 };
    assert.deepEqual([view.single, view.team], [empty, empty]);
    assert.deepEqual([view.profiles, view.matched, view.recent], [[], [], []]);
    assert.deepEqual(view.excluded, { unfinished: 0, incomplete: 0, handoff: 0 });
  });

  it('a run stopped at the consent gate is observed as blocked and profiles its worker', { timeout: 180_000 }, async () => {
    const runId = await approve(await requestPlan(kernel, events, sessionId));
    await settled(runId, 'CHECK_PERMISSION');
    const view = await observed(1);
    assert.deepEqual(view.single, { ...view.single, runs: 1, passed: 0, merged: 0, retried: 0, timed: 1 });
    nonNegative(view.single.medianMs, 'single.medianMs');
    assert.deepEqual(view.team.runs, 0);
    assert.deepEqual(view.recent, [{ mode: 'single', tasks: 1, retried: false, outcome: 'blocked' }]);
    assert.deepEqual(view.profiles.map(p => [p.member, p.role, p.tasks, p.first, p.returned, p.retried, p.timed]),
      [[WORKER, 'implement', 1, 1, 1, 0, 1]]);
    assert.deepEqual(view.excluded, { unfinished: 0, incomplete: 0, handoff: 0 });

    const request = (await kernel.api<any>('GET /api/workspace-commands', { query: { workspacePath: kernel.workspace } })).body.requests
      .find((r: { status: string }) => r.status === 'pending');
    assert.equal((await kernel.api<any>('POST /api/workspace-commands/{id}/decision', {
      params: { id: request.id }, body: { decision: 'approve', contentHash: request.contentHash } })).status, 200);
  });

  it('a merged run is observed, the newest first, and its receipt carries the tally of its calls', { timeout: 240_000 }, async () => {
    kernel.setScript({ ...script, plan: { tasks: [task('core', 'src/core.ts')] } });
    const runId = await approve(await requestPlan(kernel, events, sessionId));
    merged = await settled(runId, 'MERGED');
    const view = await observed(2);
    assert.deepEqual(view.single, { ...view.single, runs: 2, passed: 1, merged: 1, retried: 0, timed: 2 });
    assert.deepEqual(view.recent.map(r => r.outcome), ['merged', 'blocked']);
    const profile = view.profiles.find(p => p.member === WORKER && p.role === 'implement');
    assert.ok(profile, JSON.stringify(view.profiles));
    assert.deepEqual([profile.tasks, profile.first, profile.returned, profile.retried, profile.timed], [2, 2, 2, 0, 2]);
    nonNegative(profile.medianMs, 'profile.medianMs');
    if (merged.quality) {
      // The member's share of the reviewed work: the merged task was accepted.
      assert.ok(profile.quality, 'a reviewed task gives its member a quality column');
      assert.equal(profile.quality.accepted, 1);
      for (const k of ['reworked', 'downstream', 'priced'] as const) nonNegative(profile.quality[k], 'quality.' + k);
      assert.equal(typeof profile.quality.amounts, 'object');
    }

    const usage = merged.usage as Usage;
    assert.ok(usage, 'a run that made calls has usage on its receipt');
    for (const k of ['input', 'output', 'unpriced', 'missing', 'estimated'] as const) nonNegative(usage[k], 'usage.' + k);
    assert.equal(typeof usage.amounts, 'object');
    for (const [currency, amount] of Object.entries(usage.amounts)) nonNegative(amount, 'amount ' + currency);
    const worker = usage.rows.filter(r => r.role === 'worker' && r.task === 'core');
    assert.equal(worker.length, 1, JSON.stringify(usage.rows));
    assert.equal(worker[0].attempt, 1);
    assert.ok(usage.rows.every(r => r.amount === null || (typeof r.amount === 'number' && r.amount >= 0)));
    assert.equal(new Set(usage.rows.map(r => r.id)).size, usage.rows.length, 'one row per call');
    assert.ok(usage.unpriced <= usage.rows.length && usage.missing <= usage.rows.length && usage.estimated <= usage.rows.length);
  });

  it('the project card adds up the receipts\' usage', async () => {
    const card = (await kernel.api<any>('GET /api/workbench')).body.projects.find((p: { path: string }) => p.path === kernel.workspace);
    assert.ok(card);
    const receipts = (await deliveries()).filter(d => d.usage);
    assert.equal(card.usage.calls, receipts.reduce((n, d) => n + d.usage.rows.length, 0));
    for (const k of ['input', 'output', 'unpriced', 'missing', 'estimated'] as const)
      assert.equal(card.usage[k], receipts.reduce((n, d) => n + d.usage[k], 0), 'usage.' + k);
    assert.equal(card.usage.runsWithoutUsage, (await deliveries()).length - receipts.length);
  });

  it('the dispatch preview of the next plan cites the worker\'s profile', { timeout: 90_000 }, async () => {
    kernel.setScript({ ...script, plan: { tasks: [task('next', 'src/next.ts')] } });
    const card = await requestPlan(kernel, events, sessionId);
    const planId = card.message.planPayload.planId;
    const preview = await kernel.api<any>('GET /api/sessions/{id}/plan/{planId}/dispatch-preview', { params: { id: sessionId, planId } });
    assert.equal(preview.status, 200);
    const hint = preview.body.hints.find((h: { taskId: string }) => h.taskId === 'next');
    assert.deepEqual(hint.samples.map((p: Profile) => [p.member, p.role, p.tasks]), [[WORKER, 'implement', 2]]);
    assert.match(hint.reason, /样本不足/, 'two tasks are not enough to recommend');
    assert.equal((await kernel.api<any>('POST /api/sessions/{id}/plan/cancel', { params: { id: sessionId },
      body: { planId, messageId: card.message.id } })).status, 200);
  });

  it('no event seen on the socket broke the schema', () => {
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});
