import assert from 'node:assert/strict';
import test, { type TestContext } from 'node:test';
import { type AgentInfo, type Attachment, type ProposedTask, type WsServerEvent } from '@agent-office/shared';
import { initDatabase } from '../src/db/database.js';
import { KernelRepository } from '../src/db/repository.js';
import { Orchestrator, type OrchestratorDeps } from '../src/supervisor/orchestrator.js';

const task: ProposedTask = {
  id: 'implementation', agentId: 'worker', title: '实现设置页',
  executionSpec: '仅在 settings.ts 中实现设置表单', targetFiles: ['settings.ts'],
};
const worker = { id: 'worker', name: 'worker', displayName: 'Worker', kind: 'cli', installed: true } as AgentInfo;
const supervisor = { ...worker, id: 'claude', name: 'claude', executablePath: '/planner-test-fixture' };

type DispatchCall = [string, ProposedTask[], string | undefined, unknown, { attachments?: Attachment[]; runId?: string; lockedAgentIds?: Record<string, string>; disablePrerequisites?: boolean }?];
function fixture(t: TestContext, requirePlanApproval: boolean) {
  const db = initDatabase(':memory:');
  t.after(() => db.close());
  const repo = new KernelRepository(db);
  const session = repo.createSession({ requirePlanApproval }, '/planning-test-fixture', 'claude');
  const events: WsServerEvent[] = [];
  const calls: DispatchCall[] = [];
  const orchestrator = new Orchestrator({
    repo,
    scanner: { getCachedCliStore: () => ({}), setAgentRuntimeOverlay: () => {} },
    uploadManager: { formatAttachmentsForCli: () => '' },
    broadcast: (event: WsServerEvent) => events.push(event),
    getSupervisorMcpConfigPath: () => undefined,
  } as unknown as OrchestratorDeps);
  Object.assign(orchestrator, {
    getAgents: () => [supervisor, worker],
    matchAndLoadSkill: async () => null,
    listPrerequisiteSkills: () => [],
    buildSessionMemoryBlock: () => '',
    tryDirectSupervisorReply: async () => '普通聊天回复',
    tryRunCliPlanner: async () => '不是有效的任务图 JSON',
    buildRepoMapContextBlock: async () => '',
    dispatchWorker: async () => { throw new Error('不应走 @ 直接派发'); },
    dispatchProposedTasks: async (...args: DispatchCall) => { calls.push(args); },
  });
  const addAttachment = (id: string) => repo.saveAttachment({
    id, sessionId: session.id, kind: 'document', filename: `${id}.md`,
    originalName: `${id}.md`, mimeType: 'text/markdown', size: 30,
    localPath: `/planning-test-fixture/${id}.md`, url: `/files/${id}`, createdAt: Date.now(),
  });
  const addPlan = () => orchestrator.proposeExecutionPlan({
    sessionId: session.id, planMarkdown: '## 设置页', proposedTasks: [task],
  });
  const messages = () => repo.listMessagesBySession(session.id);
  const planMessages = () => messages().filter((m) => m.planPayload);
  return { orchestrator, repo, session, events, calls, addPlan, addAttachment, planMessages, messages };
}

async function settleUntil(predicate: () => boolean) {
  for (let i = 0; i < 250; i += 1) {
    if (predicate()) return;
    await new Promise((resolve) => setImmediate(resolve));
  }
  assert.ok(predicate(), '异步编排应完成并产生预期结果');
}

test('仅规划覆盖自动审批和点名直通，验证任务依赖实现任务', async (t) => {
  const { orchestrator, session, planMessages, events, calls } = fixture(t, false);
  const message = await orchestrator.handleUserMessage(session.id, {
    content: '@worker 只做方案，不要执行：实现 src/settings.ts', thinkingMode: 'low',
  });
  await settleUntil(() => planMessages().length > 0 || events.some((e) => e.type === 'ERROR'));
  assert.equal(planMessages()[0]?.type, 'PLAN_APPROVAL_CARD');
  const payload = planMessages()[0]?.planPayload;
  assert.equal(payload?.status, 'PENDING');
  assert.equal(payload?.originMessageId, message.id);
  assert.deepEqual(payload?.attachmentIds, []);
  assert.deepEqual(payload?.proposedTasks.map((item) => [item.role, item.dependsOn]), [
    ['implement', []], ['verify', ['task_1']],
  ]);
  assert.deepEqual(calls, []);
});

test('文字确认仅派发唯一待确认方案并保留原始目标与附件', async (t) => {
  const { orchestrator, session, addAttachment, planMessages, calls, events } = fixture(t, false);
  const original = addAttachment('original');
  const latest = addAttachment('latest');
  const content = '只做方案，不要执行：实现附件中的设置页';
  // 从真实模型边界返回可执行任务图；测试不依赖任何已登录终端。
  Object.assign(orchestrator, {
    tryRunCliPlanner: async () => JSON.stringify({ planMarkdown: '## 附件中的设置页', proposedTasks: [
      { ...task, dependsOn: [], role: 'implement', acceptanceCriteria: ['设置页可加载'], writeScope: ['settings.ts'] },
    ] }),
  });
  await orchestrator.handleUserMessage(session.id, { content, attachmentIds: [original.id], thinkingMode: 'high' });
  await settleUntil(() => planMessages().length > 0 || events.some((e) => e.type === 'ERROR'));
  const payload = planMessages()[0]?.planPayload;
  assert.ok(payload);
  assert.ok(payload.originalGoal?.includes('实现附件中的设置页'));
  // 一条后续消息使用其他附件，并且不能把已存方案的原始输入改掉。
  await orchestrator.handleUserMessage(session.id, { content: '另一个目标', attachmentIds: [latest.id], thinkingMode: 'low' });
  await settleUntil(() => planMessages().length === 2 || events.some((e) => e.type === 'ERROR'));
  // 本回合自动派发其自己的方案；确认动作不应发送其附件。
  calls.length = 0;
  await orchestrator.handleUserMessage(session.id, { content: '开始执行方案' });
  await settleUntil(() => calls.length > 0 || events.some((e) => e.type === 'ERROR'));
  assert.equal(calls.length, 1);
  assert.equal(calls[0]?.[2], payload.originalGoal);
  assert.deepEqual(calls[0]?.[4]?.attachments?.map((attachment) => attachment.id), ['original']);
  assert.equal(planMessages()[0]?.planPayload?.status, 'APPROVED');
});

test('文字确认不使用歧义方案，非精确确认不会批准', async (t) => {
  const { orchestrator, session, addPlan, events, messages, calls, planMessages } = fixture(t, true);
  await addPlan();
  await orchestrator.handleUserMessage(session.id, { content: '请解释“确认执行”是什么意思', thinkingMode: 'low' });
  await settleUntil(() => messages().some((message) => message.content === '普通聊天回复'));
  assert.equal(planMessages()[0]?.planPayload?.status, 'PENDING');
  await addPlan();
  await orchestrator.handleUserMessage(session.id, { content: '确认执行' });
  await settleUntil(() => events.some((event) => event.type === 'ERROR'));
  assert.ok(events.some((event) => event.type === 'ERROR' && /多个|不唯一/.test(event.message)));
  assert.equal(planMessages().filter((message) => message.planPayload?.status === 'PENDING').length, 2);
  assert.deepEqual(calls, []);
});

test('按钮审批不能根据跨会话的 messageId 执行待确认方案', async (t) => {
  const { orchestrator, repo, addPlan, calls, planMessages } = fixture(t, true);
  const plan = await addPlan();
  const otherSession = repo.createSession({}, '/planning-test-fixture', 'claude');
  await assert.rejects(orchestrator.approvePlan(otherSession.id, {
    planId: plan.planId, messageId: planMessages()[0]?.id,
  }), /not found|不匹配/);
  assert.equal(planMessages()[0]?.planPayload?.status, 'PENDING');
  assert.deepEqual(calls, []);
});

test('复杂任务的无效模型 JSON 不能自动派发，并解释失败来源', async (t) => {
  const { orchestrator, session, planMessages, messages, calls, events } = fixture(t, false);
  await orchestrator.handleUserMessage(session.id, { content: '重构管理后台设置页并拆出独立验证', thinkingMode: 'high' });
  await settleUntil(() => planMessages().length > 0 || events.some((e) => e.type === 'ERROR'));
  assert.deepEqual(calls, []);
  assert.ok(messages().some((message) => /CLI.*JSON|JSON.*CLI/.test(message.content)));
  assert.equal(planMessages()[0]?.planPayload?.proposedTasks.length, 0);
});

const validTask = {
  ...task, dependsOn: [], role: 'implement', acceptanceCriteria: ['设置页可加载'], writeScope: ['settings.ts'],
};

test('取消后不能批准，修订后继续沿用旧方案的来源', async (t) => {
  const { orchestrator, session, addAttachment, calls, planMessages, events } = fixture(t, true);
  const original = addAttachment('original');
  const content = '重构原始设置页';
  const prompts: string[] = [];
  Object.assign(orchestrator, {
    tryRunCliPlanner: async (_agent: AgentInfo, prompt: string) => {
      prompts.push(prompt);
      return JSON.stringify({ planMarkdown: '## 原始设置页', proposedTasks: [validTask] });
    },
  });
  const origin = await orchestrator.handleUserMessage(session.id, { content, attachmentIds: [original.id], thinkingMode: 'high' });
  await settleUntil(() => planMessages().length === 1 || events.some((e) => e.type === 'ERROR'));
  const before = planMessages()[0];
  assert.ok(before?.planPayload);
  await orchestrator.revisePlan(session.id, { planId: before.planPayload.planId, messageId: before.id, feedback: '保留旧样式' });
  const revised = planMessages().at(-1);
  assert.ok(revised?.planPayload);
  assert.equal(revised.planPayload.originMessageId, origin.id);
  assert.equal(revised.planPayload.originalGoal, content);
  assert.deepEqual(revised.planPayload.attachmentIds, ['original']);
  assert.match(prompts.at(-1) ?? '', /保留旧样式/);
  await assert.rejects(orchestrator.approvePlan(session.id, { planId: before.planPayload.planId }), /已被修订/);
  await orchestrator.cancelPlan(session.id, { planId: revised.planPayload.planId });
  await assert.rejects(orchestrator.approvePlan(session.id, { planId: revised.planPayload.planId }), /已取消/);
  assert.deepEqual(calls, []);
});

test('严格模型图不能丢弃含坏依赖的任务后继续派发', async (t) => {
  const { orchestrator, session, planMessages, calls, events } = fixture(t, false);
  Object.assign(orchestrator, {
    tryRunCliPlanner: async () => JSON.stringify({ planMarkdown: '## 模型方案', proposedTasks: [
      validTask, { ...validTask, id: 'check', role: 'verify', targetFiles: [], writeScope: [], dependsOn: ['missing'] },
    ] }),
  });
  await orchestrator.handleUserMessage(session.id, { content: '重构设置页面并完成核验', thinkingMode: 'high' });
  await settleUntil(() => planMessages().length > 0 || events.some((e) => e.type === 'ERROR'));
  assert.match(planMessages()[0]?.planPayload?.planningDiagnostics?.join('；') ?? '', /不存在的任务/);
  assert.deepEqual(calls, []);
});

test('显式规划采用常用自然语言变体，不启动工作线程', async (t) => {
  const { orchestrator, session, planMessages, calls, events } = fixture(t, false);
  await orchestrator.handleUserMessage(session.id, { content: '请只给出一个方案：怎么改设置页？', thinkingMode: 'low' });
  await settleUntil(() => planMessages().length > 0 || events.some((e) => e.type === 'ERROR' || (e.type === 'MESSAGE_UPDATED' && e.message.content === '普通聊天回复')));
  assert.equal(planMessages()[0]?.planPayload?.status, 'PENDING');
  assert.deepEqual(calls, []);
});


test('审批使用与计划绑定的 run ID，只有显式改派的成员才锁定', async (t) => {
  const { orchestrator, session, calls } = fixture(t, true);
  const secondTask = { ...task, id: 'second', title: '实现第二个表单' };
  const plan = await orchestrator.proposeExecutionPlan({
    sessionId: session.id, planMarkdown: '## 设置页', proposedTasks: [task, secondTask],
    disablePrerequisites: true,
  });
  await orchestrator.approvePlan(session.id, { planId: plan.planId, editedTasks: [task, { ...secondTask, agentId: 'claude' }] });
  await orchestrator.approvePlan(session.id, { planId: plan.planId });
  assert.equal(calls.length, 1);
  assert.equal(calls[0]?.[4]?.runId, `run_${plan.planId}`);
  assert.equal(calls[0]?.[4]?.disablePrerequisites, true);
  assert.deepEqual(calls[0]?.[4]?.lockedAgentIds, { second: 'claude' });
});

test('UI 给出 targetAgentId 时，点名后的 /plan 仍先规划且不刷新后台摘要', async (t) => {
  const { orchestrator, session, planMessages, calls, events } = fixture(t, false);
  let refreshed = false;
  Object.assign(orchestrator, { maybeRefreshSessionRollingSummary: async () => { refreshed = true; } });
  await orchestrator.handleUserMessage(session.id, { content: '@worker /plan 实现设置页', targetAgentId: 'worker', thinkingMode: 'low' });
  await settleUntil(() => planMessages().length > 0 || calls.length > 0 || events.some((e) => e.type === 'ERROR'));
  assert.equal(planMessages()[0]?.planPayload?.status, 'PENDING', JSON.stringify({ calls, events }));
  assert.equal(planMessages()[0]?.planPayload?.originalGoal, '实现设置页');
  assert.equal(refreshed, false);
  assert.deepEqual(calls, []);
});

import { mkdirSync, mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

/**
 * A fake CLI installed the way npm installs one: an executable script on POSIX, and on Windows
 * the standard cmd-shim (`<name>.cmd`) that runs node with the package's script.
 */
function installCli(dir: string, name: string, source: string): string {
  if (process.platform !== 'win32') {
    const file = join(dir, name);
    writeFileSync(file, '#!/usr/bin/env node\n' + source, { mode: 0o755 });
    return file;
  }
  mkdirSync(join(dir, 'node_modules', name + '-cli'), { recursive: true });
  writeFileSync(join(dir, 'node_modules', name + '-cli', 'cli.js'), source);
  writeFileSync(join(dir, name + '.cmd'), ['@ECHO off', 'GOTO start', ':find_dp0', 'SET dp0=%~dp0', 'EXIT /b', ':start', 'SETLOCAL',
    'CALL :find_dp0', '', 'IF EXIST "%dp0%\\node.exe" (', '  SET "_prog=%dp0%\\node.exe"', ') ELSE (', '  SET "_prog=node"',
    '  SET PATHEXT=%PATHEXT:;.JS;=;%', ')', '',
    `endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%_prog%"  "%dp0%\\node_modules\\${name}-cli\\cli.js" %*`, ''].join('\r\n'));
  return join(dir, name + '.cmd');
}

test('Claude 规划仅加载用户配置，保留工具隔离，拒绝错误和残缺结果', async (t) => {
  const { orchestrator } = fixture(t, false);
  const dir = mkdtempSync(join(tmpdir(), 'planner-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const executablePath = installCli(dir, 'claude', `const args = process.argv.slice(2);
const mode = args[1];
if (mode === 'partial') console.log(JSON.stringify({type:'assistant',message:{content:[{type:'text',text:'partial'}]}}));
else console.log(JSON.stringify({type:'result',subtype:'success',is_error:mode==='auth',result:mode==='auth'?'Not logged in':JSON.stringify(args)}));
if(mode==='exit') process.exitCode=1;
`);
  let reason = '';
  const run = (prompt: string, model = 'chatgpt-api/gpt-6.2-sol') =>
    Orchestrator.prototype['tryRunCliPlanner'].call(orchestrator, { ...supervisor, executablePath }, prompt, dir, 'medium', model, undefined,
      { toolFree: true, onFailure: (value: string) => { reason = value; } });
  const args: string[] = JSON.parse((await run('ok'))!);
  assert.equal(args[args.indexOf('--setting-sources') + 1], 'user');
  assert.equal(args.includes('--model'), false);
  assert.equal(args[args.indexOf('--tools') + 1], '');
  assert.ok(args.includes('--strict-mcp-config') && args.includes('{"disableAllHooks":true}'));
  for (const model of ['sonnet','claude-sonnet-4-20250514']) assert.ok(JSON.parse((await run('ok', model))!).includes(model));
  assert.equal(await run('auth'), null);
  assert.match(reason, /登录/);
  assert.equal(await run('partial'), null);
  assert.equal(await run('exit'), null);
});

import { readClaudePlanningResult } from '../src/supervisor/claude-planning.js';
import { parsePlanJson } from '../src/supervisor/planning-json.js';

test('超时、取消和模型错误不能派发任务', () => {
  const ok = JSON.stringify({type:'result', subtype:'success', is_error:false, result:'{}'});
  assert.match(readClaudePlanningResult(ok, 0, true, false, false).error!, /超时/);
  assert.match(readClaudePlanningResult(ok, 0, false, true, false).error!, /取消/);
  assert.match(readClaudePlanningResult('', 1, false, false, true).error!, /模型/);
});

test('真实 Claude CLI 隔离规划冒烟', { skip: !process.env.AGENT_TEST_CLAUDE_PATH }, async (t) => {
  const { orchestrator, calls } = fixture(t, false);
  const dir = mkdtempSync(join(tmpdir(), 'planner-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const prompt = '只输出一个 JSON 对象，规划在 hello.txt 中写一句问候，禁止执行。格式 ' + JSON.stringify({planMarkdown:'问候',proposedTasks:[{id:'hello',agentId:'worker',title:'写问候',role:'implement',dependsOn:[],executionSpec:'仅在 hello.txt 写一句问候',targetFiles:['hello.txt'],writeScope:['hello.txt'],acceptanceCriteria:['文件包含问候'],expectedArtifacts:['hello.txt']}]});
  let failure = '';
  const result = await Orchestrator.prototype['tryRunCliPlanner'].call(orchestrator, { ...supervisor, executablePath: process.env.AGENT_TEST_CLAUDE_PATH }, prompt, dir, 'medium', 'chatgpt-api/gpt-6.2-sol', undefined, {toolFree:true, onFailure: reason => { failure = reason; }});
  assert.ok(result, failure);
  assert.equal(parsePlanJson(result, [worker]).proposedTasks.length, 1);
  assert.equal(calls.length, 0);
});

test('规划仅修复一次，保留跨阶段依赖、全部任务和诊断', async (t) => {
  const { orchestrator, session, planMessages, repo } = fixture(t, false);
  let attempts = 0;
  Object.assign(orchestrator, { tryRunCliPlanner: async () => ++attempts === 1 ? 'broken' : JSON.stringify({
    planMarkdown: '## 分阶段', proposedTasks: Array.from({ length: 25 }, (_, i) => ({
      ...validTask, id: `t${i}`, dependsOn: i === 0 ? ['t24'] : [], writeScope: [`src/${i}.ts`],
    })),
  }) });
  await orchestrator.handleUserMessage(session.id, { content: '/plan 重构管理后台设置页', thinkingMode: 'high' });
  await settleUntil(() => !!planMessages().length);
  const plan = planMessages()[0]?.planPayload;
  assert.equal(attempts, 2);
  assert.equal(plan?.planningInfo?.source, 'cli');
  assert.equal(plan?.planningInfo?.repaired, true);
  assert.deepEqual(plan?.planningInfo?.attempts.map(a=>a.usage?.status),['failed','completed']);
  assert.ok(plan);
  assert.equal(plan.proposedTasks.length, 12);
  assert.equal(plan.planningInfo?.stageCount, 3);
  assert.deepEqual(plan.remainingStages?.map(stage => stage.length), [12, 1]);
  assert.deepEqual(plan.remainingStages?.[1]?.[0]?.dependsOn, ['t24']);
  assert.equal(new Set([...plan.proposedTasks, ...plan.remainingStages!.flat()].map(t => t.id)).size, 25);
  await orchestrator.approvePlan(session.id, { planId: plan.planId });
  const runId = `run_${plan.planId}`;
  assert.equal(repo.getManagedRun(runId)?.calls?.length,2);
  await orchestrator['offerNextPlanStage'](session.id, runId, 'a'.repeat(40));
  await orchestrator['offerNextPlanStage'](session.id, runId, 'a'.repeat(40));
  assert.equal(planMessages().length, 2);
  const next = planMessages()[1]?.planPayload;
  assert.equal(next?.status, 'PENDING');
  assert.equal(next?.previousStageSha, 'a'.repeat(40));
  assert.equal(next?.planningInfo?.stage, 2);
  assert.equal(next?.remainingStages?.length, 1);
  assert.deepEqual(repo.getModelRoutingPolicy().planningTimeoutSeconds, { low: 15, medium: 60, high: 120, total: 180 });
});

test('设置的规划时限持久化并约束模型与修复调用', async (t) => {
  const { orchestrator, repo, session, planMessages } = fixture(t, false);
  const planningTimeoutSeconds = { low: 7, medium: 22, high: 31, total: 29 };
  repo.saveModelRoutingPolicy({ planningTimeoutSeconds });
  assert.deepEqual(repo.getModelRoutingPolicy().planningTimeoutSeconds, planningTimeoutSeconds);
  const limits: number[] = [];
  Object.assign(orchestrator, { tryRunCliPlanner: async (...args: unknown[]) => {
    limits.push((args[6] as { timeoutMs: number }).timeoutMs);
    return 'invalid';
  } });
  await orchestrator.handleUserMessage(session.id, { content: '/plan 重构管理后台', thinkingMode: 'high' });
  await settleUntil(() => !!planMessages().length);
  assert.equal(limits.length, 2);
  assert.ok(limits[0] > 15000 && limits[0] <= 29000);
  assert.equal(limits[1], 15000);
  assert.equal(planMessages()[0]?.planPayload?.planningInfo?.source, 'blocked');
});

test('CLI 通过 stdin 接收大提示词，超时或取消丢弃输出', async (t) => {
  const { orchestrator } = fixture(t, false);
  const dir = mkdtempSync(join(tmpdir(), 'planner-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const executablePath = installCli(dir, 'claude', `const args = process.argv.slice(2);
const text = require('node:fs').readFileSync(0, 'utf8');
console.log(JSON.stringify({type:'result', subtype:'success', is_error:false, result:args[args.indexOf('--system-prompt')+1]+text.length}));
if (text === 'stall') setInterval(() => {}, 1000);
`);
  let reason = '';
  const run = (text: string, timeoutMs: number, signal?: AbortSignal) =>
    Orchestrator.prototype['tryRunCliPlanner'].call(orchestrator, { ...supervisor, executablePath }, text, dir, 'high', undefined, undefined,
      { toolFree: true, systemPrompt: '系统', timeoutMs, signal, onFailure: error => { reason = error; } });
  assert.equal(await run('长'.repeat(300000), 3000), '系统300000');
  assert.equal(await run('stall', 120), null);
  assert.match(reason, /超时/);
  const controller = new AbortController();
  const response = run('stall', 3000, controller.signal);
  controller.abort();
  assert.equal(await response, null);
  assert.match(reason, /取消/);
});

test('停止规划中止 API，即使适配器无响应也不启动 CLI 或派发', async (t) => {
  const { orchestrator, repo, session, planMessages, calls } = fixture(t, false);
  let signal: AbortSignal | undefined;
  let cliCalls = 0;
  Object.assign(orchestrator['deps'].scanner, { clearAllRuntimeOverlays() {} });
  Object.assign(orchestrator['deps'], { providerRouter: { generateResponse: ({ abortSignal }: { abortSignal: AbortSignal }) => {
    signal = abortSignal;
    return new Promise(() => {});
  } } });
  Object.assign(repo, { getProviderRawById: () => ({ apiKey: 'fixture' }) });
  Object.assign(orchestrator, {
    getAgents: () => [{ ...supervisor, kind: 'api', providerId: 'fixture' }, worker],
    tryRunCliPlanner: async () => { cliCalls++; return null; },
  });
  const response = orchestrator.handleUserMessage(session.id, { content: '/plan 重构管理后台', thinkingMode: 'high' });
  await settleUntil(() => !!signal);
  await orchestrator.stopAll(session.id);
  await response;
  assert.equal(signal?.aborted, true);
  assert.equal(cliCalls, 0);
  assert.equal(planMessages().length, 0);
  assert.deepEqual(calls, []);
});

test('characterization: directed messages, skill and attachment never become implicit approval', t => {
  const {orchestrator: service, session, calls} = fixture(t, true);
  // The shared fixture clones the worker display name onto the supervisor.
  service.getAgents = () => [{ ...supervisor, displayName: 'Lead' }, worker];
  const read = (content: string, attachmentIds?: string[]) => service['parseUserDirective']({
    sessionId: session.id, content, attachmentIds,
  }, 'claude');
  const direct = read('/skill:审查 @Worker 复核接口');
  assert.equal(direct.explicitSkillName, '审查');
  assert.equal(direct.targetAgentId, 'worker');
  assert.equal(direct.cleanContent, '复核接口');
  assert.equal(read('确认方案').confirmPlan, true);
  assert.equal(read('确认方案', ['attachment']).confirmPlan, false);
  assert.equal(read('@worker 确认方案').confirmPlan, false);
  const plan = read('/plan @worker 修复接口');
  assert.equal(plan.planOnly, true);
  assert.equal(plan.targetAgentId, undefined);
  assert.deepEqual(calls, []);
});
