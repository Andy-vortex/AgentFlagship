import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { GOAL, kernelLogTail, policyFor, requestPlan, startFlowKernel, task, until, WORKER, type FlowKernel, type PlanCardEvent, type Script } from '../src/flow.js';
import type { EventSocket } from '../src/kernel.js';

// Plan approval guards, through HTTP and WebSocket only (moved from the TypeScript kernel's
// atomic-plan and planning-approval unit tests): concurrent approvals dispatch one run, an approved
// card survives a restart and is never dispatched again, a stale revision, a revised or a cancelled
// card and another session's card are refused, a text confirmation needs exactly one pending card
// and keeps the card's own goal and attachments, a session without plan approval records the run
// at once, and an edited task keeps the member the user picked.
//
// Every run here stops at the workspace-command gate (the fixture's `test` script is never
// approved), which ends it quickly and deterministically after the worker ran.

const script: Script = {
  plan: { markdown: '## 设置页', tasks: [task('settings', 'src/settings.ts')] },
  reply: { text: '普通聊天回复' },
  workers: [{ match: '[执行单] settings ', write: { 'src/settings.ts': 'export const settings = 1;\n' } }],
};

interface Card {
  id: string;
  type: string;
  content: string;
  planPayload?: { planId: string; status: string; revisionCount: number; runId?: string; originMessageId?: string;
    originalGoal?: string; attachmentIds?: string[]; proposedTasks: Array<{ id: string; agentId: string }> };
}

// New black-box cases are required of the Rust kernel only. They run against the kernel AO_KERNEL_CMD
// names (pnpm test:kernel-rs) and are skipped when the suite falls back to this repository's
// TypeScript kernel.
const skip = process.env.AO_KERNEL_CMD ? false : 'new black-box case, required of the kernel named by AO_KERNEL_CMD only';

describe('plan approval guards', { skip }, () => {
  let kernel: FlowKernel;
  let events: EventSocket<any>;
  let sessionId: string;
  const cleanups: Array<() => unknown> = [];
  const t = { after: (fn: () => unknown) => { cleanups.push(fn); } };
  before(async () => {
    kernel = await startFlowKernel(t, { script });
    events = await kernel.ws<any>();
    sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) })).status, 200);
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  const workers = () => kernel.calls().filter(c => c.event === 'worker').length;
  const messages = async (id = sessionId): Promise<Card[]> => {
    const detail = await kernel.api<any>('GET /api/sessions/{id}', { params: { id } });
    assert.equal(detail.status, 200);
    return detail.body.session.messages;
  };
  const card = async (planId: string, messageId?: string, id = sessionId) =>
    (await messages(id)).find(m => m.type === 'PLAN_APPROVAL_CARD' && m.planPayload?.planId === planId && (!messageId || m.id === messageId));
  const approve = (body: Record<string, unknown>, id = sessionId) =>
    kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id }, body });
  const deliveries = async (id = sessionId): Promise<Array<Record<string, unknown>>> =>
    (await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id }, headers: { 'X-Delivery-View': '1' } })).body.deliveries;
  /** The run reached the workspace-command gate, that is, its worker ran and it settled. */
  const settled = async (runId: string, id = sessionId) => {
    let last: unknown;
    try {
      return await until(async () => {
        const all = await deliveries(id);
        last = all.find(d => d.runId === runId);
        return all.find(d => d.runId === runId && d.reason === 'CHECK_PERMISSION');
      }, 'run ' + runId + ' settled', 90_000);
    } catch (error) {
      throw new Error((error as Error).message + '; last receipt: ' + JSON.stringify(last) + kernelLogTail(kernel), { cause: error });
    }
  };
  const send = async (content: string, extra: Record<string, unknown> = {}, id = sessionId) => {
    const sent = await kernel.api<any>('POST /api/sessions/{id}/messages', { params: { id }, body: { content, ...extra } });
    assert.equal(sent.status, 201, JSON.stringify(sent.body));
    return sent.body.message as { id: string; timestamp: number };
  };
  const cardFor = (origin: string, id = sessionId) => events.waitFor('MESSAGE_UPDATED', (e: PlanCardEvent) =>
    e.message.type === 'PLAN_APPROVAL_CARD' && e.message.sessionId === id && e.message.planPayload?.originMessageId === origin, 60_000) as Promise<PlanCardEvent>;
  const upload = async (name: string) => {
    const form = new FormData();
    form.append('file', new File(['# ' + name + '\n'], name, { type: 'text/markdown' }));
    const res = await kernel.api<any>('POST /api/sessions/{id}/uploads', { params: { id: sessionId }, rawBody: form });
    assert.equal(res.status, 201);
    return res.body.attachment.id as string;
  };

  it('two concurrent approvals of one card dispatch one run; after a restart the card keeps its snapshot and approving again starts nothing', { timeout: 240_000 }, async () => {
    const plan = await requestPlan(kernel, events, sessionId);
    const planId = plan.message.planPayload.planId;
    const runId = 'run_' + planId;
    const body = { planId, messageId: plan.message.id };
    const answers = await Promise.all([approve(body), approve(body)]);
    assert.deepEqual(answers.map(a => a.status), [200, 200], JSON.stringify(answers.map(a => a.body)));
    await settled(runId);
    assert.equal(workers(), 1, 'one worker for one task');
    assert.deepEqual((await deliveries()).filter(d => d.runId === runId).length, 1);
    const approved = await card(planId);
    assert.equal(approved?.planPayload?.status, 'APPROVED');
    assert.equal(approved?.planPayload?.runId, runId);

    await kernel.stop();
    kernel = await startFlowKernel(t, { reuse: { root: kernel.root, home: kernel.home, workspace: kernel.workspace } });
    events = await kernel.ws<any>();
    const reopened = await card(planId);
    assert.deepEqual(reopened, approved, 'the approved card and its snapshot are kept as they were');
    const again = await approve(body);
    assert.equal(again.status, 200, 'approving an approved card again is not an error');
    // Nothing must start: wait a moment for a dispatch that would follow the answer.
    await new Promise(resolve => setTimeout(resolve, 1500));
    assert.equal(workers(), 1, 'no second run of an approved card');
    assert.deepEqual((await deliveries()).filter(d => d.runId === runId).length, 1);
  });

  it('a stale revisionCount is refused and leaves the card pending; the current one dispatches', { timeout: 150_000 }, async () => {
    const plan = await requestPlan(kernel, events, sessionId);
    const planId = plan.message.planPayload.planId;
    const before = workers();
    const stale = await approve({ planId, messageId: plan.message.id, revisionCount: 1 });
    assert.equal(stale.status, 404);
    assert.match(stale.body.error, /版本/);
    assert.equal((await card(planId))?.planPayload?.status, 'PENDING');
    assert.equal(workers(), before);
    assert.deepEqual((await deliveries()).filter(d => d.runId === 'run_' + planId), [], 'no run was recorded');
    const current = await approve({ planId, messageId: plan.message.id, revisionCount: 0 });
    assert.equal(current.status, 200);
    await settled('run_' + planId);
    assert.equal(workers(), before + 1);
  });

  it('a revised card keeps the goal and attachments of its origin and cannot be approved; a cancelled card cannot be approved', { timeout: 150_000 }, async () => {
    const attachment = await upload('original.md');
    const origin = await send(GOAL, { attachmentIds: [attachment] });
    const first = (await cardFor(origin.id)).message;
    const planId = first.planPayload.planId;
    const before = workers();
    const revised = await kernel.api<any>('POST /api/sessions/{id}/plan/revise', {
      params: { id: sessionId }, body: { planId, messageId: first.id, feedback: '保留旧样式' } });
    assert.equal(revised.status, 200);
    const next = (await events.waitFor('MESSAGE_UPDATED', (e: PlanCardEvent) => e.message.type === 'PLAN_APPROVAL_CARD' &&
      e.message.id !== first.id && e.message.planPayload?.status === 'PENDING' && e.message.planPayload.revisionCount === 1, 60_000)).message;
    assert.equal(next.planPayload.originMessageId, origin.id);
    assert.equal(next.planPayload.originalGoal, GOAL);
    assert.deepEqual(next.planPayload.attachmentIds, [attachment]);

    const old = await approve({ planId, messageId: first.id });
    assert.equal(old.status, 404);
    assert.match(old.body.error, /已被修订/);
    const nextId = next.planPayload.planId;
    const cancelled = await kernel.api<any>('POST /api/sessions/{id}/plan/cancel', { params: { id: sessionId }, body: { planId: nextId, messageId: next.id } });
    assert.equal(cancelled.status, 200);
    const refused = await approve({ planId: nextId, messageId: next.id });
    assert.equal(refused.status, 404);
    assert.match(refused.body.error, /已取消/);
    assert.equal(workers(), before, 'nothing was dispatched');
  });

  it('a text confirmation approves the only pending card with its own goal and attachments', { timeout: 150_000 }, async () => {
    const attachment = await upload('confirm.md');
    const origin = await send(GOAL, { attachmentIds: [attachment] });
    const pending = (await cardFor(origin.id)).message;
    const planId = pending.planPayload.planId;
    const before = workers();
    await send('开始执行方案');
    await settled('run_' + planId);
    const approved = await card(planId);
    assert.equal(approved?.planPayload?.status, 'APPROVED');
    assert.equal(approved?.planPayload?.runId, 'run_' + planId);
    assert.equal(approved?.planPayload?.originalGoal, GOAL);
    assert.deepEqual(approved?.planPayload?.attachmentIds, [attachment]);
    assert.equal(workers(), before + 1);
  });

  it('a question that quotes the phrase is no approval; with two pending cards a text confirmation is an ERROR; another session\'s card is refused', { timeout: 180_000 }, async () => {
    const first = (await cardFor((await send(GOAL)).id)).message;
    const before = workers();
    await send('请解释“确认执行”是什么意思');
    await until(async () => (await messages()).some(m => m.content === '普通聊天回复'), 'the supervisor\'s reply');
    assert.equal((await card(first.planPayload.planId))?.planPayload?.status, 'PENDING');

    const second = (await cardFor((await send(GOAL)).id)).message;
    const pendingIds = async () => (await messages()).filter(m => m.type === 'PLAN_APPROVAL_CARD' && m.planPayload?.status === 'PENDING')
      .map(m => m.planPayload!.planId).sort();
    assert.deepEqual(await pendingIds(), [first.planPayload.planId, second.planPayload.planId].sort());
    events.clear();
    await send('确认执行');
    const error = await events.waitFor('ERROR', e => e.sessionId === sessionId);
    assert.match(error.message, /多个|不唯一/);
    assert.deepEqual(await pendingIds(), [first.planPayload.planId, second.planPayload.planId].sort(), 'neither card was approved');

    const other = await kernel.api<any>('POST /api/sessions', { body: { workspacePath: kernel.workspace } });
    assert.equal(other.status, 201);
    const otherId = other.body.session.session?.id ?? other.body.session.id;
    const foreign = await approve({ planId: first.planPayload.planId, messageId: first.id }, otherId);
    assert.equal(foreign.status, 404);
    assert.match(foreign.body.error, /not found|不匹配/);
    assert.equal((await card(first.planPayload.planId))?.planPayload?.status, 'PENDING');
    assert.equal(workers(), before, 'nothing was dispatched');
    for (const c of [first, second]) {
      assert.equal((await kernel.api<any>('POST /api/sessions/{id}/plan/cancel', { params: { id: sessionId }, body: { planId: c.planPayload.planId, messageId: c.id } })).status, 200);
    }
  });

  it('edited tasks: the approval is bound to the plan\'s run id and the re-assigned task runs with the member the user picked', { timeout: 150_000 }, async () => {
    // The plan names gemini (a plain stub) for the second task; the user moves it to the scripted worker.
    const tasks = [task('settings', 'src/settings.ts'), task('second', 'src/second.ts', { agentId: 'gemini', dependsOn: ['settings'] })];
    const workerRules = [...script.workers!, { match: '[执行单] second ', write: { 'src/second.ts': 'export const second = 1;\n' } }];
    kernel.setScript({ ...script, plan: { markdown: '## 两个表单', tasks }, workers: workerRules });
    const plan = await requestPlan(kernel, events, sessionId);
    const planId = plan.message.planPayload.planId;
    assert.deepEqual((plan.message.planPayload.proposedTasks as Array<{ agentId: string }>).map((x: { agentId: string }) => x.agentId), [WORKER, 'gemini']);
    const edited = [tasks[0], { ...tasks[1], agentId: WORKER }];
    const approved = await approve({ planId, messageId: plan.message.id, editedTasks: edited });
    assert.equal(approved.status, 200, JSON.stringify(approved.body));
    await settled('run_' + planId);
    kernel.setScript(script);
    const threads = events.events.filter(e => e.type === 'THREAD_UPDATED' && e.thread.sessionId === sessionId && e.thread.title === '写入 src/second.ts');
    assert.ok(threads.length > 0, 'the re-assigned task ran');
    assert.deepEqual([...new Set(threads.map(e => e.thread.agentId))], [WORKER], 'only the member the user picked ran it');
    // The plain stub logs its argv; a scan only asks for the version.
    const geminiRuns = kernel.calls().filter(c => c.name === 'gemini' && Array.isArray(c.args) && !(c.args as string[]).some(a => a === '--version' || a === '-v'));
    assert.deepEqual(geminiRuns, [], 'the member the plan named was not started');
    const c = await card(planId);
    assert.equal(c?.planPayload?.runId, 'run_' + planId);
    assert.deepEqual(c?.planPayload?.proposedTasks.map(x => [x.id, x.agentId]), [['settings', WORKER], ['second', WORKER]]);
  });

  it('in a session without plan approval the card is approved and its run recorded as the plan arrives', { timeout: 150_000 }, async () => {
    const created = await kernel.api<any>('POST /api/sessions', { body: { workspacePath: kernel.workspace, requirePlanApproval: false } });
    assert.equal(created.status, 201);
    const auto = created.body.session.session?.id ?? created.body.session.id;
    const origin = await send(GOAL, {}, auto);
    // The card of an auto-approved plan is the supervisor's plan message itself.
    const approvedCard = await events.waitFor('MESSAGE_UPDATED', (e: PlanCardEvent) =>
      e.message.sessionId === auto && e.message.planPayload?.originMessageId === origin.id && e.message.planPayload.status === 'APPROVED', 60_000);
    const runId = approvedCard.message.planPayload.runId as string;
    assert.equal(runId, 'run_' + approvedCard.message.planPayload.planId);
    assert.ok((await deliveries(auto)).some(d => d.runId === runId), 'the run is recorded with the approval');
    await settled(runId, auto);
  });

  it('the planner runs Claude with the user\'s own settings only, without tools, MCP servers or hooks', () => {
    // Planning calls are tool-free; the batch review is too, but it also passes a system prompt.
    const plans = kernel.calls().filter(c => c.name === 'claude' && c.event === 'call' && Array.isArray(c.args) &&
      (c.args as string[]).includes('--tools') && !(c.args as string[]).includes('--system-prompt'));
    assert.ok(plans.length > 0);
    for (const call of plans) {
      const args = call.args as string[];
      assert.equal(args[args.indexOf('--setting-sources') + 1], 'user');
      assert.equal(args[args.indexOf('--tools') + 1], '');
      assert.ok(args.includes('--strict-mcp-config'), args.join(' '));
      assert.ok(args.includes('{"disableAllHooks":true}'), args.join(' '));
    }
  });

  it('no event seen on the socket broke the schema', () => {
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});
