import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { policyFor, requestPlan, startFlowKernel, task, type FlowKernel } from '../src/flow.js';
import type { EventSocket } from '../src/kernel.js';

// Plan revise and cancel on a plan the scripted supervisor CLI produced, the ERROR event, and
// granting a built-in plugin permission for the session's project.

describe('plan revise, plan cancel, ERROR and plugin permissions', () => {
  let kernel: FlowKernel;
  let events: EventSocket<any>;
  let sessionId: string;
  const cleanups: Array<() => unknown> = [];
  before(async () => {
    kernel = await startFlowKernel({ after: (fn: () => unknown) => { cleanups.push(fn); } }, {
      script: { plan: { markdown: '## 第一版方案', tasks: [task('first', 'src/first.ts')] } },
    });
    events = await kernel.ws<any>();
    sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) })).status, 200);
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  let planId = '';
  let messageId = '';
  it('revise sends the feedback to the supervisor CLI and replaces the pending plan', { timeout: 90_000 }, async () => {
    const card = await requestPlan(kernel, events, sessionId);
    planId = card.message.planPayload.planId;
    messageId = card.message.id;
    kernel.setScript({ plan: { markdown: '## 第二版方案', tasks: [task('second', 'src/second.ts')] } });
    const revised = await kernel.api<any>('POST /api/sessions/{id}/plan/revise', { params: { id: sessionId }, body: { planId, messageId, feedback: '请改为写入 src/second.ts' } });
    assert.equal(revised.status, 200);
    assert.deepEqual(revised.body, { ok: true });
    const next = await events.waitFor('MESSAGE_UPDATED', e => e.message.type === 'PLAN_APPROVAL_CARD' && e.message.planPayload?.status === 'PENDING' &&
      e.message.planPayload.proposedTasks.some((t: { id: string }) => t.id === 'second'), 60_000);
    assert.equal(next.message.planPayload.revisionCount, 1);
    assert.ok(next.message.planPayload.feedbackHistory.some((f: string) => f.includes('src/second.ts')));
    assert.equal(kernel.calls().filter(c => c.event === 'plan').length, 2, 'the supervisor CLI planned twice');
    planId = next.message.planPayload.planId;
    messageId = next.message.id;
    const detail = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } });
    const pending = detail.body.session.messages.filter((m: { planPayload?: { status: string } }) => m.planPayload?.status === 'PENDING');
    assert.deepEqual(pending.map((m: { planPayload: { planId: string } }) => m.planPayload.planId), [planId], 'one pending plan, the revised one');
  });

  it('cancel closes the pending plan without dispatching anything', { timeout: 60_000 }, async () => {
    const cancelled = await kernel.api<any>('POST /api/sessions/{id}/plan/cancel', { params: { id: sessionId }, body: { planId, messageId, reason: '不需要了' } });
    assert.equal(cancelled.status, 200);
    assert.deepEqual(cancelled.body, { ok: true });
    const card = await events.waitFor('MESSAGE_UPDATED', e => e.message.planPayload?.planId === planId && e.message.planPayload.status !== 'PENDING');
    assert.equal(card.message.planPayload.status, 'CANCELLED');
    const detail = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } });
    assert.deepEqual(detail.body.session.threads, []);
    assert.ok(!kernel.calls().some(c => c.event === 'worker'), 'no worker was started');
  });

  it('an approval phrase with no pending plan is answered 201, then reported as an ERROR event', { timeout: 30_000 }, async () => {
    const sent = await kernel.api<any>('POST /api/sessions/{id}/messages', { params: { id: sessionId }, body: { content: '确认方案' } });
    assert.equal(sent.status, 201);
    const error = await events.waitFor('ERROR', e => e.sessionId === sessionId);
    assert.ok(error.message.length > 0);
  });

  it('PATCH /api/sessions/{id}/plugins grants and withdraws a built-in tool for the project', async () => {
    const catalog = await kernel.api<any>('GET /api/sessions/{id}/plugins', { params: { id: sessionId } });
    assert.equal(catalog.status, 200);
    const item = catalog.body.items.find((i: { kind: string; enabled: boolean }) => i.kind === 'mcp' && !i.enabled);
    assert.ok(item, 'the catalog lists the built-in MCP tools');
    const granted = await kernel.api<any>('PATCH /api/sessions/{id}/plugins', { params: { id: sessionId }, body: { id: item.id, enabled: true, revision: item.revision, confirmed: true } });
    assert.equal(granted.status, 200);
    assert.equal(granted.body.items.find((i: { id: string }) => i.id === item.id).enabled, true);
    const withdrawn = await kernel.api<any>('PATCH /api/sessions/{id}/plugins', { params: { id: sessionId }, body: { id: item.id, enabled: false, revision: item.revision } });
    assert.equal(withdrawn.status, 200);
    assert.equal(withdrawn.body.items.find((i: { id: string }) => i.id === item.id).enabled, false);
    const stale = await kernel.api<any>('PATCH /api/sessions/{id}/plugins', { params: { id: sessionId }, body: { id: item.id, enabled: false, revision: '0'.repeat(64) } });
    assert.equal(stale.status, 409, 'a stale revision is refused');
  });

  it('no event seen on the socket broke the schema', () => {
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});
