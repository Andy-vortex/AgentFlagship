import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { it, type TestContext } from 'node:test';
import { startFakeProvider } from '../src/fake-provider.js';
import { approveAsShown, GOAL, onlyMembers, policyFor, requestPlan, shownOn, startFlowKernel, task, until, waitForDelivery, type PlanTask } from '../src/flow.js';
import { contents, deliver, importFolder, openForWork, recoveryOf } from './local.js';

// A yes counts for what the user was shown: the kernel makes a digest of it, the client brings it back.

// Found by the acceptance of PA1-B: approved with the version alone, this card let the member's result into the user's file.
it('the card of a Git project approves nothing once the folder is the user\'s own local folder project', { timeout: 180_000 }, async t => {
  const kernel = await startFlowKernel(t, { prepare: ({ bin }) => { onlyMembers(bin, ['codex']); }, script: {
    plan: { tasks: [task('one', 'note.txt', { writeScope: ['note.txt'] })], delayMs: 0 }, review: { verdict: 'PASS' },
    workers: [{ match: 'note.txt', write: { 'note.txt': 'by the member\n' }, lines: ['已写入'], lineDelayMs: 0 }],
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
  const kernel = await startFlowKernel(t, { script: { plan: { tasks: [task('one', 'src/one.ts')], delayMs: 0 } } });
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
  const kernel = await startFlowKernel(t, { script: { plan: { tasks: [task('one', 'src/one.ts')], delayMs: 0 }, workers: [{ lines: ['已写入'], lineDelayMs: 0 }] } });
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
    script: {
      plan: { tasks: [task('one', 'src/one.ts', { role: 'docs' })], delayMs: 0 },
      workers: [{ match: '写入 src/one.ts', write: { 'src/one.ts': '1\n' }, lines: ['已写入'], lineDelayMs: 0 }, { lines: ['已阅读'], lineDelayMs: 0 }],
      review: { verdict: 'PASS' },
    },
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

/** A project whose member `API X` has a model that goes by the thinking level: o3 for deep work, else the one it is set to. */
async function deepWork(t: TestContext, tasks: PlanTask[], requirePlanApproval: boolean) {
  const provider = await startFakeProvider(t, { chat: { text: '方案：无需改动。' } });
  const kernel = await startFlowKernel(t, { prepare: ({ bin }) => { onlyMembers(bin, ['codex']); }, script: { plan: { tasks, delayMs: 0 }, review: { verdict: 'PASS' } } });
  const events = await kernel.ws<any>();
  const workspace = realpathSync.native(kernel.workspace);
  assert.equal((await kernel.api('PUT /api/routing-policy', { body: { ...policyFor(workspace), workerCliOnly: false } })).status, 200);
  const made = await kernel.api<any>('POST /api/providers', { body: { name: 'P', type: 'openai-compatible', baseUrl: provider.baseUrl, apiKey: 'sk-stub-not-a-real-key', models: ['gpt-4o-mini', 'o3', 'gpt-5'], selectedModel: 'gpt-4o-mini' } });
  const member = await kernel.api<any>('POST /api/custom-agents', { body: { name: 'apix', displayName: 'API X', providerId: made.body.provider.id, modelId: 'gpt-4o-mini', roleTag: '设计' } });
  const agentId = member.body.customAgent.id as string;
  const created = await kernel.api<any>('POST /api/sessions', { body: { title: '深度', workspacePath: workspace, requirePlanApproval } });
  const sessionId = created.body.session.session.id as string;
  const sql = <T>(work: (db: DatabaseSync) => T): T => {
    const db = new DatabaseSync(path.join(kernel.home, '.agenthub', 'history.db'), { timeout: 10_000 });
    try { return work(db); } finally { db.close(); }
  };
  return {
    kernel, events, provider, agentId, sessionId, sql,
    ask: () => kernel.api<any>('POST /api/sessions/{id}/messages', { params: { id: sessionId }, body: { content: GOAL, thinkingMode: 'high' } }),
    read: async () => (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } })).body.session,
    recoveries: async () => (await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId } })).body as any[],
    models: (list: any[]) => list.filter(e => e.agentId === agentId).map(e => e.modelId),
    /** The models the service was asked for since `from`. */
    asked: (from = 0) => provider.chatRequests.slice(from).map(r => r.body.model),
    /** Whom the members' list shows at work. */
    busy: async () => ((await kernel.api<any>('GET /api/agents')).body.agents as any[])
      .filter(a => ['DISPATCHING', 'RUNNING', 'REWORKING', 'REVIEWING', 'EXECUTING'].includes(a.status)).map(a => [a.id, a.status]),
  };
}

const talk = (id: string, dependsOn: string[] = []) => task(id, '', { dependsOn, role: 'design', targetFiles: [], writeScope: [], title: '给出设计结论 ' + id, executionSpec: '阅读项目结构，给出一段设计结论，不改文件。' });

// Found by the acceptance of AP1-F: with either of the two gone, every test was still green. Nobody works, and nothing
// says so either; and who may work, with which model, is what the user said yes to with their thinking level.
it('a card whose plan could not be started waits again, says why, and its next yes keeps the thinking level', { timeout: 180_000 }, async t => {
  const w = await deepWork(t, [talk('one')], true);
  const { kernel, sessionId, agentId } = w;
  const sent = await w.ask();
  const { message } = await w.events.waitFor('MESSAGE_UPDATED', (e: any) => e.message.type === 'PLAN_APPROVAL_CARD' && e.message.planPayload?.originMessageId === sent.body.message.id, 60_000);
  const { planId, revisionCount } = message.planPayload;
  const runId = 'run_' + planId;
  const chosen = { editedTasks: message.planPayload.proposedTasks.map((x: any) => ({ ...x, agentId, agentName: 'API X' })) };
  const see = async () => (await kernel.api<any>('GET /api/sessions/{id}/plan/{planId}/card', { params: { id: sessionId, planId }, query: { messageId: message.id, chosen: JSON.stringify(chosen) } })).body;
  const approve = (shown: string) => kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId }, body: { planId, messageId: message.id, revisionCount, ...chosen, shown } });
  const card = async () => (await w.read()).messages.find((m: any) => m.id === message.id).planPayload;
  const first = await see();
  assert.equal(w.models(first.routes.one)[0], 'o3', JSON.stringify(first.routes));

  // Its tasks cannot be stored: nothing begins.
  w.sql(db => db.exec("CREATE TRIGGER af_no_tasks BEFORE INSERT ON thread_nodes BEGIN SELECT RAISE(ABORT, 'no tasks'); END"));
  const answer = await approve(first.digest);
  assert.ok(answer.status >= 400, JSON.stringify(answer.body));
  assert.match(answer.body.error, /^保存任务时出错。这一轮没有开始，这次批准没有用掉，方案回到了待批准。项目现在在分支 main（提交 [0-9a-f]{7}）。请看过之后在方案卡片上重新批准。$/);
  w.sql(db => db.exec('DROP TRIGGER af_no_tasks'));

  // Nobody works, and neither the conversation nor its tasks, its card or its members say so.
  const untouched = async (what: string) => {
    const { session, threads } = await w.read();
    assert.deepEqual([session.planStatus, threads], ['AWAITING_PLAN_APPROVAL', []], what);
    const now = await card();
    assert.deepEqual([now.status, now.runId, now.notBegun?.why], ['PENDING', undefined, '保存任务时出错。'], what);
    assert.deepEqual(await w.busy(), [], what);
    // One way to start it: the list has no second one.
    assert.deepEqual(await w.recoveries(), [], what);
    assert.deepEqual(w.asked(), [], `${what}: a member was started`);
  };
  await untouched('after the failure');

  // The same members and models as at first. The card tells something new, so the first yes is none any more.
  const now = await see();
  assert.deepEqual(now.routes, first.routes, 'the list the user said yes to');
  assert.notEqual(now.digest, first.digest);
  const old = await approve(first.digest);
  assert.deepEqual([old.status, old.body.code], [409, 'SHOWN_CHANGED'], JSON.stringify(old.body));
  assert.match(old.body.error, /变了（方案和派给谁），什么都没有做/);
  await untouched('after the old yes');

  // "Go on" for the run that never began, by somebody who has what its record says, before the next yes and with it.
  const record = () => w.sql(db => JSON.parse(String(db.prepare('SELECT value_json FROM app_settings WHERE key = ?').get('orchestration_run:' + runId)!.value_json)));
  const stored = record();
  let key = 0;
  const goOn = () => kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: sessionId, runId },
    body: { action: 'resume', revision: stored.revision, expectedSha: stored.originalSha ?? '', idempotencyKey: 'on' + key++, shown: first.digest } });
  for (let i = 0; i < 20; i++) assert.equal((await goOn()).status, 409);
  await untouched('after going on behind the list');
  const [yes, ...others] = await Promise.all([approve(now.digest), ...Array.from({ length: 20 }, goOn)]);
  assert.equal(yes.status, 200, JSON.stringify(yes.body));
  assert.deepEqual([...new Set(others.map(o => o.status))], [409]);
  assert.equal(w.models(record().routes.one)[0], 'o3', 'the run goes by the list of the yes');

  await until(() => w.asked().length > 0 || undefined, 'the member at work');
  await until(async () => ['DONE', 'FAILED'].includes((await w.read()).threads[0]?.status) || undefined, 'the end of the task');
  assert.deepEqual(w.asked(), ['o3'], 'one member, once, with the model of the yes');
  const { threads } = await w.read();
  assert.deepEqual(threads.map((x: any) => [x.agentId, x.status]), [[agentId, 'DONE']]);
  const after = await card();
  assert.deepEqual([after.status, after.runId, after.notBegun], ['APPROVED', runId, undefined]);
  assert.deepEqual(w.events.invalid.map((e: any) => e.message), []);
});

// The same without a card, in a conversation that asks for no approval: there is nothing to say yes to again, so the way
// back is the recovery list, and it is the only one. Here the first of two tasks is stored and the second is not.
it('a plan without a card that could not be started leaves the conversation idle, and going on keeps the thinking level', { timeout: 180_000 }, async t => {
  // One after the other: at the same time the second would go to another member, for the first one is busy.
  const w = await deepWork(t, [talk('one'), talk('two', ['one'])], false);
  const { kernel, sessionId, agentId } = w;
  w.sql(db => db.exec("CREATE TRIGGER af_one_task BEFORE INSERT ON thread_nodes WHEN (SELECT count(*) FROM thread_nodes) > 0 BEGIN SELECT RAISE(ABORT, 'no tasks'); END"));
  assert.equal((await w.ask()).status, 201);
  const told = await w.events.waitFor('ERROR', (e: any) => e.sessionId === sessionId, 60_000);
  assert.match(told.message, /方案没有开始，也没有派工：保存任务时出错。可以在恢复区点“继续剩余任务”接着做，或结束这一轮。$/);
  w.sql(db => db.exec('DROP TRIGGER af_one_task'));

  const { session, threads, messages } = await w.read();
  assert.equal(session.planStatus, 'IDLE', 'nobody works, and the conversation does not say so either');
  assert.deepEqual(threads.map((x: any) => [x.status, x.latestLine]), [['FAILED', '没有开始：保存任务时出错，没有派工']]);
  assert.deepEqual(await w.busy(), []);
  assert.deepEqual(w.asked(), [], 'a member was started');
  assert.deepEqual(messages.filter((m: any) => m.type === 'PLAN_APPROVAL_CARD'), [], 'nothing waits for a yes');

  const listed = await w.recoveries();
  assert.deepEqual(listed.map(x => x.actions.includes('resume')), [true], JSON.stringify(listed));
  const [run] = listed;
  assert.deepEqual(run.tasks.map((x: any) => [x.id, w.models(x.routes)[0], x.agreed ?? null]), [['one', 'o3', null], ['two', 'o3', null]], 'the list of the thinking level the user asked for');
  // Clicked twice at once it goes on one time.
  const goOn = (key: string) => kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: sessionId, runId: run.runId },
    body: { action: 'resume', revision: run.revision, expectedSha: run.expectedSha, idempotencyKey: key, shown: run.shown } });
  const answers = await Promise.all([goOn('a'), goOn('b')]);
  assert.deepEqual(answers.map(a => a.status).sort(), [200, 409], JSON.stringify(answers.map(a => a.body)));
  await until(async () => {
    const all = (await w.read()).threads;
    return (all.length === 2 && all.every((x: any) => ['DONE', 'FAILED'].includes(x.status)) && w.asked().length >= 2) || undefined;
  }, 'the end of both tasks');
  assert.deepEqual(w.asked(), ['o3', 'o3'], 'each task once, with the model of that level');
  assert.deepEqual((await w.read()).threads.map((x: any) => [x.agentId, x.status]), [[agentId, 'DONE'], [agentId, 'DONE']]);
  assert.deepEqual(w.events.invalid.map((e: any) => e.message), []);
});

it('typing 确认方案 approves nothing without what the card showed', { timeout: 120_000 }, async t => {
  const kernel = await startFlowKernel(t, { prepare: ({ bin }) => { onlyMembers(bin, ['codex']); }, script: { plan: { tasks: [task('one', 'src/one.ts')], delayMs: 0 } } });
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
  const viewed = await p.kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}/conflict-content',
    { params: { id: p.sessionId, runId: run }, body: { path: '说明.txt' } });
  assert.equal(viewed.status, 200, JSON.stringify(viewed.body));
  const decisions = [{ path: '说明.txt', choice: 'useMember', seen: viewed.body.seen }];
  const click = (shown?: string) => p.kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: p.sessionId, runId: run },
    body: { action: 'overwrite', revision: seen.revision, expectedSha: seen.expectedSha, idempotencyKey: 'k' + (shown ?? ''), ...(shown ? { shown } : {}), decisions } });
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
