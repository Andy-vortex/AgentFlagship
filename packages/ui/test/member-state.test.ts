// What a member is at is decided once (utils/memberState.ts): each state that the kernel sends, the sign, its name and the sentence.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { test } from 'node:test';
import type { AgentInfo, ChatMessage, DeliveryReason, DeliveryReceipt, PlanStatus, ThreadNode } from '@agent-office/shared';
import { deriveMembers, lineBesideStatus, memberStatus, STATUS_ICON } from '../src/office3d/logic/members.ts';
import { doneBetween, newsCues } from '../src/office3d/logic/gestureCues.ts';
import { deskSignals } from '../src/utils/deskSignals.ts';
import { TONE_NAMES, memberNow, runNow, threadNow, type MemberTone } from '../src/utils/memberState.ts';
import { ASKING_LINES } from '../src/utils/shownStatus.ts';
import { memberPresence, workLine } from '../src/utils/teamVoice.ts';

const KERNEL = new URL('../../../crates/kernel/src/', import.meta.url);
const read = (file: string) => readFileSync(new URL(file, KERNEL), 'utf8').replaceAll('\r\n', '\n');
const kernel = read('orchestrator/dispatch.rs');
const NAMED = '等待指定成员 codex（未就绪或不具备所需执行能力），请检查设置后恢复或取消';
const ANOTHER = '没有开始，等你确认：你同意的是 CODEX · gpt-5-mini，现在用不了；现在可以用的是 CODEX · gpt-5-pro';

const agent = (id: string, more: Partial<AgentInfo> = {}) => ({ id, name: id, displayName: id.toUpperCase(), kind: 'cli', installed: true, status: 'IDLE', ...more }) as AgentInfo;
let at = 0;
const thread = (agentId: string, status: ThreadNode['status'], more: Partial<ThreadNode> = {}) => ({
  id: `t${++at}`, sessionId: 's', runId: 'r', title: '接口', agentId, agentName: agentId.toUpperCase(), status, progress: 0, latestLine: '', attempt: 1, maxAttempts: 3, createdAt: at, updatedAt: at, ...more,
}) as ThreadNode;
const receipt = (reason: DeliveryReason, more: Partial<DeliveryReceipt> = {}) => ({ sessionId: 's', runId: 'r', revision: 1, reason, attention: true, review: 'blocked', execution: 'incomplete', ...more }) as DeliveryReceipt;
const card = { id: 'm', sessionId: 's', type: 'PLAN_APPROVAL_CARD', planPayload: { planId: 'p', status: 'PENDING', revisionCount: 0, proposedTasks: [{ id: 'a', title: '接口' }] } } as unknown as ChatMessage;

/** A sentence of a scheduled task that was not begun by itself: it comes as a card like a plan, and is none. */
const held = { ...card, id: 'h', planPayload: { planId: 'h', status: 'PENDING', revisionCount: 0, originalGoal: '今天怎么样', proposedTasks: [], heldTurn: { reason: 'supervisor_not_read_only' } } } as unknown as ChatMessage;

interface Scene { lead?: Partial<AgentInfo>; codex?: Partial<AgentInfo>; threads?: ThreadNode[]; planStatus?: PlanStatus; receipts?: DeliveryReceipt[]; messages?: ChatMessage[] }
/** The left rail and the office on the same data, the way useTeam and useOfficeData ask. */
function look({ lead, codex, threads = [], planStatus = 'EXECUTING', receipts = [], messages = [] }: Scene) {
  const agents = [agent('claude', lead), agent('codex', codex), agent('gemini')];
  const office = deriveMembers({ agents, threads, supervisorAgentId: 'claude', planStatus, signals: deskSignals('s', messages, threads, receipts, true), connected: true });
  return Object.fromEntries(agents.map((a) => {
    const m = office.find((x) => x.id === a.id);
    return [a.id, { rail: memberPresence({ agent: a, isLeader: a.id === 'claude', latestThreads: threads, officeMember: m }), office: m! }];
  }));
}
/** The sign of the rail that belongs to what the office calls a member. The office is finer: it has two words more. */
const RAIL_OF: Record<string, MemberTone[]> = {
  working: ['working'], reworking: ['working'], reviewing: ['waitingOthers'], waitingColleague: ['waitingOthers'], waitingUser: ['waiting'], failed: ['failed'],
  accepting: ['working'], paused: ['paused'], partly: ['partly'], resting: ['done', 'idle'], absent: ['absent'],
};

const PART = { pids: [7], reason: 'x' };
const own = (status: ThreadNode['status'], more: Partial<ThreadNode> = {}): Scene => ({ threads: [thread('codex', status, more)] });
const STATES: [string, Scene, MemberTone, string | null, RegExp, string?][] = [
  ['queued for a place', own('PENDING', { latestLine: '等待可用工位' }), 'waitingOthers', '等同事', /^排着队，还没开始「接口」$/],
  ['queued behind another', own('PENDING', { latestLine: '等待前置任务交付' }), 'waitingOthers', '等同事', /^排着队/],
  ['the position does not allow it now, and the kernel looks again by itself', own('PENDING', { latestLine: '还没有开始：按组织架构不能派工。「文档」：职位不允许。正在做的任务结束后会再看一次' }), 'waitingOthers', '等同事', /^排着队/],
  ['the kernel looks again by itself', own('PENDING', { latestLine: '没有开始：读不到成员和路由设置。正在做的任务结束后会再看一次' }), 'waitingOthers', '等同事', /^排着队/],
  ['whom the user chose cannot work', own('PENDING', { latestLine: NAMED }), 'waiting', '等你', /等你决定.*「恢复」或「取消任务」/],
  ['only somebody else could do it', own('PENDING', { latestLine: ANOTHER }), 'waiting', '等你', /等你决定.*「恢复」或「取消任务」/],
  ['DISPATCHING', own('DISPATCHING'), 'working', '在做', /正在准备「接口」/],
  ['RUNNING', own('RUNNING'), 'working', '在做', /^我在做「接口」$/],
  ['RUNNING that writes the same words', own('RUNNING', { latestLine: NAMED }), 'working', '在做', /^我在做/],
  ['REWORKING', own('REWORKING', { attempt: 2 }), 'working', '在做', /在重做「接口」，这是第 2 次/],
  ['REVIEWING', own('REVIEWING'), 'waitingOthers', '等同事', /在等验收/],
  ['paused', own('RUNNING', { paused: true }), 'paused', '已暂停', /被你暂停了/],
  ['a part stands', own('RUNNING', { partlyPaused: PART }), 'partly', '部分停着', /^「接口」有一部分还停着/],
  ['a part may stand', own('RUNNING', { partlyPaused: { ...PART, pids: [] } }), 'partly', '可能部分停着', /可能有一部分还停着/],
  ['FAILED', own('FAILED', { latestLine: '退出码 1' }), 'failed', '出错了', /没做成：退出码 1/],
  ['ended by the user', own('FAILED', { reworkReason: '用户手动终止' }), 'idle', null, /^你中止了/],
  ['DONE', own('DONE'), 'done', null, /^我做完了$/],
  ['DONE, unfinished by quota or billing', own('DONE', { receipt: { status: 'PASSED', summary: '', durationMs: 1, filesChanged: 1, additions: 1, deletions: 0, files: [], verifiedAt: 1, unfinished: '账号用量不足' } }), 'waiting', '等你', /^可能没做完，账号的用量或付款有问题$/],
  ['nothing', {}, 'idle', null, /^空着/],
  ['not installed', { ...own('RUNNING'), codex: { installed: false } }, 'absent', null, /叫不到我/],
  ['OFFLINE, with a task that is queued', { ...own('PENDING'), codex: { status: 'OFFLINE' } }, 'absent', null, /联系不上我/],
  ['at work in another conversation', { codex: { status: 'RUNNING', currentTaskTitle: '文档' } }, 'working', '在做', /在忙「文档」/],
  ['there without a title', { codex: { status: 'RUNNING' } }, 'working', '在做', /^我在忙$/],
  ['paused there', { codex: { status: 'RUNNING', currentTaskTitle: '文档', currentTaskPaused: true } }, 'paused', '已暂停', /被你暂停了/],
  ['a part may stand there', { codex: { status: 'RUNNING', currentTaskTitle: '文档', currentTaskPartlyPaused: { ...PART, pids: [] } } }, 'partly', '可能部分停着', /可能有一部分还停着/],
  // The leader.
  ['the leader thinks', { planStatus: 'PLANNING' }, 'working', '在做', /在想怎么拆/, 'claude'],
  ['a plan waits', { planStatus: 'AWAITING_PLAN_APPROVAL', messages: [card] }, 'waiting', '等你', /等你点头/, 'claude'],
  ['a plan waits, by the state of the conversation alone', { planStatus: 'AWAITING_PLAN_APPROVAL' }, 'waiting', '等你', /等你点头/, 'claude'],
  ['a due sentence waits', { planStatus: 'AWAITING_TURN_START', messages: [held] }, 'waiting', '等你', /^有句定时的话等你开始$/, 'claude'],
  ['a due sentence waits, by the state of the conversation alone', { planStatus: 'AWAITING_TURN_START' }, 'waiting', '等你', /^有句定时的话等你开始$/, 'claude'],
  ['a due sentence waits, and a plan', { planStatus: 'AWAITING_PLAN_APPROVAL', messages: [held, card] }, 'waiting', '等你', /等你点头/, 'claude'],
  ['a due sentence waits while the team is at work', { ...own('RUNNING'), planStatus: 'EXECUTING', messages: [held] }, 'waiting', '等你', /^有句定时的话等你开始$/, 'claude'],
  ['a due sentence of another conversation', { planStatus: 'IDLE', lead: { status: 'AWAITING_TURN_START' } }, 'waiting', '等你', /^别的对话里有句定时的话等你开始$/, 'claude'],
  ['a due sentence of another conversation, who has a task here', { threads: [thread('claude', 'RUNNING')], lead: { status: 'AWAITING_TURN_START' } }, 'working', '在做', /^我在做/, 'claude'],
  ['a member whose card waits where somebody else leads now', { codex: { status: 'AWAITING_TURN_START' } }, 'idle', null, /^空着/],
  // The kernel leaves both on the leader when it gives out the work: where the conversation is, only its own status says.
  ...(['EXECUTING', 'IDLE', 'COMPLETED'] as const).flatMap((planStatus) => (['AWAITING_PLAN_APPROVAL', 'PLANNING'] as const).flatMap((status): (typeof STATES)[number][] => {
    const lead = { status, currentTaskTitle: '等待方案确认' };
    return [
      [`${planStatus}, ${status} still on the leader, others work`, { ...own('RUNNING'), lead, planStatus }, 'waitingOthers', '等同事', /在等大家交差/, 'claude'],
      [`${planStatus}, ${status} still on the leader, all is handed in`, { ...own('DONE'), lead, planStatus }, 'idle', null, /^空着/, 'claude'],
      [`${planStatus}, ${status} still on the leader, who has a task`, { threads: [thread('claude', 'RUNNING')], lead, planStatus }, 'working', '在做', /^我在做「接口」/, 'claude'],
      [`${planStatus}, ${status} still on the leader, whose receipt waits`, { threads: [thread('claude', 'DONE')], lead, planStatus, receipts: [receipt('CHECK_PERMISSION')] }, 'waiting', '等你', /^「接口」待授权验证/, 'claude'],
      [`${planStatus}, ${status} still on a member who led another conversation`, { codex: lead, planStatus }, 'idle', null, /^空着/],
    ];
  })),
  ['all is handed in, and the leader checks it', { ...own('DONE'), receipts: [receipt('RETURNED', { attention: false, review: 'waiting', execution: 'returned' })], lead: { status: 'PLANNING' } }, 'working', '在验收', /^活都交回来了，我在验收$/, 'claude'],
  ['the team is at it', own('RUNNING'), 'waitingOthers', '等同事', /在等大家交差/, 'claude'],
  // What comes first.
  ['the leader: its own step failed, others go on', { threads: [thread('claude', 'FAILED'), thread('codex', 'RUNNING')] }, 'failed', '出错了', /没做成/, 'claude'],
  ['one step failed, the next one goes on', { threads: [thread('codex', 'FAILED'), thread('codex', 'RUNNING')] }, 'failed', '出错了', /没做成/],
  ['failed, and another task waits for the user', { threads: [thread('codex', 'PENDING', { latestLine: NAMED }), thread('codex', 'FAILED')] }, 'waiting', '等你', /等你决定/],
  ['at work, and another task waits for the user', { threads: [thread('codex', 'PENDING', { latestLine: ANOTHER }), thread('codex', 'RUNNING')] }, 'waiting', '等你', /等你决定/],
  ['the leader: a plan waits, its old step failed', { threads: [thread('claude', 'FAILED')], planStatus: 'AWAITING_PLAN_APPROVAL', messages: [card] }, 'waiting', '等你', /等你点头/, 'claude'],
  ['handed in one, at work on the next', { threads: [thread('codex', 'RUNNING'), thread('codex', 'REVIEWING')] }, 'working', '在做', /^我在做/],
  // Whom the user chose is not there, or nobody was found: then the leader says it.
  ['the leader for a member who is not there', { ...own('PENDING', { latestLine: NAMED }), codex: { installed: false } }, 'waiting', '等你', /「接口」等你决定/, 'claude'],
  ['the leader for a task of nobody', { threads: [thread('pending', 'PENDING', { latestLine: ANOTHER }), thread('codex', 'RUNNING')] }, 'waiting', '等你', /「接口」等你决定/, 'claude'],
];

for (const [what, scene, tone, name, words, who = 'codex'] of STATES) test(`${what}: ${name ?? 'no sign'}, in the left rail and in the office`, () => {
  const { rail, office } = look(scene)[who];
  assert.deepEqual([rail.tone, rail.mark], [tone, name], rail.sentence);
  assert.match(rail.sentence, words);
  // The two of them are asked on their own, too: without the office the answer of the rail is the same where no receipt or plan is known.
  if (!office) return assert.equal(tone, 'absent');
  assert.equal(office.now?.tone, tone);
  assert.ok(RAIL_OF[memberStatus(office).key].includes(tone), `the office: ${memberStatus(office).label}`);
  if (office.threadId && rail.threadId) assert.equal(office.threadId, rail.threadId, 'both of the same task');
  if (tone === 'waiting') assert.ok(memberStatus(office).wait && /等你/.test(`${lineBesideStatus(office)}${office.doing}`), office.doing);
});

test('every receipt that the kernel wants looked at: 等你, whatever the task itself is at', () => {
  const reasons = ['WORK_INCOMPLETE', 'CHECK_PERMISSION', 'REVIEW_UNAVAILABLE', 'REVIEW_NOT_PERMITTED', 'REVIEW_RANK', 'MISSING_DEPENDENCY', 'INCOMPLETE_DIFF',
    'INSUFFICIENT_EVIDENCE', 'REWORK', 'TARGET_CHANGED', 'AWAITING_MERGE', 'PASSED_NOT_MERGED', 'INTERRUPTED'] as const;
  for (const reason of reasons) for (const status of ['DONE', 'REVIEWING', 'PENDING'] as const) {
    const receipts = [receipt(reason)];
    const { rail, office } = look({ ...own(status), receipts, planStatus: 'COMPLETED' }).codex;
    assert.deepEqual([rail.tone, memberStatus(office).key], ['waiting', 'waitingUser'], `${reason} ${status}`);
    assert.match(rail.sentence, /^「接口」.*需要你处理$/);
    assert.equal(runNow({ threads: own(status).threads!, planStatus: 'COMPLETED', receipt: receipts[0], signals: null })?.tone, 'waiting');
  }
  for (const reason of ['ACTIVE', 'RETURNED', 'MERGED', 'NO_CODE', 'CANCELLED', 'TASK_ENDED'] as const) {
    assert.equal(look({ ...own('DONE'), receipts: [receipt(reason, { attention: false })] }).codex.rail.tone, 'done', reason);
  }
});

// The kernel has no field for it. If one of its lines changes, or a new one comes, this is where it shows.
test('the lines that a queued task can have, as the kernel writes them, and which of them wait for the user', () => {
  const start = kernel.indexOf('async fn pump(');
  const pump = kernel.slice(start, kernel.indexOf('#[cfg(test)]', start));
  assert.ok(pump.length > 0, 'pump source slice must not be empty');
  const wait = pump.match(/let wait_line = \|reason: &str\| format!\("([^"]+)"/)?.[1] ?? '';
  const said = [...pump.matchAll(/say\(state, &tid, (.+?)\)\.await;/g)].map(([, what]) => (what.startsWith('wait_line(') ? wait : what.match(/"([^"]+)"/)?.[1] ?? what));
  const asks = (latestLine: string) => threadNow(thread('codex', 'PENDING', { latestLine }), null).why === 'ask';
  assert.deepEqual(said.map((line) => [line.slice(0, 7), asks(line)]), [['没有开始：读不', false], ['等待指定成员 ', true], ['等待指定成员 ', true], ['没有开始，等你', true], ['还没有开始：按', false]]);
  for (const start of ASKING_LINES) assert.ok(said.some((line) => line.startsWith(start)), start);
  // The three that are not of the pump, from where they are written.
  const others = [...(kernel.match(/let pending_line =[^;]+;/)?.[0] ?? '').matchAll(/"([^"]*等待[^"]*)"/g), ...read('orchestrator/finish.rs').matchAll(/"latestLine": "([^"]+)"/g)].map(([, line]) => line);
  assert.deepEqual(others, ['等待前置任务交付', '等待可用工位', '等待本项返工或前置交付']);
  for (const line of others) assert.equal(asks(line), false, line);
});

// Whoever writes a line without the pump's `say`, or in another file, comes past the test above. Not past this one.
test('every place of the kernel that writes the line of a task that is queued, or without saying what it is at, is known', () => {
  const code = readdirSync(KERNEL, { recursive: true, encoding: 'utf8' }).map((f) => f.replaceAll('\\', '/')).filter((f) => f.endsWith('.rs') && !/(^|[/_])tests?(\.rs$|\/)/.test(f)).sort();
  assert.ok(code.includes('orchestrator/dispatch.rs') && code.includes('orchestrator/finish.rs'));
  const written: string[] = [];
  for (const file of code) {
    const text = read(file).replace(/#\[cfg\(test\)\]\n(pub )?mod \w+ \{\n[\s\S]*?\n\}/g, '').replace(/^\s*\/\/.*$/gm, '');
    // As a field of an object, set by its name, or put into a map: reading it looks like none of these.
    for (const m of text.matchAll(/"latestLine"(:|\.(?:into|to_string|to_owned)\(\),|\]\s*=(?!=))\s*([^,}\n;]+)/g)) {
      let open = m.index;
      for (let depth = 0; m[1] === ':' && open > 0; open--) {
        if (text[open] === '}') depth++;
        if (text[open] === '{' && depth-- === 0) break;
      }
      const object = m[1] === ':' ? text.slice(open, text.indexOf(';', m.index)) : '';
      const status = object.match(/"status": "(\w+)"/)?.[1] ?? (object.includes('"status":') ? 'computed' : 'not said');
      if (['PENDING', 'computed', 'not said'].includes(status)) written.push(`${file} ${status}: ${m[2].trim()}`);
    }
  }
  assert.deepEqual(written, [
    'orchestrator/dispatch.rs PENDING: pending_line',
    'orchestrator/dispatch.rs PENDING: pending_line',
    'orchestrator/dispatch.rs not said: line', // `say`, and nobody but the pump calls it
    'orchestrator/finish.rs PENDING: "等待本项返工或前置交付"',
    // The task is at work: its process has ended or not, says the watcher of exits.
    'orchestrator/worker.rs not said: line',
    'orchestrator/worker.rs not said: line',
    'orchestrator/worker.rs not said: line',
    'orchestrator/worker.rs computed: rec["summary"]', // the end of a task: done or failed
    'repo/mod.rs not said: json!(text(row', // what was stored, on its way out
  ]);
  assert.match(kernel, /\nasync fn say\(/, 'its own, not for other files');
  assert.equal([...kernel.matchAll(/(?<!fn )\bsay\(/g)].length, 5);
});

test('a step that failed is told until the run is closed, with the sign of the member, and not after', () => {
  const threads = [thread('codex', 'FAILED', { updatedAt: 1 }), thread('gemini', 'DONE', { updatedAt: 2 })];
  const run = runNow({ threads, planStatus: 'EXECUTING', receipt: undefined, signals: null })!;
  const line = workLine(threads, undefined, undefined, true)!;
  assert.deepEqual([run.tone, run.thread?.id, line.tone, line.thread.id], ['failed', threads[0].id, 'failed', threads[0].id]);
  assert.match(line.who, /^CODEX 的「接口」没做成/);
  assert.equal(look({ threads }).codex.rail.tone, 'failed');
  assert.deepEqual([runNow({ threads, planStatus: 'COMPLETED', receipt: undefined, signals: null }), workLine(threads)], [null, null]);
  // Nothing failed: nobody is at anything, and no line of a task is told.
  const done = [thread('codex', 'DONE'), thread('gemini', 'FAILED', { reworkReason: '用户手动终止' })];
  assert.deepEqual([runNow({ threads: done, planStatus: 'EXECUTING', receipt: undefined, signals: null })?.why, workLine(done, undefined, undefined, true)], ['wrapUp', null]);
});

test('the line over the composer: the sign belongs to what the words begin with', () => {
  const wait = thread('codex', 'PENDING');
  const ask = thread('codex', 'PENDING', { latestLine: NAMED });
  const works = thread('gemini', 'RUNNING', { title: '文档' });
  const LINES: [ThreadNode[], MemberTone, RegExp][] = [
    [[wait], 'waitingOthers', /^「接口」排着队，还没开始$/],
    [[thread('codex', 'REVIEWING')], 'waitingOthers', /^CODEX 交了「接口」，在等验收$/],
    [[works], 'working', /^GEMINI 在做「文档」$/],
    [[works, wait, thread('codex', 'REVIEWING')], 'working', /^GEMINI 在做「文档」，另有 1 件在等验收$/],
    [[works, ask], 'waiting', /^「接口」没有开始，等你决定：点「流程图」，再点「恢复」或「取消任务」，另有 1 件在做$/],
    [[works, thread('codex', 'FAILED')], 'failed', /^CODEX 的「接口」没做成：点「看过程」看原因，另有 1 件在做$/],
    [[works, thread('codex', 'FAILED'), thread('codex', 'FAILED')], 'failed', /^CODEX 的 2 件事没做成/],
    [[works, thread('codex', 'FAILED', { reworkReason: '用户手动终止' })], 'working', /^GEMINI 在做「文档」$/],
    [[thread('codex', 'RUNNING', { paused: true }), wait], 'paused', /^CODEX 已暂停/],
  ];
  for (const [threads, tone, words] of LINES) {
    const line = workLine(threads)!;
    assert.match(line.who, words);
    const run = runNow({ threads, planStatus: 'EXECUTING', receipt: undefined, signals: null })!;
    assert.deepEqual([line.tone, line.mark, run.tone, run.name, run.thread], [tone, TONE_NAMES[tone], tone, TONE_NAMES[tone], line.thread], line.who);
  }
  const over = [thread('codex', 'DONE')];
  const run = (more: Partial<Parameters<typeof runNow>[0]>) => { const n = runNow({ threads: over, planStatus: undefined, receipt: undefined, signals: null, ...more }); return n && [n.why, n.tone]; };
  assert.deepEqual(run({ planStatus: 'EXECUTING' }), ['wrapUp', 'idle'], 'nobody is at work: no sign that says so');
  assert.deepEqual(run({ receipt: { attention: false, reason: 'ACTIVE', review: 'waiting', execution: 'returned' } }), ['reviewing', 'waitingOthers']);
  assert.deepEqual(run({ planStatus: 'PLANNING' }), ['planning', 'working']);
  // What waits for the user comes before what goes on or was left queued.
  assert.deepEqual(run({ threads: [works], planStatus: 'AWAITING_PLAN_APPROVAL' }), ['approval', 'waiting']);
  assert.deepEqual(run({ threads: [wait], receipt: { reason: 'CHECK_PERMISSION', attention: true, review: 'blocked', execution: 'incomplete' } }), ['receipt', 'waiting']);
  // A due sentence is told apart from a plan; that of another conversation is not told over this one.
  assert.deepEqual(run({ planStatus: 'AWAITING_TURN_START' }), ['held', 'waiting']);
  assert.equal(run({ planStatus: 'IDLE', leader: { status: 'AWAITING_TURN_START' } }), null);
  assert.equal(run({ planStatus: 'COMPLETED' }), null);
});

test('what the kernel waits for is in the list of what waits for the user, once, and opens that task', () => {
  const [ask] = own('PENDING', { latestLine: NAMED }).threads!;
  const { actions, byThread } = deskSignals('s', [], [ask, thread('codex', 'PENDING')], [], true);
  assert.deepEqual(actions.map((a) => [a.type, a.type === 'thread' && a.threadId, a.label]), [['thread', ask.id, '等你决定']]);
  assert.equal(byThread.get(ask.id)?.action, actions[0]);
  assert.equal(memberNow({ agent: agent('codex'), isLeader: false, threads: [ask], planStatus: undefined, signals: null }).tone, 'waiting', 'also where nobody made that list');
});

test('unfinished DONE task without a receipt signal: left rail shows waiting state and text, never done', () => {
  const unfinished = thread('codex', 'DONE', {
    receipt: { status: 'PASSED', summary: '', durationMs: 1, filesChanged: 1, additions: 1, deletions: 0, files: [], verifiedAt: 1, unfinished: '用量达到上限' },
  });
  const now = memberNow({ agent: agent('codex'), isLeader: false, threads: [unfinished], planStatus: 'COMPLETED', signals: null });
  assert.deepEqual([now.why, now.tone, now.name], ['unfinished', 'waiting', '等你']);
  const { rail } = look({ threads: [unfinished], planStatus: 'COMPLETED' }).codex;
  assert.deepEqual([rail.tone, rail.mark], ['waiting', '等你']);
  assert.equal(rail.sentence, '可能没做完，账号的用量或付款有问题');
  assert.doesNotMatch(rail.sentence, /做完了/);
});

test('unfinished DONE task without a receipt signal: 3D office shows waitingUser with distinct icon, no done wording, and no celebration gesture', () => {
  const running = thread('codex', 'RUNNING');
  const unfinished = {
    ...running,
    status: 'DONE' as const,
    receipt: { status: 'PASSED' as const, summary: '', durationMs: 1, filesChanged: 1, additions: 1, deletions: 0, files: [], verifiedAt: 1, unfinished: '用量达到上限' },
  };
  const agents = [agent('claude'), agent('codex')];
  const before = deriveMembers({ agents, threads: [running], supervisorAgentId: 'claude', planStatus: 'EXECUTING', signals: deskSignals('s', [], [running], [], true), connected: true });
  const after = deriveMembers({ agents, threads: [unfinished], supervisorAgentId: 'claude', planStatus: 'COMPLETED', signals: deskSignals('s', [], [unfinished], [], true), connected: true });
  const codex = after.find((m) => m.id === 'codex')!;
  const status = memberStatus(codex);
  assert.equal(codex.activity, 'waitingUser');
  assert.equal(status.key, 'waitingUser');
  assert.equal(status.label, '等你');
  assert.equal(status.wait, true);
  assert.notEqual(status.icon, STATUS_ICON.resting, 'waitingUser icon shape must differ from resting/done');
  assert.equal(codex.line, '可能没做完');
  assert.match(codex.doing, /可能没做完/);
  assert.doesNotMatch(`${codex.line ?? ''} ${codex.doing}`, /做完了/);
  assert.equal(codex.doneThreads, undefined);
  assert.deepEqual(doneBetween(before, after), []);
  const places = new Map([['claude', { x: 0, z: 0 }], ['codex', { x: 1, z: 0 }]]);
  const cues = newsCues(before, after, places, new Set(), true);
  assert.equal(cues.some((c) => c.id === 'codex' && (c.gesture === 'cheer' || c.gesture === 'pump')), false);
});
