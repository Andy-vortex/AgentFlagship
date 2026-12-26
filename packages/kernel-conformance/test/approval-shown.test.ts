import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { it } from 'node:test';
import { approveAsShown, GOAL, policyFor, requestPlan, shownOn, startFlowKernel, task, until, waitForDelivery } from '../src/flow.js';
import { contents, deliver, importFolder, openForWork, recoveryOf } from './local.js';

// A yes counts for what the user was shown: the kernel makes a digest of it, the client brings it back.

// Found by the acceptance of PA1-B: approved with the version alone, this card let the member's result into the user's file.
it('the card of a Git project approves nothing once the folder is the user\'s own local folder project', { timeout: 180_000 }, async t => {
  const kernel = await startFlowKernel(t, { script: {
    plan: { tasks: [task('one', 'note.txt', { writeScope: ['note.txt'] })] }, review: { verdict: 'PASS' },
    workers: [{ match: 'note.txt', write: { 'note.txt': 'by the member\n' }, lines: ['已写入'] }],
  } });
  const events = await kernel.ws<any>();
  const made = path.join(kernel.root, '我的 资料');
  mkdirSync(made);
  const folder = realpathSync.native(made);
  writeFileSync(path.join(folder, 'note.txt'), 'first\n');
  for (const args of [['init', '-q'], ['add', '.'], ['commit', '-qm', 'x']]) execFileSync('git', ['-c', 'user.name=x', '-c', 'user.email=x@x', '-C', folder, ...args]);
  const created = await kernel.api<any>('POST /api/sessions', { body: { title: 'A', workspacePath: folder } });
  const sessionId = created.body.session.session.id;
  const { message } = await requestPlan(kernel, events, sessionId, GOAL);
  const { planId, revisionCount, targetKind } = message.planPayload;
  assert.equal(targetKind, undefined, 'the card says nothing about writing into a folder');
  const shown = await shownOn(kernel, sessionId, planId, message.id);
  assert.ok(shown);
  rmSync(path.join(folder, '.git'), { recursive: true, force: true, maxRetries: 5 });
  await importFolder({ kernel, events, folder });
  for (const [sent, code] of [[{}, 'SHOWN_MISSING'], [{ shown }, 'SHOWN_CHANGED']] as const) {
    const answer = await kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId }, body: { planId, messageId: message.id, revisionCount, ...sent } });
    assert.deepEqual([answer.status, answer.body.code], [409, code], JSON.stringify(answer.body));
  }
  const { session } = (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } })).body;
  assert.deepEqual([session.messages.find((m: any) => m.id === message.id).planPayload.status, session.threads], ['PENDING', []]);
  assert.ok(!kernel.calls().some(c => c.event === 'worker'), 'a member was started');
  assert.equal(readFileSync(path.join(folder, 'note.txt'), 'utf8'), 'first\n');
});

it('an approval of what a card said before is refused and starts nothing; of what it says now it is taken', { timeout: 180_000 }, async t => {
  const kernel = await startFlowKernel(t, { script: { plan: { tasks: [task('one', 'src/one.ts')] } } });
  const events = await kernel.ws<any>();
  const folder = realpathSync.native(kernel.workspace);
  const created = await kernel.api<any>('POST /api/sessions', { body: { title: '批准', workspacePath: folder } });
  const sessionId = created.body.session.session.id;
  const { message } = await requestPlan(kernel, events, sessionId, GOAL);
  const { planId, revisionCount } = message.planPayload;
  const see = async () => {
    const card = await kernel.api<any>('GET /api/sessions/{id}/plan/{planId}/card', { params: { id: sessionId, planId }, query: { messageId: message.id } });
    assert.equal(card.status, 200, JSON.stringify(card.body));
    return card.body;
  };
  const approve = (shown?: string, more: object = {}) => kernel.api<any>('POST /api/sessions/{id}/plan/approve',
    { params: { id: sessionId }, body: { planId, messageId: message.id, revisionCount, ...more, ...(shown === undefined ? {} : { shown }) } });
  const refused = async (shown: string | undefined, code: string, about: RegExp, more: object = {}) => {
    const answer = await approve(shown, more);
    assert.deepEqual([answer.status, answer.body.code], [409, code], JSON.stringify(answer.body));
    assert.match(answer.body.error, about);
    const { session } = (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } })).body;
    assert.deepEqual([session.messages.find((m: any) => m.id === message.id).planPayload.status, session.threads], ['PENDING', []]);
    assert.ok(!kernel.calls().some(c => c.event === 'worker'), 'a member was started');
  };

  const git = await see();
  assert.deepEqual([git.kind, git.project, git.limits], ['git', null, null]);
  assert.deepEqual(Object.keys(git.routes), ['one']);
  assert.ok(git.routes.one.length > 1, 'the card names nobody who takes over');
  assert.deepEqual(await see(), git, 'the same card, the same digest');
  await refused(undefined, 'SHOWN_MISSING', /没有带上/);
  await refused('', 'SHOWN_MISSING', /没有带上/);
  await refused(git.digest.slice(1), 'SHOWN_CHANGED', /变了/);

  // A choice of members that the card did not show, and one it showed that does not come.
  const editedTasks = (message.planPayload.proposedTasks as any[]).map(x => ({ ...x, agentId: 'gemini', agentName: 'gemini' }));
  const chosen = await shownOn(kernel, sessionId, planId, message.id, { editedTasks });
  assert.ok(chosen && chosen !== git.digest);
  await refused(chosen, 'SHOWN_CHANGED', /你在卡片上选的成员/);
  await refused(git.digest, 'SHOWN_CHANGED', /你在卡片上选的成员/, { editedTasks });
  const nonsense = await kernel.api<any>('GET /api/sessions/{id}/plan/{planId}/card', { params: { id: sessionId, planId }, query: { chosen: '{' } });
  assert.deepEqual([nonsense.status, nonsense.body.code], [400, 'INVALID_PLAN_REQUEST']);

  // How many members work at once is part of what the card says of cost.
  assert.equal((await kernel.api('PUT /api/routing-policy', { body: { workerConcurrency: 5 } })).status, 200);
  await refused(git.digest, 'SHOWN_CHANGED', /费用和并行/);
  const five = await see();
  assert.equal(five.cost.workerConcurrency, 5);

  // The Git project becomes the user's own folder, into which results are written: the card now says so.
  rmSync(path.join(folder, '.git'), { recursive: true, force: true, maxRetries: 5 });
  await importFolder({ kernel, events, folder });
  const before = contents(folder);
  await refused(five.digest, 'SHOWN_CHANGED', /文件夹和写回/);
  const local = await see();
  assert.deepEqual([local.kind, local.project.path], ['localFolder', folder]);
  assert.deepEqual(contents(folder), before);

  const taken = await approve(local.digest);
  assert.equal(taken.status, 200, JSON.stringify(taken.body));
  assert.equal((await approve(local.digest)).status, 200, 'pressed twice is the same yes');
  assert.equal(await shownOn(kernel, sessionId, planId), undefined, 'nothing is left to agree to');
  assert.deepEqual(events.invalid.map((e: any) => e.message), []);
});

// Found by the acceptance of AP1: the card said gpt-5-mini, gpt-5-pro was set after it was shown, and the old yes started pro.
it('only a member and a model that the card named are started', { timeout: 180_000 }, async t => {
  const kernel = await startFlowKernel(t, { script: { plan: { tasks: [task('one', 'src/one.ts')] } } });
  const events = await kernel.ws<any>();
  const workspace = realpathSync.native(kernel.workspace);
  assert.equal((await kernel.api('PUT /api/routing-policy', { body: policyFor(workspace) })).status, 200);
  const created = await kernel.api<any>('POST /api/sessions', { body: { title: '模型', workspacePath: workspace } });
  const sessionId = created.body.session.session.id;
  const { message } = await requestPlan(kernel, events, sessionId, GOAL);
  const { planId, revisionCount } = message.planPayload;
  const see = async () => (await kernel.api<any>('GET /api/sessions/{id}/plan/{planId}/card', { params: { id: sessionId, planId }, query: { messageId: message.id } })).body;
  const approve = (shown: string) => kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId }, body: { planId, messageId: message.id, revisionCount, shown } });
  const set = async (agentId: string, modelId: string) => assert.equal((await kernel.api('PUT /api/local-relays/cli-override', { body: { agentId, modelId } })).status, 200);

  const first = (await see()).routes.one[0].agentId as string;
  await set(first, 'gpt-5-mini');
  const cheap = await see();
  assert.deepEqual(cheap.routes.one.filter((e: any) => e.agentId === first).map((e: any) => [e.modelId, e.tier]), [['gpt-5-mini', 'cheap']]);
  await set(first, 'gpt-5-pro');
  const refused = await approve(cheap.digest);
  assert.deepEqual([refused.status, refused.body.code], [409, 'SHOWN_CHANGED'], JSON.stringify(refused.body));
  assert.ok(!kernel.calls().some(c => c.event === 'worker'), 'a member was started');

  await set(first, 'gpt-5-mini');
  const now = await see();
  assert.deepEqual(now.routes, cheap.routes);
  assert.equal((await approve(now.digest)).status, 200);
  const started = await until(() => kernel.calls().find(c => c.event === 'worker'), 'a member at work');
  const named = now.routes.one.find((e: any) => e.agentId === started.name);
  assert.ok(named, `${started.name} was not on the card: ${JSON.stringify(now.routes.one)}`);
  assert.equal(started.model, named.modelId ?? null, 'the command line names another model than the card');
});

it('typing 确认方案 approves nothing without what the card showed', { timeout: 120_000 }, async t => {
  const kernel = await startFlowKernel(t, { script: { plan: { tasks: [task('one', 'src/one.ts')] } } });
  const events = await kernel.ws<any>();
  const created = await kernel.api<any>('POST /api/sessions', { body: { title: 'Git', workspacePath: kernel.workspace } });
  const sessionId = created.body.session.session.id;
  const { message } = await requestPlan(kernel, events, sessionId, GOAL);
  const type = (more: object) => kernel.api<any>('POST /api/sessions/{id}/messages', { params: { id: sessionId }, body: { content: '确认方案', ...more } });
  for (const [more, about] of [[{}, /在卡片上看过说明/], [{ shown: 'x' }, /变了/]] as const) {
    events.clear();
    assert.equal((await type(more)).status, 201);
    const error = await events.waitFor('ERROR', e => e.sessionId === sessionId);
    assert.match(error.message, about);
    const { session } = (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } })).body;
    assert.equal(session.messages.find((m: any) => m.id === message.id).planPayload.status, 'PENDING');
  }
  const taken = await approveAsShown(kernel, sessionId, { planId: message.planPayload.planId, messageId: message.id });
  assert.equal(taken.status, 200, JSON.stringify(taken.body));
});

it('a result is written into the user\'s folder only for what the recovery list showed', { timeout: 600_000 }, async t => {
  const p = await openForWork(t, { '说明.txt': '第一版\n' });
  assert.equal((await p.kernel.api('PUT /api/routing-policy', { body: policyFor(p.folder) })).status, 200);
  const run = await deliver(p, { '说明.txt': '成员写的\n' }, async () => { writeFileSync(path.join(p.folder, '说明.txt'), '用户写的\n'); });
  await waitForDelivery(p.kernel, p.sessionId, run, ['AWAITING_MERGE', 'TARGET_CHANGED']);
  const seen = await recoveryOf(p, run);
  const click = (shown?: string) => p.kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: p.sessionId, runId: run },
    body: { action: 'overwrite', revision: seen.revision, expectedSha: seen.expectedSha, idempotencyKey: 'k' + (shown ?? ''), ...(shown ? { shown } : {}) } });
  const other = seen.shown.split('-').with(1, '0'.repeat(32)).join('-');
  for (const [shown, code] of [[undefined, 'SHOWN_MISSING'], [other, 'SHOWN_CHANGED']] as const) {
    const refused = await click(shown);
    assert.deepEqual([refused.status, refused.body.code], [409, code], JSON.stringify(refused.body));
    assert.equal(contents(p.folder)['说明.txt'], '用户写的\n');
    assert.deepEqual(await recoveryOf(p, run), seen, 'a refused click left something behind');
  }
  const taken = await click(seen.shown);
  assert.equal(taken.status, 200, JSON.stringify(taken.body));
  assert.equal(contents(p.folder)['说明.txt'], '成员写的\n');
});
