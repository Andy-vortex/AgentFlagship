import assert from 'node:assert/strict';
import test from 'node:test';
import type { AgentInfo, ChatMessage, DeliveryReceipt, ThreadNode } from '@agent-office/shared';
import { deskSignals } from '../../src/utils/deskSignals.ts';
import { readFileSync } from 'node:fs';
import {
  ACTIVITY_LABEL, PHASE_LABEL, STATUS_ICON, deriveMembers, lineBesideStatus, describeChanges, describeRoom, memberStatus, screenToneFor, statusSnapshot, zoneFor,
  type Activity, type MemberInput, type OfficeMember, type Phase,
} from '../../src/office3d/logic/members.ts';
import { memberPresence } from '../../src/utils/teamVoice.ts';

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
  assert.deepEqual(members.map(m => [m.id, m.activity, m.line]), [['codex', 'resting', null]]);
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
  assert.deepEqual([m.activity, m.line], ['resting', '做完了']);
});

test('a member whose tool is unavailable is absent even with threads; offline shows an old snapshot without lines', () => {
  const absent = deriveMembers(input({ agents: [agent('deepseek', { installed: false, kind: 'api' })], threads: [thread('z', 'deepseek', 'RUNNING')] }));
  assert.equal(absent[0].activity, 'absent');
  assert.equal(absent[0].line, null);
  const offline = deriveMembers(input({ agents: [agent('codex')], threads: [thread('o', 'codex', 'RUNNING')], connected: false }));
  assert.equal(offline[0].activity, 'offline');
  assert.equal(offline[0].line, null);
});

test('a kernel overlay for work outside the visible threads: without a title too it is at work, as the left rail says, and no title is made up', () => {
  const titled = deriveMembers(input({ agents: [agent('qwen', { status: 'RUNNING', currentTaskTitle: '整理接口文档' })] }));
  assert.deepEqual([titled[0].activity, titled[0].line], ['working', '整理接口文档']);
  const blank = deriveMembers(input({ agents: [agent('qwen', { status: 'RUNNING', currentTaskTitle: '  ' })] }));
  assert.deepEqual([blank[0].activity, blank[0].line, blank[0].doing], ['working', null, '在忙别的对话里的事']);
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

// ---- Phases: 验收中 / 返工中 / 出错了 (design stage4-5 §2.3, block B4) ----

const PHASE_CASES: ReadonlyArray<readonly [
  string, string, Parameters<typeof thread>, Activity, Phase, string | null,
  ReturnType<typeof memberStatus>, string, string, string | null, string | null, string | null, boolean,
]> = [
  ['a thread under review: working, phase reviewing, 验收中 with the search icon, goes to the meeting table, blue screen',
    'codex', ['r', 'codex', 'REVIEWING', { title: '检查重复预约', latestLine: '正在抓取 Diff 并进行质量验收...' }],
    'working', 'reviewing', null, { key: 'reviewing', icon: 'search', label: '验收中', wait: false }, 'meeting', 'blue', '检查重复预约', '「检查重复预约」做完了，在验收', 'r', false],
  ['a thread being reworked: working, phase reworking, 返工中 with the repeat icon, stays at the desk, amber screen',
    'codex', ['w', 'codex', 'REWORKING', { title: '检查重复预约', attempt: 2 }],
    'working', 'reworking', null, { key: 'reworking', icon: 'repeat', label: '返工中', wait: false }, 'desks', 'amber', null, '正在返工「检查重复预约」', null, true],
  ['a failed thread: waits for the user, phase failed, 出错了 with the alert icon, at the board, red screen',
    'gemini', ['f', 'gemini', 'FAILED'],
    'waitingUser', 'failed', 'thread', { key: 'failed', icon: 'alert', label: '出错了', wait: true }, 'board', 'red', '执行异常，等你看看', null, null, false],
];

for (const [name, agentId, threadArgs, activity, phase, actionType, status, zone, screen, line, doing, threadId, noReworkCount] of PHASE_CASES) {
  test(name, () => {
    const [m] = deriveMembers(input({ agents: [agent(agentId)], threads: [thread(...threadArgs)] }));
    assert.equal(m.activity, activity);
    assert.equal(m.phase, phase);
    if (actionType) assert.equal(m.action?.type, actionType);
    assert.deepEqual(memberStatus(m), status);
    assert.equal(zoneFor(m), zone);
    assert.equal(screenToneFor(m), screen);
    if (line !== null) assert.equal(m.line, line);
    if (doing !== null) assert.equal(m.doing, doing);
    if (threadId !== null) assert.equal(m.threadId, threadId);
    if (noReworkCount) assert.ok(!/第\s*\d+\s*次/.test(`${m.line}${m.doing}${memberStatus(m).label}`), 'no rework count is shown (world rulings §26)');
  });
}

test('a receipt that waits for the user wins over a thread in review or rework, without a phase', () => {
  const deliveries = [{ sessionId: S, runId: 'run-1', revision: 1, attention: true, reason: 'AWAITING_MERGE' }] as unknown as DeliveryReceipt[];
  for (const status of ['REVIEWING', 'REWORKING'] as const) {
    const [m] = deriveMembers(input({ agents: [agent('codex')], threads: [thread('x', 'codex', status)], deliveries }));
    assert.equal(m.activity, 'waitingUser', status);
    assert.equal(m.phase, undefined, status);
    assert.equal(m.action?.type, 'receipt', status);
    assert.equal(memberStatus(m).label, '等你', status);
  }
});

test('running, dispatching, queued, resting, absent and offline members have no phase', () => {
  const threads = [thread('a', 'codex', 'RUNNING'), thread('b', 'gemini', 'DISPATCHING'), thread('c', 'qwen', 'PENDING'),
    thread('d', 'kimi', 'DONE'), thread('e', 'aider', 'RUNNING')];
  const agents = [agent('codex'), agent('gemini'), agent('qwen'), agent('kimi'), agent('aider', { installed: false })];
  for (const m of deriveMembers(input({ agents, threads }))) assert.equal(m.phase, undefined, m.id);
  for (const m of deriveMembers(input({ agents, threads, connected: false }))) assert.equal(m.phase, undefined, m.id);
  // A thread in review seen while the kernel is away is an old snapshot: offline, not 验收中.
  const [old] = deriveMembers(input({ agents: [agent('codex')], threads: [thread('r', 'codex', 'REVIEWING')], connected: false }));
  assert.deepEqual([old.activity, old.phase], ['offline', undefined]);
});

test('every state has one word, one icon, one area and one screen colour', () => {
  const rows: Array<[Activity, Phase | undefined, string, string, string, string]> = [
    ['working', undefined, '在做', 'keyboard', 'desks', 'brand'],
    ['working', 'reviewing', '验收中', 'search', 'meeting', 'blue'],
    ['working', 'accepting', '在验收', 'checks', 'meeting', 'blue'],
    ['working', 'reworking', '返工中', 'repeat', 'desks', 'amber'],
    ['waitingUser', undefined, '等你', 'hourglass', 'board', 'dim'],
    ['waitingUser', 'failed', '出错了', 'alert', 'board', 'red'],
    ['waitingColleague', undefined, '等同事', 'ellipsis', 'desks', 'dim'],
    ['resting', undefined, '歇着', 'coffee', 'lounge', 'off'],
    ['offline', undefined, '离线', 'unplugged', 'desks', 'off'],
    ['absent', undefined, '不在', 'door', 'none', 'off'],
  ];
  for (const [activity, phase, label, icon, zone, screen] of rows) {
    const m = { activity, phase };
    const s = memberStatus(m);
    assert.deepEqual([s.label, s.icon, zoneFor(m), screenToneFor(m)], [label, icon, zone, screen], `${activity}/${phase}`);
    assert.equal(s.wait, activity === 'waitingUser');
  }
  const labels = [...Object.values(ACTIVITY_LABEL), ...Object.values(PHASE_LABEL)];
  assert.equal(new Set(labels).size, labels.length, 'no two states share a word');
  const icons = Object.values(STATUS_ICON);
  assert.equal(new Set(icons).size, icons.length, 'no two states share an icon');
});

test('name tag, card, keyboard list, fallback list and roster all name the state through memberStatus', () => {
  const read = (p: string) => readFileSync(new URL(p, import.meta.url), 'utf8');
  const views = {
    tag: read('../../src/office3d/ui/TagLayer.tsx'),
    card: read('../../src/office3d/ui/MemberCard.tsx'),
    lists: read('../../src/office3d/ui/Lists.tsx'),
    roster: read('../../src/components/OfficeDirectoryView.tsx'),
  };
  for (const [name, src] of Object.entries(views)) {
    assert.ok(!/ACTIVITY_LABEL|PHASE_LABEL/.test(src), `${name} reads a label table directly instead of memberStatus`);
    assert.ok(/StatusBadge|memberStatus/.test(src), `${name} does not use the shared state word`);
  }
  // The roster no longer shows the kernel's own agent status words next to a member.
  assert.ok(!/getAgentStatusMeta/.test(views.roster));
  // Keyboard list and fallback list: both through memberStatus (label() and StatusBadge).
  assert.match(views.lists, /memberStatus\(m\)\.label/);
  assert.match(views.lists, /<StatusBadge member=\{m\} className="o3d-chip" \/>/);
});

// ---- Screen reader: only changes ----

const member = (id: string, activity: Activity, phase?: Phase): OfficeMember =>
  ({ id, mentionName: id, toolName: id.toUpperCase(), isSupervisor: false, activity, phase, line: null, doing: '', detail: null });

test('the screen reader hears only what changed, grouped by state', () => {
  const before = statusSnapshot([member('a', 'working'), member('b', 'working'), member('c', 'resting')]);
  assert.equal(describeChanges(before, before), '', 'nothing changed, nothing is said');
  const after = statusSnapshot([member('a', 'working', 'reviewing'), member('b', 'waitingUser', 'failed'), member('c', 'resting')]);
  assert.equal(describeChanges(before, after), 'A：验收中；B：出错了。');
  const offline = statusSnapshot([member('a', 'offline'), member('b', 'offline'), member('c', 'offline')]);
  assert.equal(describeChanges(after, offline), 'A、B、C：离线。', 'a dropped connection is one phrase');
});

test('the screen reader hears arrivals and departures; absent members are not in the room', () => {
  const before = statusSnapshot([member('a', 'working'), member('b', 'resting')]);
  const after = statusSnapshot([member('a', 'working'), member('b', 'absent'), member('d', 'working', 'reworking')]);
  assert.equal(after.has('b'), false);
  assert.equal(describeChanges(before, after), 'D：返工中；B离开了办公室。');
  // A change that came back within the same window says nothing.
  assert.equal(describeChanges(before, statusSnapshot([member('a', 'working'), member('b', 'resting')])), '');
});

test('screen colour: six tones while connected, always dark while offline or absent', () => {
  // One online state per tone; the same state once disconnected (offline) or gone (absent).
  const online: Array<[Activity, Phase | undefined, string]> = [
    ['working', undefined, 'brand'],
    ['waitingColleague', undefined, 'dim'],
    ['working', 'reviewing', 'blue'],
    ['working', 'reworking', 'amber'],
    ['waitingUser', 'failed', 'red'],
    ['resting', undefined, 'off'],
  ];
  assert.equal(new Set(online.map(r => r[2])).size, 6, 'all six tones are covered');
  for (const [activity, phase, tone] of online) {
    assert.equal(screenToneFor({ activity, phase }), tone, `${activity}/${phase}`);
    for (const gone of ['offline', 'absent'] as const) {
      assert.equal(screenToneFor({ activity: gone, phase }), 'off', `${gone}/${phase} (was ${tone})`);
      // The name tag still says where they stopped.
      if (phase) assert.equal(memberStatus({ activity: gone, phase }).label, PHASE_LABEL[phase], `${gone}/${phase} label`);
    }
  }
});

// ---- P3a: the state word once, and the same state as the roster ----

test('the line beside the state word never repeats it', () => {
  const cases: ReadonlyArray<[Parameters<typeof lineBesideStatus>[0], string | null]> = [
    [{ activity: 'resting', line: '歇着' }, null],
    [{ activity: 'resting', line: '做完了，歇着' }, '做完了'],
    [{ activity: 'resting', line: '歇着，喝口水' }, '喝口水'],
    [{ activity: 'working', line: '实现预约接口' }, '实现预约接口'],
    [{ activity: 'working', phase: 'reviewing', line: '验收中' }, null],
    [{ activity: 'resting', line: '  ' }, null],
  ];
  for (const [m, expected] of cases) assert.equal(lineBesideStatus(m), expected);
  // Every line deriveMembers makes, beside its own state word: the word is not said twice.
  const threads = [thread('a', 'codex', 'DONE'), thread('b', 'gemini', 'PENDING'), thread('c', 'qwen', 'RUNNING')];
  const all = deriveMembers(input({ agents: [agent('claude'), agent('codex'), agent('gemini'), agent('qwen'), agent('kimi')], supervisorAgentId: 'claude', threads }));
  for (const m of all) {
    const line = lineBesideStatus(m);
    assert.ok(!line || !line.includes(memberStatus(m).label), m.id + ': ' + line);
  }
});

test('the supervisor waits for the team whenever others still have work and it has none, as the roster says', () => {
  // The screenshot run's STATES office: no plan in the session (plan status IDLE), the others busy or queued.
  const agents = [agent('claude'), agent('codex'), agent('gemini')];
  const threads = [thread('w', 'codex', 'RUNNING'), thread('q', 'gemini', 'PENDING')];
  const [lead] = deriveMembers(input({ agents, supervisorAgentId: 'claude', planStatus: 'IDLE', threads }));
  assert.equal(lead.id, 'claude');
  assert.deepEqual([lead.activity, lead.line], ['waitingColleague', '等大家做完']);
  const roster = memberPresence({ agent: agents[0], isLeader: true, latestThreads: threads, officeMember: undefined });
  assert.equal(roster.sentence, '活分下去了，我在等大家交差');
  // Everyone done: both say the supervisor is free.
  const done = [thread('d', 'codex', 'DONE')];
  const [free] = deriveMembers(input({ agents, supervisorAgentId: 'claude', planStatus: 'EXECUTING', threads: done }));
  assert.equal(free.activity, 'resting');
  assert.notEqual(memberPresence({ agent: agents[0], isLeader: true, latestThreads: done, officeMember: undefined }).sentence, '活分下去了，我在等大家交差');
});

test('left rail memberPresence follows deriveMembers for pending approval, attention receipt and planning', () => {
  const agents = [agent('claude'), agent('codex')];
  const approvalAction = {
    type: 'approval' as const,
    sessionId: 's1',
    messageId: 'm1',
    key: 'plan:m1:0',
    label: '待审批',
    detail: '实现预约接口',
  };
  const [lead] = deriveMembers(input({
    agents,
    supervisorAgentId: 'claude',
    planStatus: 'IDLE',
    signals: { actions: [approvalAction], byThread: new Map(), accepting: new Set<string>() },
  }));
  assert.equal(lead.activity, 'waitingUser');
  const leadPresence = memberPresence({ agent: agents[0], isLeader: true, latestThreads: [], officeMember: lead });
  assert.equal(leadPresence.tone, 'waiting');
  assert.equal(leadPresence.sentence, '方案写好了，等你点头');

  const doneThread = thread('t1', 'codex', 'DONE');
  const receiptAction = {
    type: 'receipt' as const,
    sessionId: 's1',
    runId: 'r1',
    key: 'run:r1:1',
    label: '待合入',
    detail: '批次 r1',
  };
  const [, worker] = deriveMembers(input({
    agents,
    supervisorAgentId: 'claude',
    threads: [doneThread],
    signals: { actions: [receiptAction], byThread: new Map([['t1', { label: '待合入', action: receiptAction }]]), accepting: new Set<string>() },
  }));
  assert.equal(worker.activity, 'waitingUser');
  const workerPresence = memberPresence({ agent: agents[1], isLeader: false, latestThreads: [doneThread], officeMember: worker });
  assert.equal(workerPresence.tone, 'waiting');
  assert.match(workerPresence.sentence, /待合入/);
  assert.equal(workerPresence.threadId, 't1');

  const [planningLead] = deriveMembers(input({
    agents,
    supervisorAgentId: 'claude',
    planStatus: 'PLANNING',
  }));
  assert.equal(planningLead.activity, 'working');
  const planningPresence = memberPresence({ agent: agents[0], isLeader: true, latestThreads: [], officeMember: planningLead });
  assert.equal(planningPresence.tone, 'working');
  assert.equal(planningPresence.sentence, '我在想怎么拆这件事');
});

test('members: taskTitle, waitingFor and planning come from the same data as the line', () => {
  const [working] = deriveMembers(input({
    agents: [agent('codex')],
    threads: [thread('t1', 'codex', 'RUNNING', { title: '  整理登录页的表单校验  ' })],
  }));
  assert.equal(working.taskTitle, '整理登录页的表单校验');
  assert.equal(working.line, '整理登录页的表单校验');
  assert.equal(working.waitingFor, undefined);
  assert.equal(working.planning, undefined);

  const singleQueue = deriveMembers(input({
    agents: [agent('codex'), agent('gemini')],
    threads: [thread('a', 'gemini', 'RUNNING'), thread('b', 'codex', 'PENDING', { title: '接力任务' })],
  })).find(m => m.id === 'codex')!;
  assert.equal(singleQueue.waitingFor, 'GEMINI CLI');
  assert.equal(singleQueue.taskTitle, '接力任务');
  assert.equal(singleQueue.line, '等 GEMINI CLI 做完');

  const multiQueue = deriveMembers(input({
    agents: [agent('codex'), agent('gemini'), agent('qwen')],
    threads: [thread('a', 'gemini', 'RUNNING'), thread('b', 'qwen', 'RUNNING'), thread('c', 'codex', 'PENDING', { title: '多人后排队' })],
  })).find(m => m.id === 'codex')!;
  assert.equal(multiQueue.waitingFor, undefined);
  assert.equal(multiQueue.line, '排队中');

  const [planning] = deriveMembers(input({
    agents: [agent('claude')],
    supervisorAgentId: 'claude',
    planStatus: 'PLANNING',
  }));
  assert.equal(planning.planning, true);
  assert.equal(planning.line, '在想方案');
  assert.equal(planning.taskTitle, undefined);

  const [resting] = deriveMembers(input({ agents: [agent('codex')] }));
  assert.equal(resting.taskTitle, undefined);
  assert.equal(resting.waitingFor, undefined);
  assert.equal(resting.planning, undefined);
});
