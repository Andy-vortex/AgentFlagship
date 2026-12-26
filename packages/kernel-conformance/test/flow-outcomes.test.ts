// Worker outcome and planning cases carried over from the deleted TypeScript kernel tests
// (5cd67ea). Each test name starts with the original TS test file it comes from.
// Cases that read run snapshots or mutate workspace command approval state start their own kernel
// and only open the database read-only after stopping that kernel.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { after, before, describe, it } from 'node:test';
import {
  approveAsShown,
  shownOn,
  GOAL,
  TEST_SCRIPT,
  approveNextPlan,
  isSameProcessAlive,
  killByIdentity,
  policyFor,
  spawnOutsider,
  startFlowKernel,
  task,
  until,
  waitForDelivery,
  WORKER,
  type FlowKernel,
  type WorkerRule,
} from '../src/flow.js';
import { startFakeProvider } from '../src/fake-provider.js';
import { type EventSocket } from '../src/kernel.js';
import { dbPath } from '../src/world-db.js';

interface QuarantineEntry {
  path: string;
  workspacePath: string;
  branchName?: string;
  reason: string;
  pids: number[];
  at: number;
  kind?: string;
  threadId?: string;
}

function runSnapshot(home: string, runId: string): any {
  const db = new DatabaseSync(dbPath(home), { readOnly: true });
  try {
    const row = db
      .prepare('SELECT value_json FROM app_settings WHERE key = ?')
      .get('orchestration_run:' + runId) as { value_json?: string } | undefined;
    return row?.value_json ? JSON.parse(row.value_json) : undefined;
  } finally {
    db.close();
  }
}

function quarantineList(home: string): QuarantineEntry[] {
  const file = dbPath(home);
  if (!existsSync(file)) return [];
  const db = new DatabaseSync(file, { readOnly: true });
  try {
    const row = db.prepare("SELECT value_json FROM app_settings WHERE key = 'worktree_quarantine:v1'").get() as
      | { value_json?: string }
      | undefined;
    if (!row?.value_json) return [];
    const parsed = JSON.parse(row.value_json) as unknown;
    return Array.isArray(parsed) ? (parsed as QuarantineEntry[]) : [];
  } finally {
    db.close();
  }
}

function samePath(a: string, b: string): boolean {
  const norm = (p: string) => {
    const clean = p.replace(/^\\\\\?\\/, '');
    const resolved = existsSync(clean) ? realpathSync.native(clean) : path.resolve(clean);
    return process.platform === 'win32' ? resolved.toLowerCase() : resolved;
  };
  return norm(a) === norm(b);
}

/** A process that ended but was not reaped yet (a zombie on Linux) counts as gone. */
function alive(pid: number): boolean {
  try { process.kill(pid, 0); } catch { return false; }
  if (process.platform !== 'linux') return true;
  try { return !/^\d+ \(.*\) Z/.test(readFileSync(`/proc/${pid}/stat`, 'utf8')); } catch { return false; }
}

async function messages(k: FlowKernel, sid: string): Promise<any[]> {
  const detail = await k.api<any>('GET /api/sessions/{id}', { params: { id: sid } });
  assert.equal(detail.status, 200);
  return detail.body.session.messages;
}

async function threads(k: FlowKernel, sid: string): Promise<any[]> {
  const detail = await k.api<any>('GET /api/sessions/{id}', { params: { id: sid } });
  assert.equal(detail.status, 200);
  return detail.body.session.threads;
}

async function sessionOf(k: FlowKernel, sid: string): Promise<any> {
  const detail = await k.api<any>('GET /api/sessions/{id}', { params: { id: sid } });
  assert.equal(detail.status, 200);
  return detail.body.session.session;
}

async function newSession(k: FlowKernel, body: Record<string, unknown>): Promise<any> {
  const res = await k.api<any>('POST /api/sessions', { body });
  assert.equal(res.status, 201, JSON.stringify(res.body));
  return res.body.session.session;
}

async function upload(k: FlowKernel, sid: string, name: string): Promise<string> {
  const form = new FormData();
  form.append('file', new File(['# ' + name + '\n'], name, { type: 'text/markdown' }));
  const res = await k.api<any>('POST /api/sessions/{id}/uploads', { params: { id: sid }, rawBody: form });
  assert.equal(res.status, 201, JSON.stringify(res.body));
  return res.body.attachment.id as string;
}

async function send(k: FlowKernel, sid: string, content: string, extra: Record<string, unknown> = {}): Promise<{ id: string; timestamp: number }> {
  const sent = await k.api<any>('POST /api/sessions/{id}/messages', { params: { id: sid }, body: { content, ...extra } });
  assert.equal(sent.status, 201, JSON.stringify(sent.body));
  return sent.body.message as { id: string; timestamp: number };
}

function cardOf(k: FlowKernel, sid: string, originId: string): Promise<any> {
  return until(
    async () => (await messages(k, sid)).find((m: any) => m.planPayload?.originMessageId === originId),
    'plan message of ' + originId,
    60_000,
  );
}

async function deliveries(k: FlowKernel, sid: string): Promise<Array<Record<string, unknown>>> {
  return (await k.api<any>('GET /api/sessions/{id}/recoveries', {
    params: { id: sid },
    headers: { 'X-Delivery-View': '1' },
  })).body.deliveries;
}

describe('worker outcomes and planning carried over from the TypeScript kernel tests', () => {
  let kernel: FlowKernel;
  let events: EventSocket<any>;
  let sessionId: string;
  const cleanups: Array<() => unknown> = [];
  before(async () => {
    kernel = await startFlowKernel(
      { after: (fn: () => unknown) => { cleanups.push(fn); } },
      { env: { AF_ENV_PROBE: 'kept', ELECTRON_RUN_AS_NODE: '1' } },
    );
    events = await kernel.ws<any>();
    sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) })).status, 200);
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  it("worker-env: the worker process gets no kernel launch variables and keeps the user's own", { timeout: 120_000 }, async () => {
    kernel.setScript({
      plan: { tasks: [task('env1', 'src/env1.ts')] },
      workers: [{
        match: '[执行单] env1 ',
        write: { 'src/env1.ts': 'export const env1 = 1;\n' },
        env: ['PORT', 'AGENT_OFFICE_WORKSPACE', 'ELECTRON_RUN_AS_NODE', 'AF_ENV_PROBE', 'AGENT_OFFICE_ROLE'],
      }],
    });
    const runId = await approveNextPlan(kernel, events, sessionId);
    await waitForDelivery(kernel, sessionId, runId, ['CHECK_PERMISSION']);

    const envLogs = kernel.calls().filter(c => c.event === 'env' && c.match === '[执行单] env1 ');
    assert.equal(envLogs.length, 1);
    assert.deepEqual(envLogs[0].env, {
      PORT: null,
      AGENT_OFFICE_WORKSPACE: null,
      ELECTRON_RUN_AS_NODE: null,
      AF_ENV_PROBE: 'kept',
      AGENT_OFFICE_ROLE: 'worker',
    });
  });

  it('planning-approval: plan-only wins over a session without plan approval and over an @mention', { timeout: 120_000 }, async () => {
    const s1 = await newSession(kernel, { workspacePath: kernel.workspace, requirePlanApproval: false });
    kernel.setScript({
      plan: { tasks: [task('pa1', 'src/pa1.ts')] },
      workers: [{ match: '[执行单] pa1 ', write: { 'src/pa1.ts': 'export const pa1 = 1;\n' } }],
    });
    const w0 = kernel.calls().filter(c => c.event === 'worker').length;
    const origin = await send(kernel, s1.id, '@' + WORKER + ' 只做方案，不要执行：' + GOAL);
    const card = await cardOf(kernel, s1.id, origin.id);

    assert.equal(card.type, 'PLAN_APPROVAL_CARD');
    assert.equal(card.planPayload.status, 'PENDING');
    assert.equal(card.planPayload.runId, undefined);
    assert.equal(card.planPayload.originalGoal, '只做方案，不要执行：' + GOAL);
    assert.deepEqual(card.planPayload.attachmentIds, []);
    assert.deepEqual(card.planPayload.proposedTasks.map((t: any) => t.id), ['pa1']);
    assert.deepEqual((await deliveries(kernel, s1.id)).filter(d => d.runId === 'run_' + card.planPayload.planId), []);
    assert.deepEqual(await threads(kernel, s1.id), []);
    assert.equal((await sessionOf(kernel, s1.id)).planStatus, 'AWAITING_PLAN_APPROVAL');
    assert.equal(kernel.calls().filter(c => c.event === 'worker').length, w0);
  });

  it('planning-approval: a text confirmation dispatches the only pending card with its own goal and attachments; a later message does not change them', { timeout: 180_000 }, async () => {
    const s2 = await newSession(kernel, { workspacePath: kernel.workspace, requirePlanApproval: false });
    const original = await upload(kernel, s2.id, 'original.md');
    const latest = await upload(kernel, s2.id, 'latest.md');
    const workerRules: WorkerRule[] = [
      { match: '[执行单] pa2a ', write: { 'src/pa2a.ts': 'export const a = 1;\n' } },
      { match: '[执行单] pa2b ', write: { 'src/pa2b.ts': 'export const b = 1;\n' } },
    ];
    kernel.setScript({ plan: { tasks: [task('pa2a', 'src/pa2a.ts')] }, workers: workerRules });

    const a = await send(kernel, s2.id, '只做方案，不要执行：' + GOAL, { attachmentIds: [original] });
    const cardA = await cardOf(kernel, s2.id, a.id);
    assert.equal(cardA.planPayload.status, 'PENDING');
    assert.deepEqual(cardA.planPayload.attachmentIds, [original]);

    kernel.setScript({ plan: { tasks: [task('pa2b', 'src/pa2b.ts')] }, workers: workerRules });
    const b = await send(kernel, s2.id, '另一个目标：' + GOAL, { attachmentIds: [latest] });
    const cardB = await until(
      async () => (await messages(kernel, s2.id)).find((m: any) => m.planPayload?.originMessageId === b.id && m.planPayload.status === 'APPROVED'),
      'auto-approved plan of the second message',
      60_000,
    );
    await waitForDelivery(kernel, s2.id, cardB.planPayload.runId, ['CHECK_PERMISSION']);

    const cardAAgain = (await messages(kernel, s2.id)).find((m: any) => m.id === cardA.id);
    assert.equal(cardAAgain.planPayload.status, 'PENDING');
    assert.deepEqual(cardAAgain.planPayload.attachmentIds, [original]);
    assert.equal(cardAAgain.planPayload.originalGoal, '只做方案，不要执行：' + GOAL);

    await send(kernel, s2.id, '开始执行方案', { shown: await shownOn(kernel, s2.id, cardA.planPayload.planId) });
    const approved = await until(
      async () => (await messages(kernel, s2.id)).find((m: any) => m.id === cardA.id && m.planPayload.status === 'APPROVED'),
      'card A approved',
      60_000,
    );
    await waitForDelivery(kernel, s2.id, 'run_' + cardA.planPayload.planId, ['CHECK_PERMISSION']);

    assert.equal(approved.planPayload.runId, 'run_' + cardA.planPayload.planId);
    assert.equal(approved.planPayload.originalGoal, '只做方案，不要执行：' + GOAL);
    assert.deepEqual(approved.planPayload.attachmentIds, [original]);

    const allThreads = await threads(kernel, s2.id);
    const thA = allThreads.find((th: any) => th.title === '写入 src/pa2a.ts');
    const thB = allThreads.find((th: any) => th.title === '写入 src/pa2b.ts');
    assert.ok(thA, 'thread for pa2a must exist');
    assert.ok(thB, 'thread for pa2b must exist');
    assert.deepEqual(thA.attachments.map((x: any) => x.id), [original]);
    assert.deepEqual(thB.attachments.map((x: any) => x.id), [latest]);
    assert.equal(kernel.calls().filter(c => c.event === 'worker' && c.match === '[执行单] pa2a ').length, 1);
  });

  it('planning-approval: an invalid model plan is repaired once, then left blocked and never dispatched', { timeout: 120_000 }, async () => {
    const s5 = await newSession(kernel, { workspacePath: kernel.workspace, requirePlanApproval: false });
    kernel.setScript({ plan: { tasks: [task('pa5', 'src/pa5.ts', { dependsOn: ['missing'] })] } });
    const p0 = kernel.calls().filter(c => c.name === 'claude' && c.event === 'plan').length;
    const w0 = kernel.calls().filter(c => c.event === 'worker').length;

    const o = await send(kernel, s5.id, GOAL);
    const card = await cardOf(kernel, s5.id, o.id);

    assert.equal(card.type, 'PLAN_APPROVAL_CARD');
    assert.equal(card.planPayload.status, 'PENDING');
    assert.deepEqual(card.planPayload.proposedTasks, []);
    assert.equal(card.planPayload.runId, undefined);
    assert.ok(card.planPayload.planningDiagnostics.includes('CLI 方案 JSON 无效：任务依赖指向不存在的任务'));
    assert.ok(card.planPayload.planningDiagnostics.includes('CLI 结构修复后方案 JSON 无效：任务依赖指向不存在的任务'));
    assert.ok(card.content.startsWith('## 方案生成受阻'));
    assert.match(card.content, /CLI 方案 JSON 无效/);
    assert.equal(card.planPayload.planningInfo.source, 'blocked');
    assert.deepEqual(
      card.planPayload.planningInfo.attempts.map((x: any) => [x.repair, x.result]),
      [[false, 'invalid'], [true, 'invalid']],
    );
    assert.equal(kernel.calls().filter(c => c.name === 'claude' && c.event === 'plan').length, p0 + 2);
    assert.equal(kernel.calls().filter(c => c.event === 'worker').length, w0);
    assert.deepEqual((await deliveries(kernel, s5.id)).filter(d => d.runId === 'run_' + card.planPayload.planId), []);
    assert.deepEqual(await threads(kernel, s5.id), []);

    const approve = await approveAsShown(kernel, s5.id, { planId: card.planPayload.planId, messageId: card.id });
    assert.equal(approve.status, 404);
    assert.match(approve.body.error, /没有可执行任务/);
    assert.equal(kernel.calls().filter(c => c.event === 'worker').length, w0);
  });

  it('planning-approval: stop-all ends a hanging planner; no plan, no second planner call, no worker', { timeout: 120_000 }, async () => {
    const s17 = await newSession(kernel, { workspacePath: kernel.workspace });
    kernel.setScript({ plan: { hang: true } });
    const h0 = kernel.calls().filter(c => c.name === 'claude' && c.event === 'hang').length;
    const p0 = kernel.calls().filter(c => c.name === 'claude' && c.event === 'plan').length;
    const w0 = kernel.calls().filter(c => c.event === 'worker').length;

    const o = await send(kernel, s17.id, GOAL);
    const hung = await until(
      () => kernel.calls().filter(c => c.name === 'claude' && c.event === 'hang')[h0],
      'planner stub hanging',
      60_000,
    );
    const pid = hung.pid as number;
    const placeholder = (await events.waitFor(
      'MESSAGE_ADDED',
      e => e.message.sessionId === s17.id && e.message.type === 'SUPERVISOR_PLAN' && e.message.timestamp >= o.timestamp,
      30_000,
    )).message;

    try {
      const stopRes = await kernel.api<any>('POST /api/sessions/{id}/stop-all', { params: { id: s17.id } });
      assert.equal(stopRes.status, 200);
      assert.deepEqual(stopRes.body, { ok: true });
      await events.waitFor(
        'MESSAGE_UPDATED',
        e => e.message.id === placeholder.id && e.message.content === '规划已取消，未派发任务。',
        30_000,
      );
      await until(() => !alive(pid), 'the planner stub exited', 30_000);

      const msgs = await messages(kernel, s17.id);
      assert.equal(msgs.find((m: any) => m.planPayload?.originMessageId === o.id), undefined);
      const updatedPlaceholder = msgs.find((m: any) => m.id === placeholder.id);
      assert.equal(updatedPlaceholder.content, '规划已取消，未派发任务。');
      assert.equal(updatedPlaceholder.planPayload, undefined);
      assert.ok(msgs.some((m: any) => m.type === 'SYSTEM_EVENT' && m.content === '已紧急终止当前会话全部活跃执行线程。'));
      assert.equal((await sessionOf(kernel, s17.id)).planStatus, 'IDLE');
      assert.equal(kernel.calls().filter(c => c.name === 'claude' && c.event === 'plan').length, p0 + 1);
      assert.equal(kernel.calls().filter(c => c.event === 'worker').length, w0);
      assert.deepEqual(await threads(kernel, s17.id), []);
    } finally {
      if (alive(pid)) killByIdentity({ pid, marker: kernel.root });
    }
  });

  it('no event seen on the socket broke the schema', () => {
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});

describe('an API supervisor whose provider never answers', () => {
  it('stop-all ends the planning call: the request is dropped, no second one is sent, and the next message is planned', { timeout: 120_000 }, async t => {
    const provider = await startFakeProvider(t, { chat: { hang: true } });
    const kernel = await startFlowKernel(t);
    const events = await kernel.ws<any>();
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) })).status, 200);
    const saved = await kernel.api<any>('POST /api/providers', { body: {
      id: 'prov_hang', name: 'hanging provider', type: 'openai-compatible', baseUrl: provider.baseUrl, apiKey: 'sk-hang',
      models: ['stub-model'], selectedModel: 'stub-model',
    } });
    assert.equal(saved.status, 200, JSON.stringify(saved.body));
    const agent = await kernel.api<any>('POST /api/custom-agents', { body: { name: 'hang-planner', displayName: '接口主控', providerId: 'prov_hang', modelId: 'stub-model' } });
    assert.equal(agent.status, 200, JSON.stringify(agent.body));
    const session = await newSession(kernel, { workspacePath: kernel.workspace, supervisorAgentId: agent.body.customAgent.id });

    const origin = await send(kernel, session.id, GOAL);
    const call = await until(() => provider.chatRequests[0], 'the planning call reaches the provider', 60_000);
    assert.equal(call.dropped, false);
    const placeholder = (await events.waitFor(
      'MESSAGE_ADDED',
      e => e.message.sessionId === session.id && e.message.type === 'SUPERVISOR_PLAN' && e.message.timestamp >= origin.timestamp,
      30_000,
    )).message;

    assert.equal((await kernel.api<any>('POST /api/sessions/{id}/stop-all', { params: { id: session.id } })).status, 200);
    await events.waitFor(
      'MESSAGE_UPDATED',
      e => e.message.id === placeholder.id && e.message.content === '规划已取消，未派发任务。',
      30_000,
    );
    await until(() => call.dropped || undefined, 'the kernel closes the planning call', 30_000);
    assert.equal((await messages(kernel, session.id)).find((m: any) => m.planPayload?.originMessageId === origin.id), undefined);
    assert.equal((await sessionOf(kernel, session.id)).planStatus, 'IDLE');
    assert.deepEqual(await threads(kernel, session.id), []);
    assert.equal(provider.chatRequests.length, 1, 'a cancelled call is not sent again');

    provider.setChat({ text: JSON.stringify({ planMarkdown: '## 方案', proposedTasks: [task('after', 'src/after.ts')] }) });
    const again = await send(kernel, session.id, GOAL);
    const card = await cardOf(kernel, session.id, again.id);
    assert.equal(card.planPayload.status, 'PENDING', JSON.stringify(card));
    assert.equal(provider.chatRequests.length, 2);
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});

describe('worker outcomes that need their own kernel', () => {
  it('worker-timeout: a timed-out worker fails as timed out, is not reworked and leaves no checkpoint', { timeout: 150_000 }, async t => {
    const k = await startFlowKernel(t);
    const ev = await k.ws<any>();
    const sid = (await k.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal(
      (await k.api<any>('PUT /api/routing-policy', {
        body: policyFor(k.workspace, { checks: false, review: false, workerTimeoutSeconds: 30 }),
      })).status,
      200,
    );

    k.setScript({
      plan: { tasks: [task('t1', 'src/t1.ts')] },
      workers: [{ match: '[执行单] t1 ', hang: true, lines: ['处理中'] }],
    });
    const runId = await approveNextPlan(k, ev, sid);
    const failed = await ev.waitFor(
      'THREAD_UPDATED',
      e => e.thread.sessionId === sid && e.thread.title === '写入 src/t1.ts' && e.thread.status === 'FAILED' && e.thread.receipt,
      90_000,
    );
    await waitForDelivery(k, sid, runId, d => d.execution !== 'working', 60_000);
    const invalidEvents = ev.invalid.map(e => e.message);

    await k.stop();
    const snap = runSnapshot(k.home, runId);

    assert.equal(failed.thread.receipt.status, 'FAILED');
    assert.equal(failed.thread.receipt.summary, '执行达到 30s 超时上限；结果未验收');
    assert.doesNotMatch(failed.thread.receipt.summary + ' ' + failed.thread.latestLine, /用户手动终止|未确认/);
    assert.equal(failed.thread.attempt, 1);
    // crates/kernel/src/orchestrator/managed.rs:24 (MAX_ATTEMPTS = 6) applied via attempt_limit in dispatch.rs:184.
    assert.equal(failed.thread.maxAttempts, 6);
    assert.equal(k.calls().filter(c => c.event === 'worker' && c.match === '[执行单] t1 ').length, 1);

    assert.ok(snap, 'run snapshot must exist');
    assert.equal(snap.phase, 'BLOCKED');
    assert.equal(snap.cancelled, undefined);
    assert.equal(snap.attempts.length, 1);
    assert.equal(typeof snap.attempts[0].exitedAt, 'number');
    assert.ok(Number.isInteger(snap.attempts[0].exitCode));
    assert.equal(snap.attempts[0].checkpoint, undefined);
    assert.equal(snap.attempts[0].receipt, 'FAILED');
    assert.deepEqual(snap.lockedAgentIds, {});

    const wc = snap.calls.filter((c: any) => c.role === 'worker');
    assert.equal(wc.length, 1);
    assert.equal(wc[0].status, 'failed');
    assert.deepEqual(invalidEvents, []);
  });

  it('worker-timeout + exit-checkpoint: a user abort ends that task only, says so, and leaves no checkpoint or recovery', { timeout: 120_000 }, async t => {
    const k = await startFlowKernel(t);
    const ev = await k.ws<any>();
    const sid = (await k.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal(
      (await k.api<any>('PUT /api/routing-policy', {
        body: policyFor(k.workspace, { checks: false, review: false }),
      })).status,
      200,
    );

    k.setScript({
      plan: { tasks: [task('t2', 'src/t2.ts')] },
      workers: [{ match: '[执行单] t2 ', hang: true, lines: ['长时间运行'] }],
    });
    const runId = await approveNextPlan(k, ev, sid);
    const running = await ev.waitFor(
      'THREAD_UPDATED',
      e => e.thread.sessionId === sid && e.thread.title === '写入 src/t2.ts' && e.thread.status === 'RUNNING',
      60_000,
    );
    await until(() => k.calls().some(c => c.event === 'hang' && c.role === 'worker'), 'worker stub hanging');

    const abortRes = await k.api<any>('POST /api/threads/{id}/intervene', {
      params: { id: running.thread.id },
      body: { action: 'abort' },
    });
    assert.equal(abortRes.status, 200);
    assert.equal(abortRes.body.thread.status, 'FAILED');

    const final = await until(
      async () => (await threads(k, sid)).find((x: any) => x.id === running.thread.id && x.receipt),
      'receipt of the aborted thread',
      60_000,
    );
    await waitForDelivery(
      k,
      sid,
      runId,
      d => d.reason === 'TASK_ENDED' && d.execution !== 'working' && d.review !== 'waiting',
      60_000,
    );
    const list = (await k.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sid } })).body as any[];
    const invalidEvents = ev.invalid.map(e => e.message);

    await k.stop();
    const snap = runSnapshot(k.home, runId);

    assert.equal(final.receipt.status, 'FAILED');
    assert.equal(final.receipt.summary, '任务已被用户手动终止');
    assert.equal(final.status, 'FAILED');
    assert.ok(Array.isArray(list));
    assert.equal(list.some((p: any) => p.runId === runId), false);

    assert.ok(snap, 'run snapshot must exist');
    // The run is not cancelled: it ended without the task, and nothing of it is merged.
    assert.equal(snap.cancelled, undefined);
    assert.deepEqual(snap.endedTasks, ['t2']);
    assert.equal(snap.phase, 'BLOCKED');
    assert.ok(snap.summary.startsWith('本轮存在未完成或未交付任务，未合入。你中止了“写入 src/t2.ts”'), snap.summary);
    assert.equal(snap.attempts.length, 1);
    assert.equal(typeof snap.attempts[0].exitedAt, 'number');
    assert.equal(snap.attempts[0].checkpoint, undefined);
    assert.deepEqual(snap.lockedAgentIds, {});

    const wc = snap.calls.filter((c: any) => c.role === 'worker');
    assert.equal(wc.length, 1);
    assert.equal(wc[0].status, 'interrupted');
    assert.deepEqual(invalidEvents, []);
  });

  it('exit-confirm: a process left in the worktree is only reported; the worktree is quarantined and rework moves to -r2', { timeout: 120_000 }, async t => {
    const k = await startFlowKernel(t);
    const ev = await k.ws<any>();
    const sid = (await k.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal(
      (await k.api<any>('PUT /api/routing-policy', {
        body: policyFor(k.workspace, { checks: false, review: false }),
      })).status,
      200,
    );

    const flagName = 'e1-release.flag';
    k.setScript({
      plan: { tasks: [task('e1', 'src/e1.ts')] },
      workers: [{
        match: '[执行单] e1 ',
        attempts: [
          { waitForFile: flagName, exit: 0, lines: ['第一轮未写入目标文件'] },
          { write: { 'src/e1.ts': 'export const e1 = 2;\n' }, exit: 0, lines: ['第二轮完成'] },
        ],
      }],
    });
    const runId = await approveNextPlan(k, ev, sid);

    const running1 = await ev.waitFor(
      'THREAD_UPDATED',
      e => e.thread.sessionId === sid && e.thread.title === '写入 src/e1.ts' && e.thread.status === 'RUNNING' && e.thread.worktreePath,
      60_000,
    );
    const firstPath = String(running1.thread.worktreePath);
    const threadId = String(running1.thread.id);
    assert.ok(existsSync(firstPath), 'attempt 1 worktree exists: ' + firstPath);

    const outsider = await spawnOutsider(firstPath, path.join(k.root, 'probes', 'e1-outsider.log'), 100);
    try {
      writeFileSync(path.join(k.root, flagName), 'go\n');

      const running2 = await ev.waitFor(
        'THREAD_UPDATED',
        e => e.thread.id === threadId && e.thread.status === 'RUNNING' && e.thread.attempt === 2 && e.thread.worktreePath,
        60_000,
      );
      const secondPath = String(running2.thread.worktreePath);
      assert.ok(secondPath.endsWith('-r2'), `expected attempt 2 worktreePath to end with -r2, got: ${secondPath}`);

      const done = await ev.waitFor(
        'THREAD_UPDATED',
        e => e.thread.id === threadId && e.thread.status === 'DONE',
        60_000,
      );
      await waitForDelivery(k, sid, runId, d => d.execution !== 'working', 60_000);

      assert.equal(isSameProcessAlive(outsider.identity), true, 'outsider must only be reported');
      assert.ok(existsSync(firstPath), 'quarantined attempt 1 directory must remain on disk');
      assert.equal(done.thread.attempt, 2);
      assert.equal(done.thread.receipt.status, 'PASSED');
      const invalidEvents = ev.invalid.map(e => e.message);

      await k.stop();

      assert.equal(isSameProcessAlive(outsider.identity), true, 'outsider must still be alive after kernel stop');
      const snap = runSnapshot(k.home, runId);
      assert.ok(snap, 'run snapshot must exist');
      assert.equal(snap.attempts.length, 2);
      assert.equal(typeof snap.attempts[0].exitedAt, 'number');
      assert.equal(typeof snap.attempts[1].exitedAt, 'number');
      assert.ok(samePath(snap.attempts[0].path, firstPath));
      assert.ok(samePath(snap.attempts[1].path, secondPath));
      assert.equal(snap.attempts[1].branch, 'agentoffice/' + threadId + '-r2');
      assert.equal(snap.attempts[0].receipt, 'NEEDS_REWORK');
      assert.equal(snap.attempts[1].receipt, 'PASSED');

      const entry = quarantineList(k.home).find(e => samePath(e.path, firstPath));
      assert.ok(entry, 'quarantine entry for attempt 1 worktree must exist');
      assert.equal(entry.kind, 'outsider');
      assert.equal(entry.reason, '清理前发现进程仍停留在工作树内');
      assert.equal(entry.branchName, 'agentoffice/' + threadId);
      // Windows occupancy probe cannot enumerate PIDs (crates/kernel/src/worktree_quarantine.rs:487, crates/contain/src/windows/occupancy.rs:36-56).
      if (process.platform === 'win32') assert.deepEqual(entry.pids, []);
      else assert.ok(entry.pids.includes(outsider.pid));

      assert.deepEqual(invalidEvents, []);
    } finally {
      await outsider.stop();
    }
  });

  it('workspace-command-consent: the command list filters by workspace; an approved set can be refused and withdrawn', { timeout: 240_000 }, async t => {
    const k = await startFlowKernel(t);
    const ev = await k.ws<any>();
    const sidA = (await k.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    const keyA = (await sessionOf(k, sidA)).workspacePath as string;

    const dirB = path.join(k.root, 'project-b');
    mkdirSync(dirB);
    writeFileSync(
      path.join(dirB, 'package.json'),
      JSON.stringify({ name: 'flow-b', private: true, scripts: { test: TEST_SCRIPT } }, null, 2) + '\n',
    );
    writeFileSync(path.join(dirB, 'README.md'), '# project-b\n');
    for (const args of [
      ['init', '-q', '-b', 'main'],
      ['config', 'user.name', 'Fixture'],
      ['config', 'user.email', 'fixture@example.invalid'],
      ['config', 'commit.gpgsign', 'false'],
      ['add', '.'],
      ['commit', '-q', '-m', 'fixture'],
    ]) {
      execFileSync('git', args, { cwd: dirB, stdio: 'ignore' });
    }

    const sB = await newSession(k, { workspacePath: dirB });
    const keyB = sB.workspacePath as string;

    assert.equal(
      (await k.api<any>('PUT /api/routing-policy', {
        body: {
          enabled: false,
          approvedVerificationChecksByWorkspace: { [keyA]: ['test'], [keyB]: ['test'] },
          cliReviewByWorkspace: { [keyA]: true, [keyB]: true },
        },
      })).status,
      200,
    );

    const workerRules: WorkerRule[] = [
      { match: '[执行单] wa ', write: { 'src/wa.ts': 'export const wa = 1;\n' } },
      { match: '[执行单] wb ', write: { 'src/wb.ts': 'export const wb = 1;\n' } },
      { match: '[执行单] wa2 ', write: { 'src/wa2.ts': 'export const wa2 = 1;\n' } },
    ];
    k.setScript({ plan: { tasks: [task('wa', 'src/wa.ts')] }, workers: workerRules });
    const runA = await approveNextPlan(k, ev, sidA);
    await waitForDelivery(k, sidA, runA, ['CHECK_PERMISSION']);

    k.setScript({ plan: { tasks: [task('wb', 'src/wb.ts')] }, workers: workerRules });
    const runB = await approveNextPlan(k, ev, sB.id);
    await waitForDelivery(k, sB.id, runB, ['CHECK_PERMISSION']);

    const list = async (key?: string): Promise<any[]> =>
      (await k.api<any>('GET /api/workspace-commands', key ? { query: { workspacePath: key } } : {})).body.requests;

    const listA = await list(keyA);
    assert.equal(listA.length, 1);
    const [a] = listA;
    assert.equal(a.workspaceKey, keyA);
    assert.equal(a.status, 'pending');
    assert.equal(a.source, 'package.json');
    assert.deepEqual(a.commands, [{ name: 'test', command: TEST_SCRIPT }]);

    const listB = await list(keyB);
    assert.equal(listB.length, 1);
    const [b] = listB;
    assert.equal(b.workspaceKey, keyB);
    assert.equal(b.status, 'pending');
    assert.notEqual(b.id, a.id);
    assert.notEqual(b.contentHash, a.contentHash);

    assert.deepEqual((await list()).map((r: any) => r.id).sort(), [a.id, b.id].sort());

    const approveRes = await k.api<any>('POST /api/workspace-commands/{id}/decision', {
      params: { id: a.id },
      body: { decision: 'approve', contentHash: a.contentHash },
    });
    assert.equal(approveRes.status, 200);
    assert.equal(approveRes.body.request.status, 'approved');
    assert.equal(typeof approveRes.body.request.decidedAt, 'number');

    const refuseRes = await k.api<any>('POST /api/workspace-commands/{id}/decision', {
      params: { id: a.id },
      body: { decision: 'refuse', contentHash: a.contentHash },
    });
    assert.equal(refuseRes.status, 200);
    assert.equal(refuseRes.body.request.status, 'refused');

    const afterRefuseA = await list(keyA);
    assert.equal(afterRefuseA.length, 1);
    assert.equal(afterRefuseA[0].status, 'refused');
    assert.equal((await list(keyB))[0].status, 'pending');

    k.setScript({ plan: { tasks: [task('wa2', 'src/wa2.ts')] }, workers: workerRules });
    const runA2 = await approveNextPlan(k, ev, sidA);
    await waitForDelivery(k, sidA, runA2, ['CHECK_PERMISSION']);

    const feedback = (await messages(k, sidA)).filter((m: any) => m.type === 'EXECUTION_FEEDBACK').at(-1);
    assert.ok(feedback, 'expected EXECUTION_FEEDBACK message after refused run');
    assert.ok(feedback.content.startsWith('候选已保留；你之前选择了不执行下面这些工作区命令，本轮没有执行，也没有合入。'));
    assert.equal((await list(keyA)).length, 1);

    const del1 = await k.api<any>('DELETE /api/workspace-commands/{id}', { params: { id: a.id } });
    assert.equal(del1.status, 200);
    assert.deepEqual(del1.body, { ok: true });
    const del2 = await k.api<any>('DELETE /api/workspace-commands/{id}', { params: { id: a.id } });
    assert.equal(del2.status, 404);
    assert.equal(del2.body.code, 'WORKSPACE_COMMANDS_NOT_FOUND');
    assert.deepEqual(await list(keyA), []);
    assert.equal((await list(keyB)).length, 1);
    assert.deepEqual(ev.invalid.map(e => e.message), []);
  });
});
