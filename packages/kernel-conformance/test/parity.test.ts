import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { WORKER, policyFor, requestPlan, startFlowKernel, task, until, type FlowKernel, type PlanCardEvent } from '../src/flow.js';
import type { EventSocket } from '../src/kernel.js';

// Behaviour the desktop app depends on that the other files did not pin
// (docs/kernel-contract/parity.md).

describe('bootstrap routing view', () => {
  let kernel: FlowKernel;
  const cleanups: Array<() => unknown> = [];
  before(async () => {
    kernel = await startFlowKernel({ after: (fn: () => unknown) => { cleanups.push(fn); } });
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  it('carries the stored routing policy and the routing pool', async () => {
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) })).status, 200);
    const boot = await kernel.api<any>('GET /api/bootstrap');
    assert.equal(boot.status, 200);
    const routing = await kernel.api<any>('GET /api/routing-policy');
    assert.deepEqual(boot.body.routingPolicy, routing.body.policy);
    assert.deepEqual(boot.body.routingPool, routing.body.pool);
  });
});

// The supervisor's own answers and the shortcuts around planning (orchestrateUserDirective).
describe('direct answers, @ dispatch, /compact and named skills', () => {
  let kernel: FlowKernel;
  let events: EventSocket<any>;
  const cleanups: Array<() => unknown> = [];
  const CHECKPOINT = '## 1. 用户目标与关键请求\n- 指挥官两次问候主控\n## 5. 待跟进事项\n- 暂无';
  before(async () => {
    kernel = await startFlowKernel({ after: (fn: () => unknown) => { cleanups.push(fn); } }, {
      script: {
        reply: { text: '你好，我是主控。' },
        plan: { markdown: '## 技能方案', tasks: [task('skilled', 'src/skilled.ts')] },
        workers: [{ match: 'mention.txt', write: { 'mention.txt': '点名写入\n' }, lines: ['已写入 mention.txt'] }],
      },
    });
    events = await kernel.ws<any>();
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) })).status, 200);
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  async function newSession(title: string): Promise<string> {
    const created = await kernel.api<any>('POST /api/sessions', { body: { title, workspacePath: kernel.workspace } });
    assert.equal(created.status, 201, JSON.stringify(created.body));
    return created.body.session.session.id;
  }
  async function send(sessionId: string, content: string, extra: Record<string, unknown> = {}) {
    return kernel.api<any>('POST /api/sessions/{id}/messages', { params: { id: sessionId }, body: { content, ...extra } });
  }
  // The answer is created after the question, so an earlier answer in the event buffer never matches.
  function answered(sessionId: string, after: number, timeoutMs = 60_000) {
    return events.waitFor('MESSAGE_UPDATED', e => e.message.sessionId === sessionId && e.message.type === 'EXECUTION_FEEDBACK' &&
      e.message.streaming === false && e.message.timestamp >= after, timeoutMs);
  }

  it('light chat is answered by the supervisor in one streamed message, without a plan', { timeout: 90_000 }, async () => {
    const sessionId = await newSession('直接回答');
    const plansBefore = kernel.calls().filter(c => c.event === 'plan').length;
    const sent = await send(sessionId, '你好');
    assert.equal(sent.status, 201);
    const placeholder = await events.waitFor('MESSAGE_ADDED', e => e.message.sessionId === sessionId && e.message.type === 'EXECUTION_FEEDBACK');
    assert.equal(placeholder.message.streaming, true);
    assert.equal(placeholder.message.content, '');
    const done = await answered(sessionId, sent.body.message.timestamp);
    assert.equal(done.message.id, placeholder.message.id);
    assert.equal(done.message.content, '你好，我是主控。');
    await events.waitFor('SESSION_UPDATED', e => e.session.id === sessionId && e.session.planStatus === 'COMPLETED' && e.session.progress === 100);
    assert.equal(kernel.calls().filter(c => c.event === 'plan').length, plansBefore, 'no plan was asked for');
    assert.ok(kernel.calls().some(c => c.event === 'reply'), 'the supervisor CLI answered');
  });

  it('a status question with no answer from the supervisor gets the status report', { timeout: 90_000 }, async () => {
    const sessionId = await newSession('进度追问');
    kernel.setScript({ reply: { text: '' } });
    const sent = await send(sessionId, '刚才的任务完成了吗？');
    assert.equal(sent.status, 201);
    const done = await answered(sessionId, sent.body.message.timestamp);
    assert.equal(done.message.content, '当前会话还没有派发过任务或待确认方案；如果你需要我处理某项工作，请直接说明具体目标。');
    await events.waitFor('SESSION_UPDATED', e => e.session.id === sessionId && e.session.planStatus === 'COMPLETED');
  });

  it('/compact folds older messages into the checkpoint and reports it; with little history it says so', { timeout: 120_000 }, async () => {
    const sessionId = await newSession('压缩记忆');
    kernel.setScript({ reply: { text: '你好，我是主控。' } });
    const first = await send(sessionId, '/compact');
    assert.equal(first.status, 201);
    const none = await events.waitFor('MESSAGE_ADDED', e => e.message.sessionId === sessionId && e.message.type === 'EXECUTION_FEEDBACK');
    assert.equal(none.message.content, 'ℹ️ 当前会话共有 `1` 条有效对话，尚无需额外压缩（已全部保留在最近完整原文窗口内）。');
    await events.waitFor('SESSION_UPDATED', e => e.session.id === sessionId && e.session.planStatus === 'COMPLETED' && e.session.progress === 100);
    for (const text of ['你好', '再问候一次']) {
      const sent = await send(sessionId, text);
      await answered(sessionId, sent.body.message.timestamp);
    }
    kernel.setScript({ reply: { text: CHECKPOINT } });
    const sent = await send(sessionId, '/compact');
    const report = await events.waitFor('MESSAGE_ADDED', e => e.message.sessionId === sessionId && e.message.type === 'EXECUTION_FEEDBACK' &&
      e.message.timestamp >= sent.body.message.timestamp && e.message.content.startsWith('✅'), 60_000);
    // 7 relevant messages: /compact and its report, two questions and their answers, and this /compact.
    const lines = report.message.content.split('\n');
    assert.equal(lines[0], '✅ **已完成结构化上下文检查点压缩（5 段式 Checkpoint）**');
    assert.equal(lines[1], `- **本次归档消息**：共压缩 \`2\` 条早期对话（保留最近 \`5\` 条完整原文，检查点 \`${CHECKPOINT.length}\` 字符）`);
    assert.equal(lines.slice(4).join('\n'), CHECKPOINT);
    const session = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } });
    assert.equal(session.body.session.session.rollingSummary, CHECKPOINT);
    assert.equal(session.body.session.session.summarizedCount, 2);
    const again = await kernel.api<any>('POST /api/sessions/{id}/compact', { params: { id: sessionId } });
    assert.equal(again.status, 200);
    assert.equal(again.body.compacted, true);
    assert.equal(again.body.totalRelevant, 8);
  });

  it('a skill the project has not granted is refused with 409; once granted it is named on the message and the plan', { timeout: 120_000 }, async () => {
    const sessionId = await newSession('点名技能');
    const created = await kernel.api<any>('POST /api/skills', { body: { name: 'parity-skill', description: '对齐', content: '# 对齐技能\n先写测试。' } });
    assert.equal(created.status, 200);
    const refused = await send(sessionId, '/skill:parity-skill 请在 src/skilled.ts 中实现功能');
    assert.equal(refused.status, 409);
    assert.equal(refused.body.error, '本项目未启用该技能，请在 Skill / MCP 核对授权。');
    assert.equal((await send(sessionId, '请实现功能', { skillName: 'no-such-skill' })).status, 409);
    const catalog = await kernel.api<any>('GET /api/sessions/{id}/plugins', { params: { id: sessionId } });
    const item = catalog.body.items.find((i: { kind: string; label: string }) => i.kind === 'skill' && i.label === 'parity-skill');
    assert.ok(item, 'the catalog lists the skill');
    const granted = await kernel.api<any>('PATCH /api/sessions/{id}/plugins', { params: { id: sessionId }, body: { id: item.id, enabled: true, revision: item.revision, confirmed: true } });
    assert.equal(granted.status, 200);
    kernel.setScript({ plan: { markdown: '## 技能方案', tasks: [task('skilled', 'src/skilled.ts')] } });
    const sent = await send(sessionId, '/skill:parity-skill 请在 src/skilled.ts 中实现功能');
    assert.equal(sent.status, 201);
    assert.equal(sent.body.message.skillUsed, 'parity-skill');
    const card = await events.waitFor('MESSAGE_UPDATED', e => e.message.sessionId === sessionId && e.message.type === 'PLAN_APPROVAL_CARD', 90_000);
    assert.equal(card.message.planPayload.skillName, 'parity-skill');
    assert.equal(card.message.skillUsed, 'parity-skill', 'the card message names the skill too');
    const after = await kernel.api<any>('GET /api/sessions/{id}/plugins', { params: { id: sessionId } });
    assert.ok(after.body.items.find((i: { id: string }) => i.id === item.id).calls >= 1, 'the skill use is counted');
  });

  it('@member sends the message straight to that member, without a plan', { timeout: 120_000 }, async () => {
    const sessionId = await newSession('点名派发');
    const plansBefore = kernel.calls().filter(c => c.event === 'plan').length;
    kernel.setScript({ workers: [{ match: 'mention.txt', write: { 'mention.txt': '点名写入\n' }, lines: ['已写入 mention.txt'] }] });
    const sent = await send(sessionId, `@${WORKER} 在工作区根目录写入 mention.txt`);
    assert.equal(sent.status, 201);
    await events.waitFor('SESSION_UPDATED', e => e.session.id === sessionId && e.session.planStatus === 'EXECUTING');
    const running = await events.waitFor('THREAD_UPDATED', e => e.thread.sessionId === sessionId && e.thread.agentId === WORKER, 60_000);
    assert.equal(running.thread.title, '在工作区根目录写入 mention.txt');
    await until(() => kernel.calls().some(c => c.event === 'worker' && c.match === 'mention.txt'), 'the worker ran');
    assert.equal(kernel.calls().filter(c => c.event === 'plan').length, plansBefore, 'no plan was asked for');
  });

  it('a worker asked to write a file is told how its delivery will be checked', { timeout: 120_000 }, async () => {
    const sessionId = await newSession('交付要求');
    const hint = '[交付落地验收要求]\n完成后系统将自动核验以下交付项：\n- 必须将目标文件/代码改动真实写入工作区磁盘，不能只停留在口头方案';
    kernel.setScript({ workers: [{ match: hint, write: { 'hint.txt': '按要求写入\n' }, lines: ['已写入 hint.txt'] }] });
    const sent = await send(sessionId, `@${WORKER} 在工作区根目录写入 hint.txt`);
    assert.equal(sent.status, 201);
    await until(() => kernel.calls().some(c => c.event === 'worker' && c.match === hint), 'the worker prompt carried the delivery hint', 60_000);
  });

  it('no event seen on the socket broke the schema', () => {
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});

// A plan of more than twelve tasks runs in stages; a merged stage offers the next one
// (offerNextPlanStage). The first run only collects the consent for the workspace's test command.
describe('staged plans', () => {
  let kernel: FlowKernel;
  let events: EventSocket<any>;
  const cleanups: Array<() => unknown> = [];
  // Each worker is matched by a token of its own task text, as the prompt also lists the sibling files.
  // The tasks form a chain, so one member runs at a time and none spills over to a member whose CLI
  // takes its prompt another way.
  const files = Array.from({ length: 13 }, (_, i) => `stage/f${String(i + 1).padStart(2, '0')}.txt`);
  const spec = (i: number) => `第${i + 1}号：在工作区根目录创建 ${files[i]}，内容为一行文字。`;
  const workers = files.map((file, i) => ({ match: `第${i + 1}号：`, write: { [file]: file + '\n' }, lines: ['已写入 ' + file] }));
  before(async () => {
    kernel = await startFlowKernel({ after: (fn: () => unknown) => { cleanups.push(fn); } }, {
      script: { plan: { markdown: '## 准备', tasks: [task('first', 'stage/first.txt', { executionSpec: '首个任务：在工作区根目录创建 stage/first.txt。' })] },
        workers: [{ match: '首个任务：', write: { 'stage/first.txt': 'first\n' }, lines: ['已写入'] }, ...workers] },
    });
    events = await kernel.ws<any>();
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) })).status, 200);
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  it('a merged stage offers the next stage as a new plan card that starts from the merged commit', { timeout: 300_000 }, async () => {
    const created = await kernel.api<any>('POST /api/sessions', { body: { title: '分阶段', workspacePath: kernel.workspace } });
    const sessionId = created.body.session.session.id;
    const setup = await requestPlan(kernel, events as EventSocket<PlanCardEvent>, sessionId);
    const setupId = setup.message.planPayload.planId;
    assert.equal((await kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId }, body: { planId: setupId, messageId: setup.message.id } })).status, 200);
    const pending = await until(async () => {
      const commands = await kernel.api<any>('GET /api/workspace-commands', { query: { workspacePath: kernel.workspace } });
      return (commands.body.requests ?? []).find((r: { status: string }) => r.status === 'pending');
    }, 'the test command waits for consent', 120_000);
    assert.equal((await kernel.api<any>('POST /api/workspace-commands/{id}/decision', {
      params: { id: pending.id }, body: { decision: 'approve', contentHash: pending.contentHash } })).status, 200);
    await until(async () => (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } })).body.session.session.planStatus !== 'EXECUTING' || undefined,
      'the setup run ended', 60_000);
    assert.ok(!events.events.some(e => e.type === 'MESSAGE_ADDED' && e.message.planPayload?.previousPlanId === setupId), 'an unmerged run offers no stage');

    kernel.setScript({ plan: { markdown: '## 分阶段方案', tasks: files.map((file, i) => task('s' + (i + 1), file, { executionSpec: spec(i), dependsOn: i ? ['s' + i] : [] })) }, workers });
    const card = await requestPlan(kernel, events as EventSocket<PlanCardEvent>, sessionId);
    const plan = card.message.planPayload as any;
    assert.equal(plan.proposedTasks.length, 12);
    assert.equal(plan.remainingStages.length, 1);
    assert.equal(plan.planningInfo.stage, 1);
    assert.equal((await kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId }, body: { planId: plan.planId, messageId: card.message.id } })).status, 200);
    const offered = await events.waitFor('MESSAGE_ADDED', e => e.message.sessionId === sessionId && e.message.planPayload?.previousPlanId === plan.planId, 150_000);
    const next = offered.message.planPayload;
    assert.equal(offered.message.type, 'PLAN_APPROVAL_CARD');
    assert.equal(next.status, 'PENDING');
    assert.equal(next.planningInfo.stage, 2);
    assert.deepEqual(next.remainingStages, []);
    assert.equal(next.originMessageId, plan.originMessageId);
    assert.equal(next.previousStageSha, kernel.git('rev-parse', 'HEAD'));
    assert.deepEqual(next.proposedTasks.map((t: { targetFiles: string[] }) => t.targetFiles[0]), [files[12]]);
    await events.waitFor('SESSION_UPDATED', e => e.session.id === sessionId && e.session.planStatus === 'AWAITING_PLAN_APPROVAL');
    const detail = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } });
    assert.equal(detail.body.session.messages.filter((m: any) => m.planPayload?.previousPlanId === plan.planId).length, 1, 'offered once');
  });

  it('no event seen on the socket broke the schema', () => {
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});
