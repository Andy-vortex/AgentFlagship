// Paused is a state of its own: nothing on the screen says, draws or counts a paused member as being at work.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import type { AgentInfo, ThreadNode } from '@agent-office/shared';
import { approvalLabel, flowThreadStatusLabel, workspaceActiveBadge } from '../src/components/uiNames.ts';
import { rosterTaskLine } from '../src/components/rosterCard.ts';
import { factsBetween } from '../src/office3d/logic/bubbles.ts';
import { STATUS_ICON, describeChanges, describeRoom, deriveMembers, lineBesideStatus, memberStatus, memberZoneOf, screenToneFor, statusSnapshot } from '../src/office3d/logic/members.ts';
import { deskSignals } from '../src/utils/deskSignals.ts';
import { flowEdge, flowSummary } from '../src/utils/flowEvents.ts';
import { getAgentStatusMeta, getPlanStatusMeta, getThreadStatusMeta } from '../src/utils/format.ts';
import { RESUME_AGAIN, clockSince, isAgentBusy, isAtWork, partlyAmong, runHalt, shownStatus, stateNamed, stateOf } from '../src/utils/shownStatus.ts';
import { memberPresence, pendingCards, systemEventText, threadEvent, waitingLine, workLine } from '../src/utils/teamVoice.ts';

const src = fileURLToPath(new URL('../src/', import.meta.url));
const agent = { id: 'codex', name: 'codex', displayName: 'Codex CLI', kind: 'cli', installed: true, status: 'RUNNING', currentTaskTitle: '登录页' } as AgentInfo;
const thread = (more: Partial<ThreadNode> = {}) => ({
  id: 't1', sessionId: 's', runId: 'r', taskId: 't1', title: '登录页', agentId: 'codex', agentName: 'codex', status: 'RUNNING', progress: 20, latestLine: '写到一半',
  attempt: 1, maxAttempts: 3, createdAt: 1, updatedAt: 1, ...more,
}) as ThreadNode;
const at = (threads: ThreadNode[]) => deriveMembers({ agents: [agent], threads, planStatus: 'EXECUTING', signals: deskSignals('s', [], threads, [], true), connected: true });

/** Everything that is said about one thread, by the name of who says it. */
function said(t: ThreadNode): Record<string, string> {
  const [m] = at([t]);
  const presence = memberPresence({ agent, isLeader: false, latestThreads: [t], officeMember: m });
  return {
    line: workLine([t])!.who, roster: presence.sentence, rosterBrief: presence.brief, timeline: threadEvent(t).state, desk: deskSignals('s', [], [t], [], true).byThread.get('t1')!.label,
    office: `${memberStatus(m).label} ${memberStatus(m).icon} ${lineBesideStatus(m) ?? ''}`, card: m.doing, directory: rosterTaskLine(t, true)!, flow: flowThreadStatusLabel(shownStatus(t)),
  };
}
const WORKING = /在做|正在|正要|在忙|执行中|返工|在重做|准备|派发|接手|keyboard|repeat/;

test('whatever a thread was at, a paused one is said to be paused, everywhere', () => {
  for (const status of ['DISPATCHING', 'RUNNING', 'REWORKING'] as const) {
    for (const [who, words] of Object.entries(said(thread({ status })))) assert.match(words, WORKING, `${who}: the words are known to this test`);
    for (const [who, words] of Object.entries(said(thread({ status, paused: true })))) {
      assert.doesNotMatch(words, WORKING, who);
      assert.match(words, /暂停|停在半路/, who);
    }
  }
  // Ended by the user, one task or all of them: neither at work nor failed, whoever says it.
  for (const more of [{ reworkReason: '用户手动终止' }, { receipt: { summary: '任务已被用户手动终止' } as ThreadNode['receipt'] }]) {
    const t = thread({ status: 'FAILED', ...more });
    assert.deepEqual([shownStatus(t), getThreadStatusMeta(shownStatus(t)).label, isAtWork(t)], ['ENDED', '已中止', false]);
    const [m] = at([t]);
    const { sentence, brief } = memberPresence({ agent, isLeader: false, latestThreads: [t], officeMember: m });
    const words = { sentence, brief, timeline: threadEvent(t).state, desk: deskSignals('s', [], [t], [], true).byThread.get('t1')!.label, flow: flowThreadStatusLabel(shownStatus(t)), office: `${memberStatus(m).label} ${lineBesideStatus(m) ?? ''} ${m.doing}` };
    for (const [who, said] of Object.entries(words)) assert.doesNotMatch(said, /失败|异常|没做成|出错/, who);
    for (const who of ['sentence', 'timeline', 'desk', 'flow'] as const) assert.match(words[who], /中止/, who);
    assert.equal(rosterTaskLine(t, true), null);
  }
  assert.equal(shownStatus(thread({ status: 'FAILED', reworkReason: '命令行退出码 1' })), 'FAILED');
  // Over is over: the last word about a pause may come late.
  assert.deepEqual([shownStatus(thread({ status: 'DONE', paused: true })), shownStatus(thread({ status: 'FAILED', paused: true }))], ['DONE', 'FAILED']);
});

// The second half of a pause or a resume that was done in part. The user is colour-blind: it has a shape of its own.
const PART = { pids: [7, 9], reason: '有进程没有收到继续的信号' };
const UNSEEN = { pids: [], reason: '收容垫片没有回应' };

test('a member of whom a part stands is neither at work nor paused, everywhere, and whoever shows a sentence says what to do', () => {
  for (const status of ['DISPATCHING', 'RUNNING', 'REVIEWING', 'REWORKING'] as const) {
    for (const [partlyPaused, right] of [[PART, /^(?!.*可能).*(部分停着|一部分还停着)/], [UNSEEN, /可能(有一)?部分(还)?停着/]] as const) {
      const words = said(thread({ status, partlyPaused }));
      for (const [who, is] of Object.entries(words)) {
        assert.match(is, right, `${who}: ${is}`);
        assert.doesNotMatch(is, WORKING, `${who}: ${is}`);
        assert.doesNotMatch(is, /已暂停|被你暂停|停在半路/, `${who}: ${is}`);
      }
      for (const who of ['line', 'roster', 'rosterBrief', 'office', 'card', 'directory']) assert.ok(words[who].includes(RESUME_AGAIN), `${who}: ${words[who]}`);
    }
  }
  assert.deepEqual([shownStatus(thread({ status: 'DONE', partlyPaused: PART })), shownStatus(thread({ status: 'PENDING', partlyPaused: PART }))], ['DONE', 'PENDING']);
  assert.deepEqual([{ paused: true }, { partlyPaused: PART }, { partlyPaused: UNSEEN }, {}].map((more) => flowEdge(thread(more))),
    [{ status: 'PAUSED', label: '已暂停' }, { status: 'PARTLY', label: '部分停着' }, { status: 'MAYBE_PARTLY', label: '可能部分停着' }, { status: 'RUNNING', label: '执行中' }], 'the way to it in the chart');
  assert.deepEqual([flowEdge(thread({ status: 'PENDING', latestLine: '排队' })).label, flowEdge(thread({ status: 'PENDING', latestLine: '' })).label], ['排队', '等待派发']);
  // Three shapes for three things: two bars, a bar and a triangle, and none for one at work.
  assert.deepEqual([{ paused: true }, { partlyPaused: PART }, { partlyPaused: UNSEEN }, {}].map((more) => stateOf(thread(more)).shape), ['pause', 'partly', 'partly', null]);
  assert.deepEqual([STATUS_ICON.paused, STATUS_ICON.partly, STATUS_ICON.working], ['pause', 'partly', 'keyboard']);
});

test('the office and the lists of a member of whom a part stands, also when it is in another conversation', () => {
  const [working] = at([thread()]);
  const [partly] = at([thread({ partlyPaused: PART })]);
  const [unseen] = at([thread({ partlyPaused: UNSEEN })]);
  assert.deepEqual([memberStatus(partly), memberStatus(unseen).label], [{ key: 'partly', icon: 'partly', label: '部分停着', wait: false }, '可能部分停着']);
  assert.deepEqual([memberZoneOf(partly), screenToneFor(partly), partly.detail], ['desks', 'dim', null]);
  assert.deepEqual([...factsBetween([working], [partly]), ...factsBetween([partly], [working])], []);
  // What the screen reader is told, by the change and by the room.
  assert.equal(describeChanges(statusSnapshot([working]), statusSnapshot([partly])), 'Codex CLI：部分停着。');
  assert.match(describeRoom([unseen]), /Codex CLI可能部分停着/);
  const away = { ...agent, currentTaskPartlyPaused: PART };
  const [there] = deriveMembers({ agents: [away], threads: [], planStatus: 'IDLE', signals: deskSignals('b', [], [], [], true), connected: true });
  assert.deepEqual([there.activity, there.doing], ['partly', '「登录页」有一部分还停着，点「再恢复一次」让它全部继续']);
  const { sentence, tone } = memberPresence({ agent: away, isLeader: false, latestThreads: [], officeMember: there });
  assert.deepEqual([sentence, tone], ['别的对话里的事有一部分还停着，到那里点「再恢复一次」', 'partly']);
  assert.equal(isAgentBusy(away, []), false);
  assert.deepEqual([PART, UNSEEN].map((partlyPaused) => deskSignals('s', [], [thread({ partlyPaused })], [], true).byThread.get('t1')?.label), ['部分停着', '可能部分停着']);
  // It waits for the user: named before what the same member does besides, and before what others do.
  const both = [thread({ partlyPaused: PART }), thread({ id: 't2', title: '接口', updatedAt: 9 })];
  assert.equal(at(both)[0].threadId, 't1');
  assert.match(memberPresence({ agent, isLeader: false, latestThreads: both }).sentence, /^「登录页」有一部分还停着/);
});

test('those of whom a part stands are counted for themselves', () => {
  const partly = thread({ partlyPaused: PART });
  const other = thread({ id: 't2', agentId: 'claude', agentName: 'claude', title: '接口' });
  assert.deepEqual([isAtWork(partly), isAgentBusy(agent, [partly])], [false, false]);
  assert.deepEqual(workLine([partly]), { who: 'codex 的「登录页」有一部分还停着：点「看过程」，再点「再恢复一次」', progress: '1 件事做完 0 件', paused: false, partly: true });
  assert.match(workLine([partly, other, thread({ id: 't3', paused: true })])!.who, /再恢复一次」，另有 1 件在做，另有 1 件已暂停$/);
  assert.match(workLine([partly, { ...other, partlyPaused: UNSEEN }])!.who, /^codex、claude 的 2 件事可能有一部分还停着/);
  const summary = flowSummary([partly, other], []);
  assert.deepEqual([summary.running, summary.members, summary.paused, summary.partly?.count, summary.partly?.list], [1, 1, 0, 1, '部分停着']);
  assert.deepEqual([partlyAmong([other]), partlyAmong([partly, thread({ partlyPaused: UNSEEN })])?.list], [null, '可能部分停着']);
  assert.deepEqual(workspaceActiveBadge(0, 'connected', 0, partlyAmong([partly])), { text: '1 件部分停着', live: false });
  assert.deepEqual(workspaceActiveBadge(1, 'connected', 1, partlyAmong([partly])), { text: '1 件在做 · 1 件已暂停 · 1 件部分停着', live: true });
  // The receipt of a run: also while somebody else goes on.
  assert.deepEqual([runHalt({ sessionId: 's', runId: 'r' }, [partly, other])?.kind, runHalt({ sessionId: 's', runId: 'x' }, [partly])], ['PARTLY', null]);
});

test('the office: the member sits still at the desk, with a mark of its own shape, and resuming is no new start', () => {
  const [working] = at([thread()]);
  const [paused] = at([thread({ paused: true })]);
  assert.deepEqual([paused.activity, memberStatus(paused).icon, memberStatus(paused).label], ['paused', 'pause', '已暂停']);
  assert.deepEqual([memberZoneOf(paused), screenToneFor(paused), screenToneFor(working)], ['desks', 'dim', 'brand']);
  assert.equal(paused.detail, null, 'no last line as if it were being written');
  assert.deepEqual(factsBetween([working], [paused]), []);
  assert.deepEqual(factsBetween([paused], [working]), []);
  // What the screen reader is told.
  assert.equal(describeChanges(statusSnapshot([working]), statusSnapshot([paused])), 'Codex CLI：已暂停。');
  // In another conversation: only the list of members says so.
  const away = { ...agent, currentTaskPaused: true };
  const [there] = deriveMembers({ agents: [away], threads: [], planStatus: 'IDLE', signals: deskSignals('b', [], [], [], true), connected: true });
  assert.deepEqual([there.activity, there.doing], ['paused', '「登录页」停在半路，恢复后接着做']);
  assert.match(memberPresence({ agent: away, isLeader: false, latestThreads: [], officeMember: there }).sentence, /暂停/);
  assert.equal(isAgentBusy(away, []), false);
  // Another task of the same member goes on: that is what the member does.
  const both = [thread({ paused: true, updatedAt: 9 }), thread({ id: 't2', title: '接口' })];
  assert.equal(at(both)[0].threadId, 't2');
  assert.match(memberPresence({ agent, isLeader: false, latestThreads: both }).sentence, /我在做「接口」/);
});

test('a paused one is not counted among those at work', () => {
  const paused = thread({ paused: true });
  const other = thread({ id: 't2', agentId: 'claude', agentName: 'claude', title: '接口' });
  assert.deepEqual([isAtWork(paused), isAtWork(other), isAgentBusy(agent, [paused]), isAgentBusy(agent, [thread()]), isAgentBusy(agent, [])], [false, true, false, true, true]);
  assert.equal(workLine([paused, other])!.who, 'claude 在做「接口」，另有 1 件已暂停');
  assert.equal(workLine([paused, thread({ ...other, paused: true })])!.who, 'codex、claude 已暂停，2 件事停在半路');
  assert.deepEqual([workLine([paused])!.paused, workLine([paused, other])!.paused], [true, false]);
  const { running, members, paused: n } = flowSummary([paused, other], []);
  assert.deepEqual([running, members, n], [1, 1, 1]);
  assert.deepEqual(workspaceActiveBadge(0, 'connected', 1), { text: '1 件已暂停', live: false });
  assert.deepEqual(workspaceActiveBadge(2, 'connected', 1), { text: '2 件在做 · 1 件已暂停', live: true });
});

test('the receipt of a run: paused when whoever is at it is, not while somebody goes on', () => {
  const paused = thread({ paused: true });
  assert.deepEqual([
    [paused], [paused, thread({ id: 't2', status: 'PENDING' })], [paused, thread({ id: 't2' })], [thread()], [], [thread({ paused: true, status: 'DONE' })], [thread({ paused: true, runId: 'other' })],
      // As the kernel sends them, without the run.
    [thread({ paused: true, runId: undefined })], [thread({ paused: true, runId: undefined }), thread({ id: 't2', runId: undefined })], [thread({ paused: true, runId: undefined, sessionId: 'other' })],
  ].map((threads) => runHalt({ sessionId: 's', runId: 'r' }, threads)?.kind === 'PAUSED'), [true, true, false, false, false, false, false, true, false, false]);
});

test('how long: minutes and seconds, hours when there are any, never less than nothing', () => {
  assert.deepEqual([0, 187_400, 3_599_999, 3_727_000, -5].map((ms) => clockSince(1000, 1000 + ms)), ['00:00', '03:07', '59:59', '1:02:07', '00:00']);
});

/** Where the kernel's own status is looked at, how often, and why a paused thread is right there. */
const RAW: Record<string, [number, string]> = {
  'utils/shownStatus.ts': [5, 'the one place that makes the shown state'],
  'utils/format.ts': [5, 'colours by shown state; the rest are the states of agents and plans'],
  'components/uiNames.ts': [3, 'the words of the flowchart, by name'],
  'components/ChatTimeline.tsx': [3, 'colours by shown state'],
  'utils/flowEvents.ts': [1, 'counts by shown state'],
  'utils/teamVoice.ts': [11, 'sentences by shown state; LIVE: neither over nor given up'],
  'office3d/logic/members.ts': [10, 'a halt is taken out first; ACTIVE: whom a queued one waits for'],
  'components/Flow2DView.tsx': [3, 'the status of an edge is the shown one'],
  'components/AgentTaskNode.tsx': [2, 'the colour of a rework'],
  'components/InspectorPane.tsx': [3, 'whether there is something to pause, resume or end'],
  'components/GroupChat.tsx': [3, 'whether the run is over'],
  'components/OfficeDirectoryView.tsx': [3, 'which threads are not over'],
  'components/RunningWorkLine.tsx': [3, 'whether there is something to stop'],
  'components/TeamUsage.tsx': [3, 'which thread stands for the usage of a member'],
  'components/RecoveryPanel.tsx': [1, 'the phase of a recovery'],
  'components/schedule/useConversation.ts': [3, 'whether the kernel would skip a scheduled run: its own list, and a paused member keeps the run away too'],
  'store/useOfficeStore.ts': [11, 'what was just started; which thread is selected first'],
  'utils/threadBatches.ts': [3, 'whether a run is over'],
};
const PAUSE_READS: Record<string, number> = {
  'components/FloatingWorkspaceWindow.tsx': 2, 'components/Flow2DView.tsx': 2, 'components/InspectorPane.tsx': 1, 'components/RunningWorkLine.tsx': 1, 'utils/shownStatus.ts': 5,
};
/** How often each file reads the status that the kernel sent for a thread: is it queued, over, the same as before. None says or draws it. */
const STATUS_READS: Record<string, number> = {
  'components/AgentTaskNode.tsx': 5, 'components/ChatTimeline.tsx': 1, 'components/FloatingWorkspaceWindow.tsx': 1, 'components/Flow2DView.tsx': 1, 'components/GroupChat.tsx': 1,
  'components/InspectorPane.tsx': 6, 'components/OfficeDirectoryView.tsx': 5, 'components/RecoveryPanel.tsx': 5, 'components/RunningWorkLine.tsx': 1, 'components/TeamUsage.tsx': 1,
  'components/schedule/useConversation.ts': 1,
  'office3d/logic/members.ts': 8, 'store/useOfficeStore.ts': 8, 'utils/deskSignals.ts': 1, 'utils/flowEvents.ts': 1, 'utils/shownStatus.ts': 4, 'utils/teamVoice.ts': 15, 'utils/threadBatches.ts': 1,
};
/** The words of a halt: in the one table; as the name of the button in what the kernel's refusal is told as; and about something else. */
const OWN_WORDS: Record<string, number> = { 'api/errors.ts': 1, 'components/BenchmarkTab.tsx': 1, 'utils/shownStatus.ts': 14 };
const files = (dir: string): string[] => readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? files(join(dir, e.name)) : /\.tsx?$/.test(e.name) ? [join(dir, e.name)] : []));

test('every place that looks at the status of the kernel is known: a new one takes the shown state, or says here why not', () => {
  const found = Object.fromEntries(files(src).map((path) => [path.slice(src.length).replaceAll('\\', '/'),
    [...readFileSync(path, 'utf8').matchAll(/['"`](RUNNING|DISPATCHING|REWORKING)['"`]|\b(RUNNING|DISPATCHING|REWORKING):/g)].length]).filter(([, n]) => n));
  assert.deepEqual(found, Object.fromEntries(Object.entries(RAW).map(([path, [n]]) => [path, n])));
  // A pause, whole or in part, is read in one place only; what is left are counts of them, and the note that names the processes.
  const reads = (what: RegExp) => Object.fromEntries(files(src).map((path) => [path.slice(src.length).replaceAll('\\', '/'),
    [...readFileSync(path, 'utf8').matchAll(what)].length]).filter(([, n]) => n));
  assert.deepEqual(reads(/\.(paused|partlyPaused|currentTaskPaused|currentTaskPartlyPaused)\b/g), PAUSE_READS);
  assert.deepEqual(reads(/\b(t|b|th|thr|x|picked|\w*[tT]hread)\??\.status\b/g), STATUS_READS, 'the status of a thread');
  // Nobody makes up words or a sign for it: both come with the state.
  const words = ['PAUSED', 'PARTLY', 'MAYBE_PARTLY'] as const;
  const own = new RegExp([...new Set(words.flatMap((kind) => [stateNamed(kind).list, stateNamed(kind).stuck])), '再恢复一次', '实时输出传输中', '正在执行：'].join('|'), 'g');
  const code = (path: string) => readFileSync(path, 'utf8').replace(/\/\*[\s\S]*?\*\/|^\s*\/\/.*$/gm, '');
  assert.deepEqual(Object.fromEntries(files(src).map((path) => [path.slice(src.length).replaceAll('\\', '/'), [...code(path).matchAll(own)].length]).filter(([, n]) => n)), OWN_WORDS);
  assert.deepEqual(files(src).filter((path) => /\b(StepForward|Pause)\b[^;]*from 'lucide-react'/.test(readFileSync(path, 'utf8'))).map((path) => path.slice(src.length).replaceAll('\\', '/')).sort(),
    ['components/HaltMark.tsx', 'components/MemberControls.tsx'], 'the sign, and the button 暂停');
});

test('a due sentence that waits to be started is nowhere called a plan', () => {
  const says = (status: 'AWAITING_PLAN_APPROVAL' | 'AWAITING_TURN_START', here: boolean) => {
    const lead = { ...agent, status };
    const heldTurn = status === 'AWAITING_TURN_START' && { heldTurn: { reason: 'supervisor_not_read_only' } };
    const card = { id: 'm', sessionId: 's', type: 'PLAN_APPROVAL_CARD', planPayload: { planId: 'p', status: 'PENDING', revisionCount: 0, originalGoal: '今天怎么样', proposedTasks: [], ...heldTurn } } as unknown as Parameters<typeof deskSignals>[1][number];
    const planStatus = here ? status : 'IDLE';
    const [m] = deriveMembers({ agents: [lead], threads: [], supervisorAgentId: lead.id, planStatus, signals: deskSignals('s', here ? [card] : [], [], [], true), connected: true });
    const line = waitingLine(planStatus, lead);
    return [memberPresence({ agent: lead, isLeader: true, latestThreads: [], officeMember: m }).sentence, line, getPlanStatusMeta(planStatus).label, getAgentStatusMeta(status).label, isAgentBusy(lead, [])];
  };
  assert.deepEqual(says('AWAITING_TURN_START', true), ['有句到点的话等你开始', '有句到点的话没有自动开始，等你点', '有句到点的话等你开始', '等你开始', false]);
  // The same member leads another conversation: it says where, and that one has no line of it.
  assert.deepEqual(says('AWAITING_TURN_START', false), ['别的对话里有句到点的话等你开始', null, '就绪', '等你开始', false]);
  assert.deepEqual(says('AWAITING_PLAN_APPROVAL', true).slice(0, 4), ['方案写好了，等你点头', `${agent.displayName} 拿出了方案，等你点头`, '方案待确认', '待确认']);
  const waits = { sessionId: 's', planId: 'plan_12345678', messageId: 'm' };
  assert.deepEqual([approvalLabel({ ...waits, held: true }, '周报'), approvalLabel(waits, '周报')], ['等你点开始 → 周报', '待确认 → 周报 · 12345678']);
  const waiting = (heldTurn?: object) => ({ planPayload: { status: 'PENDING', heldTurn } }) as unknown as Parameters<typeof pendingCards>[1][number];
  assert.deepEqual([pendingCards(1, [waiting({})]), pendingCards(2, [waiting(), waiting({})]), pendingCards(1, [waiting()])], ['1 张卡在等你处理', '2 张卡在等你处理', '1 份方案在等你点头']);
  assert.equal(systemEventText('这句定时的话没有开始，你收起了它。'), '这句定时的话没有开始，你收起了它。');
});

// Whoever reads the state has to say something for both; a new reader is looked at here.
test('every file that asks for the state of a waiting plan knows the due sentence too', () => {
  const asks = (word: string) => files(src).filter((path) => readFileSync(path, 'utf8').includes(`'${word}'`)).map((path) => path.slice(src.length).replaceAll('\\', '/')).sort();
  assert.deepEqual(asks('AWAITING_TURN_START'), ['components/uiNames.ts', 'utils/format.ts', 'utils/teamVoice.ts']);
  // shownStatus.ts: who waits for a click on such a sentence is not busy.
  assert.deepEqual(asks('AWAITING_PLAN_APPROVAL'), ['components/uiNames.ts', 'utils/format.ts', 'utils/shownStatus.ts', 'utils/teamVoice.ts']);
});
