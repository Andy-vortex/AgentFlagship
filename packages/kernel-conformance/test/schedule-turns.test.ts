import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, it, type TestContext } from 'node:test';
import { GOAL, policyFor, startFlowKernel, task, until, waitForDelivery, WORKER, type FlowKernel, type Script } from '../src/flow.js';
import { kernelFeatures } from '../src/kernel.js';
import { startMcp, type McpClient } from '../src/mcp.js';

// The turn a scheduled task begins (docs/kernel-contract/README.md "Scheduled tasks"): nobody is
// sent to work in it before the user approved its plan, whatever happens to the session's plan
// approval setting, to the task or to the kernel. "Run now" posts through the same code as a slot
// (schedules.test.ts), so no test here waits for a time of day.
const skip = kernelFeatures().includes('world') ? false : 'AO_KERNEL_FEATURES does not list world';
const CODE = 'SCHEDULED_TURN_NEEDS_APPROVAL';
const REFUSED = { isError: true, text: `这一轮是定时任务发起的，要等你批准方案后才能派活（${CODE}）` };

interface Turn { sessionId: string; scheduleId: string; run: any }

async function session(kernel: FlowKernel, workspacePath = kernel.workspace): Promise<string> {
  const made = await kernel.api<any>('POST /api/sessions', { body: { title: '定时', workspacePath } });
  assert.equal(made.status, 201, JSON.stringify(made.body));
  return made.body.session.session.id;
}

const save = (kernel: FlowKernel, sessionId: string, content: string, name = '早会') => kernel.api<any>('POST /api/sessions/{id}/schedules', {
  params: { id: sessionId }, body: { name, content, spec: { kind: 'daily', time: '09:00' }, costAck: true },
});

/** A task in this session, run at once; `messageId` of the run is the sentence it posted. */
async function begin(kernel: FlowKernel, sessionId: string, content = GOAL): Promise<Turn> {
  const made = await save(kernel, sessionId, content);
  assert.equal(made.status, 201, JSON.stringify(made.body));
  const scheduleId = made.body.schedule.id;
  const run = (await kernel.api<any>('POST /api/schedules/{id}/run', { params: { id: scheduleId } })).body.run;
  assert.equal(run.status, 'posted', JSON.stringify(run));
  return { sessionId, scheduleId, run };
}

async function approvalOff(kernel: FlowKernel, sessionId: string): Promise<void> {
  const patched = await kernel.api<any>('PATCH /api/sessions/{id}', { params: { id: sessionId }, body: { requirePlanApproval: false } });
  assert.equal(patched.status, 200, JSON.stringify(patched.body));
}

/** Each task goes to the member the plan names; no check is approved, so no run merges. */
async function route(kernel: FlowKernel): Promise<void> {
  assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace, { checks: false }) })).status, 200);
}

const detail = async (kernel: FlowKernel, id: string) => (await kernel.api<any>('GET /api/sessions/{id}', { params: { id } })).body.session;
const planOf = (kernel: FlowKernel, id: string, except: string[] = []) => until(
  async () => (await detail(kernel, id)).messages.find((m: any) => m.planPayload && !except.includes(m.planPayload.planId)), 'a plan', 120_000);
const planning = (kernel: FlowKernel, calls = 1) => until(() => kernel.calls().filter(c => c.event === 'plan').length >= calls || undefined, 'planning');
const workers = (kernel: FlowKernel) => kernel.calls().filter(c => c.event === 'worker').length;

async function approve(kernel: FlowKernel, sessionId: string, card: any): Promise<string> {
  const { planId } = card.planPayload;
  const approved = await kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId }, body: { planId, messageId: card.id } });
  assert.equal(approved.status, 200, JSON.stringify(approved.body));
  return 'run_' + planId;
}

/**
 * The MCP clients of a test. Asked for before its kernel starts: hooks run in the order they were
 * added, and the kernel's removes the folder these processes work in.
 */
function mcpClients(t: TestContext): McpClient[] {
  const clients: McpClient[] = [];
  t.after(() => Promise.all(clients.map(mcp => mcp.kill())));
  return clients;
}

/** An MCP client whose dispatch_worker is granted for the project, as the supervisor's CLI would have it. */
async function granted(clients: McpClient[], kernel: FlowKernel, sessionId: string): Promise<McpClient> {
  const catalog = await kernel.api<any>('GET /api/sessions/{id}/plugins', { params: { id: sessionId } });
  const item = catalog.body.items.find((i: { id: string }) => i.id === 'mcp:dispatch_worker');
  const answer = await kernel.api<any>('PATCH /api/sessions/{id}/plugins', { params: { id: sessionId },
    body: { id: item.id, enabled: true, revision: item.revision, confirmed: true } });
  assert.equal(answer.status, 200, JSON.stringify(answer.body));
  const mcp = startMcp(kernel);
  clients.push(mcp);
  await mcp.request('initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'kernel-conformance', version: '1' } });
  return mcp;
}

const send = (mcp: McpClient, sessionId: string) => mcp.call('dispatch_worker', {
  session_id: sessionId, agent_id: WORKER, task_title: 'MCP 派发', execution_spec: '在工作区根目录创建 mcp.txt，内容为一行文字。', target_files: ['mcp.txt'],
});

const PLAN: Script = { plan: { tasks: [task('one', 'src/one.ts')] }, workers: [{ write: { 'src/one.ts': 'export {};\n' } }] };

describe('a turn a scheduled task begins', { skip }, () => {
  it('waits for the user when plan approval is switched off after posting or while it is planned', { timeout: 300_000 }, async t => {
    const kernel = await startFlowKernel(t, { script: { ...PLAN, plan: { ...PLAN.plan, delayMs: 2_500 } } });
    await route(kernel);
    const head = kernel.git('rev-parse', 'HEAD');
    const after = await begin(kernel, await session(kernel));
    await approvalOff(kernel, after.sessionId);
    const first = await planOf(kernel, after.sessionId);
    const during = await begin(kernel, await session(kernel));
    await planning(kernel, 2);
    await approvalOff(kernel, during.sessionId);
    const second = await planOf(kernel, during.sessionId);
    for (const [turn, card] of [[after, first], [during, second]] as const) {
      assert.deepEqual([card.type, card.planPayload.status, card.planPayload.originMessageId], ['PLAN_APPROVAL_CARD', 'PENDING', turn.run.messageId]);
      const now = await detail(kernel, turn.sessionId);
      assert.deepEqual([now.session.requirePlanApproval, now.session.planStatus, now.threads], [false, 'AWAITING_PLAN_APPROVAL', []]);
    }
    assert.equal(workers(kernel), 0, 'nobody was sent to work');
    assert.equal(kernel.git('rev-parse', 'HEAD'), head);

    // A revision is planned in the same turn and waits again.
    const revised = await kernel.api<any>('POST /api/sessions/{id}/plan/revise', { params: { id: after.sessionId },
      body: { planId: first.planPayload.planId, messageId: first.id, feedback: '再细一点' } });
    assert.equal(revised.status, 200, JSON.stringify(revised.body));
    const again = await planOf(kernel, after.sessionId, [first.planPayload.planId]);
    assert.deepEqual([again.type, again.planPayload.status, workers(kernel)], ['PLAN_APPROVAL_CARD', 'PENDING', 0]);

    // The user approves: only now somebody works.
    const run = await approve(kernel, after.sessionId, again);
    await waitForDelivery(kernel, after.sessionId, run, ['CHECK_PERMISSION']);
    assert.ok(workers(kernel) > 0);
  });

  it('still waits after a restart in the middle of its planning, and the run says it was cut off', { timeout: 300_000 }, async t => {
    const clients = mcpClients(t);
    const first = await startFlowKernel(t, { script: { plan: { hang: true } } });
    const turn = await begin(first, await session(first));
    await planning(first);
    await approvalOff(first, turn.sessionId);
    await first.stop();
    const kernel = await startFlowKernel(t, { reuse: { root: first.root, home: first.home, workspace: first.workspace } });
    const { body } = await kernel.api<any>('GET /api/schedules/{id}/runs', { params: { id: turn.scheduleId } });
    assert.deepEqual([body.runs[0].status, body.runs[0].reasonCode], ['posted', 'turn_failed'], JSON.stringify(body.runs[0]));
    assert.match(body.runs[0].reason, /规划途中退出/);
    const mcp = await granted(clients, kernel, turn.sessionId);
    assert.deepEqual(await send(mcp, turn.sessionId), REFUSED);
    assert.deepEqual((await detail(kernel, turn.sessionId)).threads, []);
  });

  it('lets MCP send nobody to work before the user approved, not even once the task is deleted; afterwards it does', { timeout: 300_000 }, async t => {
    const clients = mcpClients(t);
    const kernel = await startFlowKernel(t, { script: { ...PLAN, plan: { ...PLAN.plan, delayMs: 6_000 } } });
    await route(kernel);
    const sessionId = await session(kernel);
    const mcp = await granted(clients, kernel, sessionId);
    const turn = await begin(kernel, sessionId);
    await planning(kernel);
    assert.deepEqual(await send(mcp, sessionId), { isError: true, text: '当前会话要求先提出方案并由用户确认' });
    await approvalOff(kernel, sessionId);
    assert.deepEqual(await send(mcp, sessionId), REFUSED, 'while it is planned');
    const card = await planOf(kernel, sessionId);
    assert.deepEqual(await send(mcp, sessionId), REFUSED, 'while the plan waits');
    assert.equal((await kernel.api<any>('DELETE /api/schedules/{id}', { params: { id: turn.scheduleId } })).status, 200);
    assert.deepEqual(await send(mcp, sessionId), REFUSED, 'the message remembers, not the task');
    assert.deepEqual([(await detail(kernel, sessionId)).threads, workers(kernel)], [[], 0]);

    const run = await approve(kernel, sessionId, card);
    await waitForDelivery(kernel, sessionId, run, ['CHECK_PERMISSION']);
    const answer = await send(mcp, sessionId);
    assert.equal(answer.isError, false, answer.text);
    assert.equal(JSON.parse(answer.text).ok, true);
  });

  it('ends with the next message of the user, whose own turn follows the setting', { timeout: 300_000 }, async t => {
    const clients = mcpClients(t);
    const kernel = await startFlowKernel(t, { script: { plan: { hang: true }, reply: { text: '在的。' } } });
    await route(kernel);
    const sessionId = await session(kernel);
    const mcp = await granted(clients, kernel, sessionId);
    const turn = await begin(kernel, sessionId, '你好，今天怎么样');
    await until(async () => (await detail(kernel, sessionId)).messages.some((m: any) => m.senderId === 'claude' && m.content.includes('在的')) || undefined, 'the answer');
    await approvalOff(kernel, sessionId);
    assert.deepEqual(await send(mcp, sessionId), REFUSED, 'an answer without a plan approves nothing');
    const asked = await kernel.api<any>('POST /api/sessions/{id}/messages', { params: { id: sessionId }, body: { content: '你好' } });
    assert.equal(asked.status, 201);
    assert.equal(asked.body.message.source, undefined, 'the user says it');
    const answer = await until(async () => { const a = await send(mcp, sessionId); return a.isError && a.text.includes(CODE) ? undefined : a; }, 'the turn of the user');
    assert.equal(answer.isError, false, answer.text);
    const said = (await detail(kernel, sessionId)).messages.filter((m: any) => m.type === 'USER_TEXT').map((m: any) => m.source);
    assert.deepEqual(said, [{ kind: 'schedule', scheduleId: turn.scheduleId, name: '早会' }, undefined]);
  });

  it('that breaks off is noted on the run, and told', { timeout: 120_000 }, async t => {
    // The internal copy of a local folder project is gone: a real failure before any plan.
    const kernel = await startFlowKernel(t, { script: PLAN });
    const events = await kernel.ws<any>();
    const folder = path.join(kernel.root, '我的 资料');
    mkdirSync(folder);
    writeFileSync(path.join(folder, 'a.txt'), 'a');
    const textHash = createHash('sha256').update('the text the user saw').digest('hex');
    const imported = await kernel.api<any>('POST /api/local-projects', { body: { path: folder, consent: { accepted: true, textHash } } });
    assert.equal(imported.status, 202, JSON.stringify(imported.body));
    await events.waitFor('LOCAL_PROJECT_UPDATED', e => e.project?.status === 'READY' && e.project.progress === null, 60_000);
    const sessionId = await session(kernel, folder);
    rmSync(path.join(kernel.home, '.agenthub', 'local', imported.body.project.id, 'mirror'), { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
    const turn = await begin(kernel, sessionId);
    const failed = await events.waitFor('ERROR', e => e.sessionId === sessionId, 60_000);
    const read = async () => (await kernel.api<any>('GET /api/schedules/{id}/runs', { params: { id: turn.scheduleId } })).body.runs[0];
    const run = await until(async () => { const r = await read(); return r.reasonCode ? r : undefined; }, 'the reason on the run', 20_000);
    assert.deepEqual([run.id, run.status, run.reasonCode, run.messageId], [turn.run.id, 'posted', 'turn_failed', turn.run.messageId]);
    assert.ok(run.reason.includes(String(failed.message).replace(/。$/, '')), run.reason);
    await events.waitFor('SCHEDULE_RUN_ADDED', e => e.run.id === run.id && e.run.reasonCode === 'turn_failed');
  });

  it('is told to the supervisor as a scheduled one; what nobody can see is refused by name', { timeout: 300_000 }, async t => {
    const folder = mkdtempSync(path.join(os.tmpdir(), 'af-conformance-prompts-'));
    t.after(() => rmSync(folder, { recursive: true, force: true }));
    const log = path.join(folder, 'prompts.log');
    const kernel = await startFlowKernel(t, { script: PLAN, env: { AF_STUB_PROMPT_LOG: log } });
    const sessionId = await session(kernel);
    const kept = await save(kernel, sessionId, '第一\u3000行\r\n家 👨‍👩‍👧 ❤️', '周\u00a0报');
    assert.deepEqual([kept.status, kept.body.schedule.name, kept.body.schedule.content], [201, '周 报', '第一 行\n家 👨‍👩‍👧 ❤️']);
    for (const [content, status, code, word] of [
      ['approve\u00a0plan', 409, 'approval_phrase', '确认方案'], ['/compact', 409, 'compact_command', '压缩记忆'],
      ['/plan 修改意见：换个做法', 409, 'revision_prefix', '修改意见'], ['确认\u200b方案', 400, undefined, '零宽空格'],
    ] as const) {
      const refused = await save(kernel, sessionId, content);
      assert.deepEqual([refused.status, refused.body.reasonCode], [status, code], content);
      assert.ok(refused.body.error.includes(word) && !/\\u|U\+/.test(refused.body.error), refused.body.error);
    }
    await begin(kernel, sessionId);
    await planOf(kernel, sessionId);
    const note = '定时任务「早会」（由用户设定）到点发来的话，用户此刻不在说话';
    assert.ok(readFileSync(log, 'utf8').includes(`（${note}）`), 'the planner is told who says it');
    kernel.setScript({ reply: { text: '在的。' } });
    const light = await session(kernel);
    await begin(kernel, light, '你好，今天怎么样');
    await until(async () => (await detail(kernel, light)).messages.some((m: any) => m.senderId === 'claude' && m.content.includes('在的')) || undefined, 'the answer');
    const prompts = readFileSync(log, 'utf8');
    assert.ok(prompts.includes(`[${note}]`) && !prompts.includes('[用户指令]'), 'so is a supervisor that answers directly');
  });
});
