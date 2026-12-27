import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { it } from 'node:test';
import { startFakeProvider } from '../src/fake-provider.js';
import { approveAsShown, GOAL, onlyMembers, policyFor, requestPlan, shownOn, startFlowKernel, task, until, waitForDelivery } from '../src/flow.js';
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

const TIERS = { enabled: true, preferFreeForWorkers: true, fallbackToCheapForWorkers: true };

// Found by the acceptance of AP1: members of one tier are in the order of what they have used, and that comes in late.
it('a yes to one order of those who take over is no yes to another one', { timeout: 180_000 }, async t => {
  const kernel = await startFlowKernel(t, {
    scriptedClis: ['opencode', 'aider'], prepare: ({ bin }) => { onlyMembers(bin, ['codex', 'opencode', 'aider']); },
    // No member is made for this role, so that the order is all there is to it.
    script: { plan: { tasks: [task('one', 'src/one.ts', { role: 'docs' })] }, workers: [{ write: { 'src/one.ts': '1\n' } }], review: { verdict: 'PASS' } },
  });
  const events = await kernel.ws<any>();
  const workspace = realpathSync.native(kernel.workspace);
  assert.equal((await kernel.api('PUT /api/routing-policy', { body: { ...policyFor(workspace, { workerConcurrency: 4 }), ...TIERS } })).status, 200);
  for (const agentId of ['codex', 'opencode', 'aider']) assert.equal((await kernel.api('PUT /api/local-relays/cli-override', { body: { agentId, modelId: 'gpt-5-mini' } })).status, 200);
  const open = async (title: string) => (await kernel.api<any>('POST /api/sessions', { body: { title, workspacePath: workspace } })).body.session.session.id as string;
  const read = async (id: string) => (await kernel.api<any>('GET /api/sessions/{id}', { params: { id } })).body.session;
  const sessionId = await open('方案');
  const { message } = await requestPlan(kernel, events, sessionId, GOAL);
  const { planId, revisionCount } = message.planPayload;
  const see = async () => (await kernel.api<any>('GET /api/sessions/{id}/plan/{planId}/card', { params: { id: sessionId, planId }, query: { messageId: message.id } })).body;
  const approve = (shown: string) => kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId }, body: { planId, messageId: message.id, revisionCount, shown } });
  const order = (card: any) => card.routes.one.map((e: any) => e.agentId) as string[];

  const first = await see();
  const [does, second] = order(first);
  assert.ok(order(first).length >= 3, `nobody could change places: ${order(first)}`);
  // The first of those who take over works for another conversation meanwhile.
  const other = await open('别的会话');
  assert.equal((await kernel.api('POST /api/sessions/{id}/messages', { params: { id: other }, body: { content: `@${second} 请阅读项目结构并给出一句结论。` } })).status, 201);
  await until(async () => String(order(await see())) !== String(order(first)), 'another order of those who take over');
  await until(async () => (await read(other)).session.planStatus !== 'EXECUTING', 'the end of the work for the other conversation');
  const now = await see();
  assert.equal(order(now)[0], does, 'who does it is the same');
  assert.notEqual(order(now)[1], second);
  assert.deepEqual([...now.routes.one].map((e: any) => JSON.stringify(e)).sort(), [...first.routes.one].map((e: any) => JSON.stringify(e)).sort(), 'the same members and models');

  const refused = await approve(first.digest);
  assert.deepEqual([refused.status, refused.body.code], [409, 'SHOWN_CHANGED'], JSON.stringify(refused.body));
  assert.match(refused.body.error, /变了（谁来做、用什么模型和后备），什么都没有做/);
  const after = await read(sessionId);
  assert.deepEqual([after.messages.find((m: any) => m.id === message.id).planPayload.status, after.threads], ['PENDING', []]);
  const taken = await approve(now.digest);
  assert.equal(taken.status, 200, JSON.stringify(taken.body));
  // The task is stored first, for nobody yet ('pending'), and given to a member after that.
  const thread = await until(async () => (await read(sessionId)).threads.find((x: any) => x.status !== 'PENDING'), 'the task given to a member');
  assert.equal(thread.agentId, does);
});

// Found by the acceptance of AP1-F: with either of the two gone, every test was still green.
it('a plan that could not be started leaves the conversation idle, and going on keeps the thinking level of the yes', { timeout: 180_000 }, async t => {
  const provider = await startFakeProvider(t, { chat: { text: '方案：无需改动。' } });
  const design = task('one', '', { role: 'design', targetFiles: [], writeScope: [], title: '给出设计结论', executionSpec: '阅读项目结构，给出一段设计结论，不改文件。' });
  const kernel = await startFlowKernel(t, { prepare: ({ bin }) => { onlyMembers(bin, ['codex']); }, script: { plan: { tasks: [design] }, review: { verdict: 'PASS' } } });
  const events = await kernel.ws<any>();
  const workspace = realpathSync.native(kernel.workspace);
  assert.equal((await kernel.api('PUT /api/routing-policy', { body: { ...policyFor(workspace), workerCliOnly: false } })).status, 200);
  // Its model goes by the thinking level: o3 for deep work, else the one it is set to.
  const made = await kernel.api<any>('POST /api/providers', { body: { name: 'P', type: 'openai-compatible', baseUrl: provider.baseUrl, apiKey: 'sk-stub-not-a-real-key', models: ['gpt-4o-mini', 'o3', 'gpt-5'], selectedModel: 'gpt-4o-mini' } });
  const member = await kernel.api<any>('POST /api/custom-agents', { body: { name: 'apix', displayName: 'API X', providerId: made.body.provider.id, modelId: 'gpt-4o-mini', roleTag: '设计' } });
  const agentId = member.body.customAgent.id as string;
  const created = await kernel.api<any>('POST /api/sessions', { body: { title: '深度', workspacePath: workspace } });
  const sessionId = created.body.session.session.id;
  const sent = await kernel.api<any>('POST /api/sessions/{id}/messages', { params: { id: sessionId }, body: { content: GOAL, thinkingMode: 'high' } });
  const { message } = await events.waitFor('MESSAGE_UPDATED', (e: any) => e.message.type === 'PLAN_APPROVAL_CARD' && e.message.planPayload?.originMessageId === sent.body.message.id, 60_000);
  const { planId, revisionCount } = message.planPayload;
  const chosen = { editedTasks: message.planPayload.proposedTasks.map((x: any) => ({ ...x, agentId, agentName: 'API X' })) };
  const card = await kernel.api<any>('GET /api/sessions/{id}/plan/{planId}/card', { params: { id: sessionId, planId }, query: { messageId: message.id, chosen: JSON.stringify(chosen) } });
  const models = (list: any[]) => list.filter(e => e.agentId === agentId).map(e => e.modelId);
  assert.equal(models(card.body.routes.one)[0], 'o3', JSON.stringify(card.body.routes));

  // Its tasks cannot be stored: nothing begins.
  const sql = (text: string) => {
    const db = new DatabaseSync(path.join(kernel.home, '.agenthub', 'history.db'), { timeout: 10_000 });
    try { db.exec(text); } finally { db.close(); }
  };
  sql("CREATE TRIGGER af_no_tasks BEFORE INSERT ON thread_nodes BEGIN SELECT RAISE(ABORT, 'no tasks'); END");
  const answer = await kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId }, body: { planId, messageId: message.id, revisionCount, ...chosen, shown: card.body.digest } });
  assert.ok(answer.status >= 400, JSON.stringify(answer.body));
  assert.match(answer.body.error, /方案没有开始，也没有派工/);
  sql('DROP TRIGGER af_no_tasks');
  const { session, threads } = (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } })).body.session;
  assert.deepEqual([session.planStatus, threads], ['IDLE', []], 'nobody works, and the conversation does not say so either');

  const asked = provider.chatRequests.length;
  const run = await until(async () => (await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId } })).body.find((x: any) => x.actions.includes('resume')), 'the run that can go on');
  assert.deepEqual([models(run.tasks[0].routes)[0], run.tasks[0].agreed ?? null], ['o3', null], 'the list the user said yes to');
  const resumed = await kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: sessionId, runId: run.runId },
    body: { action: 'resume', revision: run.revision, expectedSha: run.expectedSha, idempotencyKey: 'on', shown: run.shown } });
  assert.equal(resumed.status, 200, JSON.stringify(resumed.body));
  await until(() => provider.chatRequests.length > asked, 'the member at work');
  assert.equal(provider.chatRequests[asked].body.model, 'o3');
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
