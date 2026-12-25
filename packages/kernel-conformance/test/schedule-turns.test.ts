import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, it } from 'node:test';
import { startFlowKernel, task, until, type Script } from '../src/flow.js';
import { kernelFeatures } from '../src/kernel.js';
import { approvalOff, approve, begin, CODE, detail, granted, mcpClients, planning, planOf, REFUSED, route, save, send, session, workers } from './schedule.js';

// The turn a scheduled task begins (docs/kernel-contract/README.md "Scheduled tasks"): nobody is
// sent to work in it before the user approved its plan, whatever happens to the session's plan
// approval setting, to the task or to the kernel. "Run now" posts through the same code as a slot
// (schedules.test.ts), so no test here waits for a time of day.
const skip = kernelFeatures().includes('world') ? false : 'AO_KERNEL_FEATURES does not list world';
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
    await approve(kernel, after.sessionId, again);
    await until(() => workers(kernel) > 0 || undefined, 'somebody at work', 120_000);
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

    await approve(kernel, sessionId, card);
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

  it('that the user stops while it is planned sends nobody, and the run says why', { timeout: 120_000 }, async t => {
    const kernel = await startFlowKernel(t, { script: { plan: { hang: true } } });
    const events = await kernel.ws<any>();
    const sessionId = await session(kernel);
    const turn = await begin(kernel, sessionId);
    await planning(kernel);
    assert.equal((await kernel.api<any>('POST /api/sessions/{id}/stop-all', { params: { id: sessionId } })).status, 200);
    // The run is noted before the session is told.
    await events.waitFor('MESSAGE_UPDATED', e => e.message.sessionId === sessionId && e.message.content === '规划已取消，未派发任务。', 30_000);
    const run = (await kernel.api<any>('GET /api/schedules/{id}/runs', { params: { id: turn.scheduleId } })).body.runs[0];
    assert.deepEqual([run.status, run.reasonCode, run.reason], ['posted', 'turn_failed', '已经发出，但主控没能完成规划：规划已取消。请到会话里重新发送。']);
    const after = await detail(kernel, sessionId);
    assert.deepEqual([after.threads, after.messages.filter((m: any) => m.planPayload), workers(kernel)], [[], [], 0]);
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
