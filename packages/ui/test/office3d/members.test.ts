import assert from 'node:assert/strict';
import test from 'node:test';
import type { AgentInfo, ChatMessage, DeliveryReceipt, ThreadNode } from '@agent-office/shared';
import { deskSignals } from '../../src/utils/deskSignals.ts';
import { deriveMembers, describeRoom, type MemberInput } from '../../src/office3d/logic/members.ts';

const S = 'session-1';

function agent(id: string, extra: Partial<AgentInfo> = {}): AgentInfo {
  return { id, name: id, displayName: id.toUpperCase() + ' CLI', kind: 'cli', installed: true, status: 'IDLE',
    isSupervisor: false, progress: 0, ...extra } as AgentInfo;
}

let clock = 1000;
function thread(id: string, agentId: string, status: ThreadNode['status'], extra: Partial<ThreadNode> = {}): ThreadNode {
  clock += 10;
  return { id, sessionId: S, runId: 'run-1', agentId, agentName: agentId.toUpperCase() + ' CLI', title: '任务 ' + id, status,
    progress: 0, executionSpec: '', targetFiles: [], attachments: [], latestLine: '', logSnapshot: '', attempt: 1, maxAttempts: 3,
    createdAt: clock, updatedAt: clock, ...extra } as ThreadNode;
}

function input(over: Partial<MemberInput> & { messages?: ChatMessage[]; deliveries?: DeliveryReceipt[] } = {}): MemberInput {
  const threads = over.threads ?? [];
  const connected = over.connected ?? true;
  return {
    agents: over.agents ?? [],
    threads,
    supervisorAgentId: over.supervisorAgentId,
    planStatus: over.planStatus ?? 'IDLE',
    connected,
    signals: over.signals ?? deskSignals(S, over.messages ?? [], threads, over.deliveries ?? [], connected),
  };
}

test('an installed member without work rests; a member with nothing installed and no work is not in the office', () => {
  const members = deriveMembers(input({ agents: [agent('codex'), agent('aider', { installed: false })] }));
  assert.deepEqual(members.map(m => [m.id, m.activity, m.line]), [['codex', 'resting', '歇着']]);
});

test('a running thread puts its member at the desk working, saying the title of the step', () => {
  const t = thread('t1', 'codex', 'RUNNING', { title: '把登录表单改成手机号验证码登录', latestLine: '正在修改 src/pages/Login.tsx' });
  const [m] = deriveMembers(input({ agents: [agent('codex')], threads: [t] }));
  assert.equal(m.activity, 'working');
  assert.equal(m.line, '把登录表单改成手机号验证码登录');
  assert.equal(m.threadId, 't1');
  assert.equal(m.detail, '正在修改 src/pages/Login.tsx');
  assert.match(m.doing, /^正在做「/);
});

test('one person per member: the running thread describes them, not the queued one', () => {
  const run = thread('a', 'codex', 'RUNNING');
  const queued = thread('b', 'codex', 'PENDING');
  const members = deriveMembers(input({ agents: [agent('codex')], threads: [queued, run] }));
  assert.equal(members.length, 1);
  assert.equal(members[0].threadId, 'a');
});

test('a queued thread waits for the colleague who is working in the same run', () => {
  const threads = [thread('a', 'gemini', 'RUNNING'), thread('b', 'codex', 'PENDING')];
  const members = deriveMembers(input({ agents: [agent('codex'), agent('gemini')], threads }));
  const codex = members.find(m => m.id === 'codex')!;
  assert.equal(codex.activity, 'waitingColleague');
  assert.equal(codex.line, '等 GEMINI CLI 做完');
});

test('a queued thread with nobody working says only that it is queued', () => {
  const members = deriveMembers(input({ agents: [agent('codex')], threads: [thread('b', 'codex', 'PENDING')] }));
  assert.equal(members[0].activity, 'waitingColleague');
  assert.equal(members[0].line, '排队中');
});

test('a failed thread waits for the user and carries the desk action that opens it', () => {
  const t = thread('f', 'codex', 'FAILED');
  const [m] = deriveMembers(input({ agents: [agent('codex')], threads: [t] }));
  assert.equal(m.activity, 'waitingUser');
  assert.equal(m.action?.type, 'thread');
  assert.equal(m.line, '执行异常，等你看看');
});

test('a receipt that needs attention waits for the user with the receipt label', () => {
  const t = thread('d', 'codex', 'DONE');
  const deliveries = [{ sessionId: S, runId: 'run-1', revision: 1, attention: true, reason: 'AWAITING_MERGE' }] as unknown as DeliveryReceipt[];
  const [m] = deriveMembers(input({ agents: [agent('codex')], threads: [t], deliveries }));
  assert.equal(m.activity, 'waitingUser');
  assert.equal(m.action?.type, 'receipt');
  assert.equal(m.line, '待合入，等你处理');
});

test('the supervisor waits for the user while a plan waits for approval', () => {
  const messages = [{ id: 'm1', sessionId: S, type: 'PLAN_APPROVAL_CARD', planPayload: { planId: 'p', status: 'PENDING',
    revisionCount: 0, proposedTasks: [{ title: '第一步' }] } }] as unknown as ChatMessage[];
  const members = deriveMembers(input({ agents: [agent('claude'), agent('codex')], supervisorAgentId: 'claude',
    planStatus: 'AWAITING_PLAN_APPROVAL', messages }));
  assert.equal(members[0].id, 'claude', 'supervisor first');
  assert.equal(members[0].activity, 'waitingUser');
  assert.equal(members[0].line, '方案等你确认');
  assert.equal(members[0].action?.type, 'approval');
});

test('the supervisor thinks while planning and waits for colleagues while the plan runs', () => {
  const planning = deriveMembers(input({ agents: [agent('claude')], supervisorAgentId: 'claude', planStatus: 'PLANNING' }));
  assert.deepEqual([planning[0].activity, planning[0].line], ['working', '在想方案']);
  const running = deriveMembers(input({ agents: [agent('claude'), agent('codex')], supervisorAgentId: 'claude',
    planStatus: 'EXECUTING', threads: [thread('x', 'codex', 'RUNNING')] }));
  assert.deepEqual([running[0].activity, running[0].line], ['waitingColleague', '等大家做完']);
  const done = deriveMembers(input({ agents: [agent('claude')], supervisorAgentId: 'claude', planStatus: 'EXECUTING' }));
  assert.equal(done[0].activity, 'resting', 'nothing to wait for: not shown waiting');
});

test('finished work rests and says so', () => {
  const [m] = deriveMembers(input({ agents: [agent('gemini')], threads: [thread('g', 'gemini', 'DONE')] }));
  assert.deepEqual([m.activity, m.line], ['resting', '做完了，歇着']);
});

test('a member whose tool is unavailable is absent even with threads; offline shows an old snapshot without lines', () => {
  const absent = deriveMembers(input({ agents: [agent('deepseek', { installed: false, kind: 'api' })], threads: [thread('z', 'deepseek', 'RUNNING')] }));
  assert.equal(absent[0].activity, 'absent');
  assert.equal(absent[0].line, null);
  const offline = deriveMembers(input({ agents: [agent('codex')], threads: [thread('o', 'codex', 'RUNNING')], connected: false }));
  assert.equal(offline[0].activity, 'offline');
  assert.equal(offline[0].line, null);
});

test('a kernel overlay for work outside the visible threads counts only with a title', () => {
  const titled = deriveMembers(input({ agents: [agent('qwen', { status: 'RUNNING', currentTaskTitle: '整理接口文档' })] }));
  assert.deepEqual([titled[0].activity, titled[0].line], ['working', '整理接口文档']);
  const blank = deriveMembers(input({ agents: [agent('qwen', { status: 'RUNNING', currentTaskTitle: '  ' })] }));
  assert.equal(blank[0].activity, 'resting');
});

test('blank thread titles never become filler text', () => {
  const [m] = deriveMembers(input({ agents: [agent('codex')], threads: [thread('t', 'codex', 'RUNNING', { title: '   ' })] }));
  assert.equal(m.line, null);
  assert.equal(m.doing, '正在做「这一步」');
});

test('the room description names who is where', () => {
  const members = deriveMembers(input({ agents: [agent('codex'), agent('gemini')], threads: [thread('a', 'gemini', 'RUNNING')] }));
  assert.equal(describeRoom(members), '办公室里有 2 位成员：CODEX CLI歇着，GEMINI CLI在做。');
  assert.equal(describeRoom([]), '办公室里现在没有人。');
});

test('the stand-in team for screenshots is read only from a whole number on the page global', async () => {
  const { demoTeam, teamOverride } = await import('../../src/office3d/logic/demoTeam.ts');
  assert.equal(teamOverride(undefined), null);
  assert.equal(teamOverride({}), null);
  assert.equal(teamOverride({ __AO_OFFICE3D_TEAM__: '8' }), null, 'a string is not taken');
  assert.equal(teamOverride({ __AO_OFFICE3D_TEAM__: 2.5 }), null);
  assert.equal(teamOverride({ __AO_OFFICE3D_TEAM__: -1 }), null);
  assert.equal(teamOverride({ __AO_OFFICE3D_TEAM__: 21 }), null);
  assert.equal(teamOverride({ __AO_OFFICE3D_TEAM__: 8 }), 8);
  assert.equal(teamOverride({ __AO_OFFICE3D_TEAM__: 20 }), 20, 'the 20 people the performance budget is measured at');
  for (const n of [0, 2, 8, 12, 20]) {
    const team = demoTeam(n);
    assert.equal(team.length, n);
    assert.equal(new Set(team.map(m => m.id)).size, n);
  }
  const kinds = new Set(demoTeam(8).map(m => m.activity));
  for (const a of ['working', 'resting', 'waitingUser'] as const) assert.ok(kinds.has(a), `a team of eight shows ${a}`);
});
