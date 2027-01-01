import assert from 'node:assert/strict';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import {
  approveAsShown,
  kernelLogTail, policyFor, requestPlan, startFlowKernel, task, until, waitForDelivery, WORKER, WORKING_REASONS,
  type FlowKernel, type Script,
} from '../src/flow.js';
import type { EventSocket } from '../src/kernel.js';

// A whole supervised run through HTTP and WebSocket only: plan, teams, dispatch preview, approval,
// two dependent worker threads, the workspace-command consent gate, review, merge and delivery check.
// The supervisor and the workers are the scripted stub (stubs/scripted-cli.mjs).

const tasks = [
  task('core', 'src/core.ts', { acceptanceCriteria: ['src/core.ts 导出 core 常量'] }),
  task('docs', 'docs/core.md', { role: 'docs', dependsOn: ['core'], acceptanceCriteria: ['docs/core.md 说明 core'] }),
];
const script: Script = {
  plan: { markdown: '## 方案\n\n先实现 core，再写文档。', tasks },
  workers: [
    { match: '[执行单] core ', write: { 'src/core.ts': 'export const core = 1;\n' }, lines: ['正在写入 src/core.ts', '已写入 src/core.ts'] },
    { match: '[执行单] docs ', write: { 'docs/core.md': '# core\n\ncore 等于 1。\n' }, lines: ['正在写入 docs/core.md', '已写入 docs/core.md'] },
  ],
};

describe('supervised run: plan → dispatch → workers → consent gate → review → merge', () => {
  let kernel: FlowKernel;
  let events: EventSocket<any>;
  let sessionId: string;
  const cleanups: Array<() => unknown> = [];
  before(async () => {
    kernel = await startFlowKernel({ after: (fn: () => unknown) => { cleanups.push(fn); } }, { script });
    events = await kernel.ws<any>();
    sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    const policy = await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) });
    assert.equal(policy.status, 200);
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  let firstRun = '';
  let planCard: any;
  it('a goal makes the supervisor CLI stream a plan: MESSAGE_ADDED, MESSAGE_STREAM_DELTA, PTY_DATA, MESSAGE_UPDATED', { timeout: 90_000 }, async () => {
    const card: any = planCard = await requestPlan(kernel, events, sessionId);
    const placeholder = await events.waitFor('MESSAGE_ADDED', e => e.message.type === 'SUPERVISOR_PLAN' && e.message.id === card.message.id);
    assert.equal(placeholder.message.streaming, true);
    const delta = await events.waitFor('MESSAGE_STREAM_DELTA', e => e.messageId === card.message.id);
    assert.equal(delta.sessionId, sessionId);
    assert.ok(delta.delta.length > 0);
    await events.waitFor('PTY_DATA', e => e.sessionId === sessionId && e.data.includes('先实现 core'));
    const plan = card.message.planPayload;
    assert.equal(plan.status, 'PENDING');
    assert.deepEqual(plan.proposedTasks.map((t: { id: string }) => t.id), ['core', 'docs']);
    assert.equal(plan.planningInfo.source, 'cli');
    await events.waitFor('SESSION_UPDATED', e => e.session.id === sessionId && e.session.planStatus === 'AWAITING_PLAN_APPROVAL');
    const calls = kernel.calls().filter(c => c.event === 'plan');
    assert.equal(calls.length, 1, 'the supervisor CLI was asked once for a plan');
  });

  it('teams and dispatch preview answer for the pending plan; a team template is previewed', async () => {
    const planId = planCard.message.planPayload.planId;
    const teams = await kernel.api<any>('GET /api/sessions/{id}/plan/{planId}/teams', { params: { id: sessionId, planId } });
    assert.equal(teams.status, 200);
    assert.ok(teams.body.builtins.length > 0);
    const template = { schema: 'agentflagship-team-v1', name: '契约小队', mode: 'solo', members: [{ id: WORKER, roles: ['implement', 'docs'] }],
      routing: 'by-role', acceptance: { independent: true, checks: ['test'] } };
    const preview = await kernel.api<any>('POST /api/sessions/{id}/plan/{planId}/teams', { params: { id: sessionId, planId }, body: template });
    assert.equal(preview.status, 200, JSON.stringify(preview.body));
    const dispatch = await kernel.api<any>('GET /api/sessions/{id}/plan/{planId}/dispatch-preview', { params: { id: sessionId, planId } });
    assert.equal(dispatch.status, 200);
    assert.deepEqual(dispatch.body.hints.map((h: { taskId: string }) => h.taskId).sort(), ['core', 'docs']);
  });

  it('approve dispatches both tasks; the second waits for the first and is handed over (THREAD_HANDOFF)', { timeout: 120_000 }, async () => {
    const card = planCard;
    const planId = card.message.planPayload.planId;
    firstRun = 'run_' + planId;
    const approved = await approveAsShown(kernel, sessionId, { planId, messageId: card.message.id });
    assert.equal(approved.status, 200);
    const running = await events.waitFor('THREAD_UPDATED', e => e.thread.sessionId === sessionId && e.thread.status === 'RUNNING' && e.thread.agentId === WORKER, 60_000);
    await events.waitFor('PTY_DATA', e => e.threadId === running.thread.id && e.data.includes('正在写入'), 60_000);
    const handoff = await events.waitFor('THREAD_HANDOFF', e => e.runId === firstRun, 60_000);
    assert.equal(handoff.sessionId, sessionId);
    assert.notEqual(handoff.fromThreadId, handoff.toThreadId);
    const done = await until(() => {
      const ids = new Set(events.events.filter(e => e.type === 'THREAD_UPDATED' && e.thread.status === 'DONE').map(e => e.thread.id));
      return ids.has(handoff.fromThreadId) && ids.has(handoff.toThreadId);
    }, 'both threads DONE', 90_000);
    assert.ok(done);
  });

  it('the review stops before running package.json commands nobody approved, and lists them', { timeout: 90_000 }, async () => {
    const feedback = await events.waitFor('MESSAGE_ADDED', e => e.message.type === 'EXECUTION_FEEDBACK' && e.message.sessionId === sessionId, 90_000);
    assert.match(feedback.message.content, /node -e "process\.exit\(0\)"/);
    assert.ok(!events.events.some(e => e.type === 'BATCH_REVIEW_UPDATED' && e.runId === firstRun), 'no review started');
    assert.ok(!kernel.calls().some(c => c.event === 'review'), 'the supervisor was not asked to review');
    const commands = await kernel.api<any>('GET /api/workspace-commands', { query: { workspacePath: kernel.workspace } });
    assert.equal(commands.status, 200);
    const pending = (commands.body.requests ?? []).filter((r: { status: string }) => r.status === 'pending');
    assert.equal(pending.length, 1);
    assert.deepEqual(pending[0].commands, [{ name: 'test', command: 'node -e "process.exit(0)"' }]);
    const deliveries = await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId }, headers: { 'X-Delivery-View': '1' } });
    const receipt = deliveries.body.deliveries.find((d: { runId: string }) => d.runId === firstRun);
    assert.equal(receipt.reason, 'CHECK_PERMISSION');
    assert.equal(receipt.integration, 'none');
    assert.equal(kernel.git('rev-list', '--count', 'main'), '1', 'nothing was merged');
    const decided = await kernel.api<any>('POST /api/workspace-commands/{id}/decision', {
      params: { id: pending[0].id }, body: { decision: 'approve', contentHash: pending[0].contentHash } });
    assert.equal(decided.status, 200);
    assert.equal(decided.body.request?.status, 'approved');
  });

  let secondRun = '';
  it('after approval the next run executes the check, the supervisor reviews (BATCH_REVIEW_UPDATED) and the result is merged', { timeout: 150_000 }, async () => {
    const card = await requestPlan(kernel, events, sessionId);
    const planId = card.message.planPayload.planId;
    secondRun = 'run_' + planId;
    const approved = await approveAsShown(kernel, sessionId, { planId, messageId: card.message.id });
    assert.equal(approved.status, 200);
    await events.waitFor('BATCH_REVIEW_UPDATED', e => e.runId === secondRun && e.status === 'REVIEWING', 120_000);
    const passed = await events.waitFor('BATCH_REVIEW_UPDATED', e => e.runId === secondRun && e.status !== 'REVIEWING', 60_000);
    assert.equal(passed.status, 'PASSED', passed.reason + kernelLogTail(kernel));
    const feedback = await events.waitFor('MESSAGE_ADDED', e => e.message.type === 'EXECUTION_FEEDBACK' && e.message.content.includes('`test`：通过'), 60_000);
    assert.equal(feedback.message.senderId, 'claude');
    const review = kernel.calls().find(c => c.event === 'review');
    assert.match(String(review?.candidateSha), /^[0-9a-f]{40}$/);
    assert.ok(existsSync(path.join(kernel.workspace, 'src', 'core.ts')), 'merged into the workspace');
    // The work tree follows the user's own line-ending settings (Git for Windows checks out CRLF by
    // default); the merged commit itself holds the worker's text exactly, LF included.
    assert.equal(readFileSync(path.join(kernel.workspace, 'docs', 'core.md'), 'utf8').replace(/\r\n/g, '\n'), '# core\n\ncore 等于 1。\n');
    assert.equal(kernel.git('show', 'HEAD:docs/core.md'), '# core\n\ncore 等于 1。');
    assert.match(kernel.git('ls-files', '--eol', 'docs/core.md'), /^i\/lf\s/, 'the merged blob keeps LF line endings');
  });

  it('final state is readable through the session routes; the delivery check of a merged run is idempotent', { timeout: 60_000 }, async () => {
    const deliveries = await until(async () => {
      const view = await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId }, headers: { 'X-Delivery-View': '1' } });
      const receipt = view.body.deliveries.find((d: { runId: string; reason: string }) => d.runId === secondRun && d.reason === 'MERGED');
      return receipt;
    }, 'merged delivery receipt');
    assert.equal(deliveries.integration, 'merged');
    assert.equal(deliveries.review, 'passed');
    assert.deepEqual(deliveries.verified, ['test']);
    // The receipt says merged from the moment that is stored; the run is over a little later, and the insights count it then.
    await until(async () => (await kernel.api<any>('GET /api/sessions/{id}/project-insights', { params: { id: sessionId } }))
      .body.excluded.unfinished === 0, 'the merged run is over');
    const check = await kernel.api<any>('POST /api/sessions/{id}/deliveries/{runId}/check', {
      params: { id: sessionId, runId: secondRun }, body: { revision: deliveries.revision, candidate: deliveries.candidate } });
    assert.equal(check.status, 200);
    assert.deepEqual(check.body, { ok: true, duplicate: true });
    const stale = await kernel.api<any>('POST /api/sessions/{id}/deliveries/{runId}/check', {
      params: { id: sessionId, runId: secondRun }, body: { revision: deliveries.revision, candidate: '0'.repeat(40) } });
    assert.equal(stale.status, 409);

    const detail = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } });
    assert.equal(detail.status, 200);
    const threads = detail.body.session.threads as Array<{ status: string; title: string }>;
    assert.equal(threads.filter(t => t.status === 'DONE').length, 4, 'two threads per run');
    const cards = (detail.body.session.messages as Array<{ type: string; planPayload?: { status: string } }>).filter(m => m.type === 'PLAN_APPROVAL_CARD');
    assert.deepEqual(cards.map(c => c.planPayload?.status), ['APPROVED', 'APPROVED']);
    const timeline = await kernel.api<any>('GET /api/sessions/{id}/timeline', { params: { id: sessionId } });
    assert.equal(timeline.status, 200);
    const pending = await kernel.api<any>('GET /api/deliveries/pending');
    assert.equal(pending.status, 200);
  });

  it('a Claude CLI review grant revoked while the run works: no review starts, the run is blocked REVIEW_UNAVAILABLE and nothing merges', { timeout: 150_000 }, async () => {
    const flag = 'tq2-revoke.flag';
    const head = kernel.git('rev-parse', 'main');
    const reviews = kernel.calls().filter(c => c.event === 'review').length;
    kernel.setScript({
      plan: { markdown: '## 撤销复核授权', tasks: [task('revoke', 'src/revoke.ts')] },
      workers: [{ match: '[执行单] revoke ', write: { 'src/revoke.ts': 'export const revoke = 1;\n' }, waitForFile: flag, exit: 0 }],
    });
    let released = false;
    const release = () => {
      if (released) return;
      released = true;
      writeFileSync(path.join(kernel.root, flag), 'go\n');
    };
    try {
      const card = await requestPlan(kernel, events, sessionId);
      const planId = card.message.planPayload.planId;
      const runId = 'run_' + planId;
      const approved = await approveAsShown(kernel, sessionId, { planId, messageId: card.message.id });
      assert.equal(approved.status, 200);
      await events.waitFor(
        'THREAD_UPDATED',
        e => e.thread.sessionId === sessionId && e.thread.title === '写入 src/revoke.ts' && e.thread.status === 'RUNNING',
        60_000,
      );
      const revoked = await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace, { review: false }) });
      assert.equal(revoked.status, 200);
      release();
      const receipt = await waitForDelivery(kernel, sessionId, runId, d => !WORKING_REASONS.includes(d.reason), 120_000);
      assert.equal(receipt.reason, 'REVIEW_UNAVAILABLE', JSON.stringify(receipt) + kernelLogTail(kernel));
      assert.equal(receipt.integration, 'none');
      assert.equal(receipt.review, 'blocked');
      assert.equal(kernel.calls().filter(c => c.event === 'review').length, reviews, 'the supervisor was not asked to review');
      assert.ok(!events.events.some(e => e.type === 'BATCH_REVIEW_UPDATED' && e.runId === runId), 'no review started');
      assert.equal(kernel.git('rev-parse', 'main'), head, 'nothing was merged');
      assert.ok(!existsSync(path.join(kernel.workspace, 'src', 'revoke.ts')));
    } finally {
      release();
      const restored = await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) });
      assert.equal(restored.status, 200);
      kernel.setScript(script);
    }
  });

  it('a Claude CLI review grant absent at approval and enabled while the run works: still no review starts, blocked REVIEW_UNAVAILABLE and nothing merges', { timeout: 150_000 }, async () => {
    const flag = 'tq2-grant-later.flag';
    const head = kernel.git('rev-parse', 'main');
    const reviews = kernel.calls().filter(c => c.event === 'review').length;
    kernel.setScript({
      plan: { markdown: '## 运行中途才开复核授权', tasks: [task('grant-later', 'src/grant-later.ts')] },
      workers: [{ match: '[执行单] grant-later ', write: { 'src/grant-later.ts': 'export const grantLater = 1;\n' }, waitForFile: flag, exit: 0 }],
    });
    let released = false;
    const release = () => {
      if (released) return;
      released = true;
      writeFileSync(path.join(kernel.root, flag), 'go\n');
    };
    try {
      const disabled = await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace, { review: false }) });
      assert.equal(disabled.status, 200);
      const card = await requestPlan(kernel, events, sessionId);
      const planId = card.message.planPayload.planId;
      const runId = 'run_' + planId;
      const approved = await approveAsShown(kernel, sessionId, { planId, messageId: card.message.id });
      assert.equal(approved.status, 200, JSON.stringify(approved.body));
      await events.waitFor(
        'THREAD_UPDATED',
        e => e.thread.sessionId === sessionId && e.thread.title === '写入 src/grant-later.ts' && e.thread.status === 'RUNNING',
        60_000,
      );
      const enabled = await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) });
      assert.equal(enabled.status, 200);
      release();
      const receipt = await waitForDelivery(kernel, sessionId, runId, d => !WORKING_REASONS.includes(d.reason), 120_000);
      assert.equal(receipt.reason, 'REVIEW_UNAVAILABLE', JSON.stringify(receipt) + kernelLogTail(kernel));
      assert.equal(receipt.integration, 'none');
      assert.equal(receipt.review, 'blocked');
      assert.equal(kernel.calls().filter(c => c.event === 'review').length, reviews, 'the supervisor was not asked to review');
      assert.ok(!events.events.some(e => e.type === 'BATCH_REVIEW_UPDATED' && e.runId === runId), 'no review started');
      assert.equal(kernel.git('rev-parse', 'main'), head, 'nothing was merged');
      assert.ok(!existsSync(path.join(kernel.workspace, 'src', 'grant-later.ts')));
    } finally {
      release();
      const restored = await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) });
      assert.equal(restored.status, 200);
      kernel.setScript(script);
    }
  });

  it('DELETE /api/workspace-commands/{id}: a decided record can be removed, and is gone afterwards', async () => {
    const before = await kernel.api<any>('GET /api/workspace-commands', { query: { workspacePath: kernel.workspace } });
    const approved = (before.body.requests ?? []).filter((r: { status: string }) => r.status === 'approved');
    assert.equal(approved.length, 1);
    const removed = await kernel.api<any>('DELETE /api/workspace-commands/{id}', { params: { id: approved[0].id } });
    assert.equal(removed.status, 200);
    const after = await kernel.api<any>('GET /api/workspace-commands', { query: { workspacePath: kernel.workspace } });
    assert.deepEqual((after.body.requests ?? []).filter((r: { id: string }) => r.id === approved[0].id), []);
    const again = await kernel.api<any>('DELETE /api/workspace-commands/{id}', { params: { id: approved[0].id } });
    assert.equal(again.status, 404);
  });

  it('no event seen on the socket broke the schema', () => {
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});
