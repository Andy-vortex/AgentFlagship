import assert from 'node:assert/strict';
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { GOAL, requestPlan, startFlowKernel, task } from '../src/flow.js';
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
    const card = await requestPlan(kernel, w.events, sessionId, GOAL);
    const { planId, ...shown } = card.message.planPayload as any;
    assert.deepEqual([shown.targetKind, shown.targetName, shown.targetPath], ['localFolder', '我的 资料', folder]);
    const plan = async () => (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } })).body.session.messages
      .find((m: any) => m.planPayload?.planId === planId).planPayload;

    w.events.clear();
    const typed = await kernel.api<any>('POST /api/sessions/{id}/messages', { params: { id: sessionId }, body: { content: '确认方案' } });
    assert.equal(typed.status, 201);
    const told = await w.events.waitFor('MESSAGE_ADDED', e => e.message.type === 'SYSTEM_EVENT' && e.message.timestamp >= typed.body.message.timestamp, 60_000);
    assert.match(told.message.content, /写回你的文件夹.*在方案卡片上/u);
    assert.deepEqual([(await plan()).status, (await plan()).runId], ['PENDING', undefined]);

    const approve = (body: Record<string, unknown>) =>
      kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId }, body: { planId, messageId: card.message.id, ...body } });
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
    await kernel.api('POST /api/sessions/{id}/messages', { params: { id: sessionId }, body: { content: '确认方案' } });
    const approved = await events.waitFor('MESSAGE_UPDATED', e => e.message.planPayload?.planId === planId && e.message.planPayload.status === 'APPROVED', 60_000);
    assert.equal(approved.message.planPayload.runId, 'run_' + planId);
  });
});
