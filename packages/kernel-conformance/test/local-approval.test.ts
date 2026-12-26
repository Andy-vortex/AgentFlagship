import assert from 'node:assert/strict';
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { approveAsShown, shownOn, GOAL, requestPlan, startFlowKernel, task } from '../src/flow.js';
import { importFolder, snapshot, type World } from './local.js';

// Approving a plan whose results go into the user's own folder.
describe('local folder projects: approval', () => {
  // The card tells the user that their folder will be changed; the chat may have scrolled it away.
  it('approves a plan only on its card and only for the version shown, never by typing', { timeout: 120_000 }, async t => {
    const kernel = await startFlowKernel(t, { script: { plan: { tasks: [task('one', 'src/one.ts')] } } });
    const made = path.join(kernel.root, '我的 资料');
    mkdirSync(made);
    const folder = realpathSync.native(made);
    writeFileSync(path.join(folder, 'a.txt'), 'a');
    const w: World = { kernel, events: await kernel.ws<any>(), folder };
    await importFolder(w);
    const before = snapshot(folder);
    const created = await kernel.api<any>('POST /api/sessions', { body: { title: '批准', workspacePath: folder } });
    const sessionId = created.body.session.session.id;
    const first = await requestPlan(kernel, w.events, sessionId, GOAL);
    const target = (plan: any) => [plan.targetKind, plan.targetName, plan.targetPath];
    assert.deepEqual(target(first.message.planPayload), ['localFolder', '我的 资料', folder]);
    // A revised plan is a card of its own, and says the same.
    const revised = await kernel.api<any>('POST /api/sessions/{id}/plan/revise', { params: { id: sessionId },
      body: { planId: first.message.planPayload.planId, messageId: first.message.id, feedback: '拆得更细一些' } });
    assert.equal(revised.status, 200, JSON.stringify(revised.body));
    const card = await w.events.waitFor('MESSAGE_UPDATED', e => e.message.type === 'PLAN_APPROVAL_CARD' &&
      e.message.planPayload?.status === 'PENDING' && e.message.planPayload.revisionCount === 1, 60_000);
    const { planId, ...shown } = card.message.planPayload as any;
    assert.deepEqual(target(shown), ['localFolder', '我的 资料', folder]);
    const plan = async () => (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } })).body.session.messages
      .find((m: any) => m.planPayload?.planId === planId).planPayload;

    w.events.clear();
    const typed = await kernel.api<any>('POST /api/sessions/{id}/messages', { params: { id: sessionId }, body: { content: '确认方案' } });
    assert.equal(typed.status, 201);
    const told = await w.events.waitFor('MESSAGE_ADDED', e => e.message.type === 'SYSTEM_EVENT' && e.message.timestamp >= typed.body.message.timestamp, 60_000);
    assert.match(told.message.content, /写回你的文件夹.*在方案卡片上/u);
    assert.deepEqual([(await plan()).status, (await plan()).runId], ['PENDING', undefined]);

    const approve = (body: Record<string, unknown>) =>
      approveAsShown(kernel, sessionId, { planId, messageId: card.message.id, ...body });
    for (const body of [{}, { revisionCount: 7 }]) {
      const refused = await approve(body);
      assert.ok(refused.status >= 400, JSON.stringify(refused.body));
      assert.equal((await plan()).status, 'PENDING');
    }
    assert.ok(!kernel.calls().some(c => c.event === 'worker'), 'a member was started');
    assert.deepEqual(snapshot(folder), before);
    const approved = await approve({ revisionCount: shown.revisionCount });
    assert.equal(approved.status, 200, JSON.stringify(approved.body));
    assert.equal((await plan()).status, 'APPROVED');
    assert.deepEqual(w.events.invalid.map(e => e.message), []);
  });

  it('still approves a plan for a Git project by typing', { timeout: 120_000 }, async t => {
    const kernel = await startFlowKernel(t, { script: { plan: { tasks: [task('one', 'src/one.ts')] } } });
    const events = await kernel.ws<any>();
    const created = await kernel.api<any>('POST /api/sessions', { body: { title: 'Git', workspacePath: kernel.workspace } });
    const sessionId = created.body.session.session.id;
    const card = await requestPlan(kernel, events, sessionId, GOAL);
    const { planId } = card.message.planPayload;
    assert.equal(card.message.planPayload.targetKind, undefined);
    await kernel.api('POST /api/sessions/{id}/messages', { params: { id: sessionId }, body: { content: '确认方案', shown: await shownOn(kernel, sessionId, planId) } });
    const approved = await events.waitFor('MESSAGE_UPDATED', e => e.message.planPayload?.planId === planId && e.message.planPayload.status === 'APPROVED', 60_000);
    assert.equal(approved.message.planPayload.runId, 'run_' + planId);
  });
});
