import assert from 'node:assert/strict';
import { writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { grantTestCommand, kernelLogTail, policyFor, startFlowKernel, task, TEST_SCRIPT, until, waitForDelivery, WORKER, type FlowKernel, type Script } from '../src/flow.js';
import { kernelFeatures } from '../src/kernel.js';
import { contents, openForWork } from './local.js';
import { approvalOff, approve, begin, detail, granted, mcpClients, planOf, REFUSED, save, send, session, workers } from './schedule.js';

// Where a turn of a scheduled task meets a gate of the user further on (docs/kernel-contract/README.md
// "Scheduled tasks"): rework, team templates and dispatch advice, a granted skill, the write-back into
// the user's folder. Each stops where a turn the user began in person stops. In every case the
// session's plan approval is switched off while the supervisor still plans (`delayMs`), so the mark on
// the message is all that holds the plan. Reassignment is in the kernel's own tests
// (scheduled_turn_tests.rs).
const skip = kernelFeatures().includes('world') ? false : 'AO_KERNEL_FEATURES does not list world';
const DELAY = 2_500;

/** A scheduled turn whose session stops asking for plan approval while it is planned: its plan waits, nobody works. */
async function waiting(kernel: FlowKernel, sessionId: string, content?: string): Promise<any> {
  const before = workers(kernel);
  const turn = await begin(kernel, sessionId, content);
  await approvalOff(kernel, sessionId);
  const card = await planOf(kernel, sessionId);
  assert.deepEqual([card.type, card.planPayload.status, card.planPayload.originMessageId], ['PLAN_APPROVAL_CARD', 'PENDING', turn.run.messageId]);
  await untouched(kernel, sessionId, card.planPayload.planId, before);
  return card;
}

/** The plan still waits, the session has no work and no member was started. */
async function untouched(kernel: FlowKernel, sessionId: string, planId: string, before: number): Promise<void> {
  const now = await detail(kernel, sessionId);
  const card = now.messages.find((m: any) => m.planPayload?.planId === planId);
  assert.deepEqual([card.planPayload.status, now.threads, workers(kernel)], ['PENDING', [], before]);
}

const policy = async (kernel: FlowKernel) =>
  assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) })).status, 200);

describe('the gates of the user in a scheduled turn', { skip }, () => {
  it('rework: sent back within the approved plan, it stops at the commands once the user has withdrawn them', { timeout: 300_000 }, async t => {
    const kernel = await startFlowKernel(t, { script: { plan: { tasks: [task('warmup', 'src/warmup.ts')] }, workers: [{ write: { 'src/warmup.ts': 'export {};\n' } }] } });
    await policy(kernel);
    await grantTestCommand(kernel, await kernel.ws<any>(), await session(kernel));
    const head = kernel.git('rev-parse', 'HEAD');
    const requests = async () =>
      (await kernel.api<any>('GET /api/workspace-commands', { query: { workspacePath: kernel.workspace } })).body.requests as any[];
    const reviews = () => kernel.calls().filter(c => c.event === 'review').length;
    kernel.setScript({
      plan: { tasks: [task('one', 'src/one.ts')], delayMs: DELAY },
      review: { verdicts: ['NEEDS_REWORK', 'PASS'] },
      workers: [{ attempts: [
        { write: { 'src/one.ts': 'export const one = 1;\n' } },
        { write: { 'src/one.ts': 'export const one = 2;\n' }, waitForFile: 'withdrawn' },
      ] }],
    });
    const sessionId = await session(kernel);
    const before = workers(kernel);
    const card = await waiting(kernel, sessionId);
    await approve(kernel, sessionId, card);
    // The second attempt is at work; it ends only after the user has withdrawn the approval.
    await until(() => kernel.calls().some(c => c.event === 'waiting-file') || undefined, 'the rework' + kernelLogTail(kernel), 120_000);
    assert.equal(reviews(), 1, 'the first attempt was reviewed with the commands the user had approved');
    const allowed = (await requests()).find(r => r.status === 'approved');
    assert.equal((await kernel.api<any>('DELETE /api/workspace-commands/{id}', { params: { id: allowed.id } })).status, 200);
    writeFileSync(path.join(kernel.root, 'withdrawn'), '');
    const receipt = await waitForDelivery(kernel, sessionId, 'run_' + card.planPayload.planId, ['CHECK_PERMISSION', 'AWAITING_MERGE', 'MERGED']);
    assert.equal(receipt.reason, 'CHECK_PERMISSION', JSON.stringify(receipt) + kernelLogTail(kernel));
    assert.deepEqual([workers(kernel) - before, reviews()], [2, 1], 'one rework, reviewed no further');
    assert.deepEqual((await requests()).map(r => [r.status, r.commands[0].command]), [['pending', TEST_SCRIPT]], 'the user is asked again');
    assert.equal(kernel.git('rev-parse', 'HEAD'), head, 'nothing was merged');
  });

  it('team templates and dispatch advice: shown for the waiting plan, taken only with the user\'s approval of what they saw', { timeout: 300_000 }, async t => {
    const kernel = await startFlowKernel(t, { script: { plan: { tasks: [task('one', 'src/one.ts')], delayMs: DELAY }, workers: [{ write: { 'src/one.ts': 'export {};\n' } }] } });
    await policy(kernel);
    const sessionId = await session(kernel);
    const card = await waiting(kernel, sessionId);
    const { planId } = card.planPayload;
    const look = async (id: string) => {
      const params = { id: sessionId, planId: id };
      const advice = await kernel.api<any>('GET /api/sessions/{id}/plan/{planId}/dispatch-preview', { params });
      const listed = await kernel.api<any>('GET /api/sessions/{id}/plan/{planId}/teams', { params });
      // The scripted member alone; the built-in templates name whoever is installed.
      const template = { schema: 'agentflagship-team-v1', name: '定时小队', mode: 'solo', members: [{ id: WORKER, roles: ['implement'] }],
        routing: 'by-role', acceptance: { independent: true, checks: listed.body.checks } };
      const shown = await kernel.api<any>('POST /api/sessions/{id}/plan/{planId}/teams', { params, body: template });
      assert.deepEqual([advice.status, listed.status, shown.status], [200, 200, 200], JSON.stringify([advice.body, listed.body, shown.body]));
      return { template, stamp: shown.body.stamp as string };
    };
    const choice = await look(planId);
    await untouched(kernel, sessionId, planId, 0);

    const answer = (plan: any, more: object) => kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId },
      body: { planId: plan.planPayload.planId, messageId: plan.id, revisionCount: plan.planPayload.revisionCount, ...more } });
    const revised = await kernel.api<any>('POST /api/sessions/{id}/plan/revise', { params: { id: sessionId }, body: { planId, messageId: card.id, feedback: '再细一点' } });
    assert.equal(revised.status, 200, JSON.stringify(revised.body));
    const next = await until(async () => (await detail(kernel, sessionId)).messages.find((m: any) => m.planPayload && m.planPayload.planId !== planId), 'the revised plan', 120_000);
    // What they saw was for the plan before: neither the template nor the advice is taken over.
    for (const [more, word] of [[{ teamChoice: choice }, /重新预览模板/],
      [{ dispatchSelection: { stamp: choice.stamp, choices: [{ taskId: 'one', action: 'decline' }] } }, /派工建议已变化/]] as const) {
      const refused = await answer(next, more);
      assert.notEqual(refused.status, 200, JSON.stringify(refused.body));
      assert.match(refused.body.error, word);
      await untouched(kernel, sessionId, next.planPayload.planId, 0);
    }
    const approved = await answer(next, { teamChoice: await look(next.planPayload.planId) });
    assert.equal(approved.status, 200, JSON.stringify(approved.body));
    await until(() => workers(kernel) > 0 || undefined, 'somebody at work', 120_000);
    const plan = (await detail(kernel, sessionId)).messages.find((m: any) => m.id === next.id).planPayload;
    assert.deepEqual([plan.status, plan.team.template.name], ['APPROVED', choice.template.name]);
  });

  it('a granted skill shapes the plan and sends nobody to work; once its grant is withdrawn the task says nothing', { timeout: 300_000 }, async t => {
    const clients = mcpClients(t);
    const kernel = await startFlowKernel(t, { script: { plan: { tasks: [task('one', 'src/one.ts')], delayMs: DELAY }, workers: [{ write: { 'src/one.ts': 'export {};\n' } }] } });
    await policy(kernel);
    const sessionId = await session(kernel);
    assert.equal((await kernel.api<any>('POST /api/skills', { body: { name: 'gate-skill', description: '闸门', content: '# 闸门技能\n先写测试。' } })).status, 200);
    const grant = async (enabled: boolean) => {
      const { items } = (await kernel.api<any>('GET /api/sessions/{id}/plugins', { params: { id: sessionId } })).body;
      const item = items.find((i: any) => i.kind === 'skill' && i.label === 'gate-skill');
      const answer = await kernel.api<any>('PATCH /api/sessions/{id}/plugins', { params: { id: sessionId }, body: { id: item.id, enabled, revision: item.revision, confirmed: true } });
      assert.equal(answer.status, 200, JSON.stringify(answer.body));
    };
    const words = '/skill:gate-skill 请在 src/one.ts 中实现功能';
    assert.equal((await save(kernel, sessionId, words)).body.reasonCode, 'skill_not_granted');
    await grant(true);
    const mcp = await granted(clients, kernel, sessionId);
    const later = await session(kernel);
    const kept = await save(kernel, later, words);
    assert.equal(kept.status, 201, JSON.stringify(kept.body));

    const card = await waiting(kernel, sessionId, words);
    assert.equal(card.planPayload.skillName, 'gate-skill');
    assert.deepEqual(await send(mcp, sessionId), REFUSED, 'the grant of a skill is no approval of a plan');
    await untouched(kernel, sessionId, card.planPayload.planId, 0);

    await grant(false);
    const { run } = (await kernel.api<any>('POST /api/schedules/{id}/run', { params: { id: kept.body.schedule.id } })).body;
    assert.deepEqual([run.status, run.reasonCode, (await detail(kernel, later)).messages.filter((m: any) => m.type === 'USER_TEXT')], ['skipped_gate', 'skill_not_granted', []]);
  });

  it('write-back: the user\'s folder stays as it is until they approve the version on the card', { timeout: 600_000 }, async t => {
    const p = await openForWork(t, { '说明.txt': '第一版\r\n' });
    const before = contents(p.folder);
    const written = { '说明.txt': '成员写的\r\n' };
    const script: Script = { plan: { tasks: [task('one', '说明.txt')], delayMs: DELAY }, review: { verdict: 'PASS' }, workers: [{ write: written }] };
    p.kernel.setScript(script);
    const sessionId = await session(p.kernel, p.folder);
    const started = workers(p.kernel);
    const card = await waiting(p.kernel, sessionId);
    const { planId, targetKind, revisionCount } = card.planPayload;
    assert.equal(targetKind, 'localFolder');
    const body = { planId, messageId: card.id };
    const unsaid = await p.kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId }, body });
    assert.notEqual(unsaid.status, 200, 'an approval that names no version');
    assert.match(unsaid.body.error, /没有说明批准的是哪一版方案/);
    await untouched(p.kernel, sessionId, planId, started);
    assert.deepEqual(contents(p.folder), before);

    const approved = await p.kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId }, body: { ...body, revisionCount } });
    assert.equal(approved.status, 200, JSON.stringify(approved.body));
    const receipt = await waitForDelivery(p.kernel, sessionId, 'run_' + planId, ['MERGED', 'AWAITING_MERGE', 'REWORK', 'INTERRUPTED', 'CHECK_PERMISSION']);
    assert.equal(receipt.reason, 'MERGED', JSON.stringify(receipt) + kernelLogTail(p.kernel));
    assert.deepEqual(contents(p.folder), { ...before, ...written });
  });
});
