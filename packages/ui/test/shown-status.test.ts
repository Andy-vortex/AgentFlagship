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
import { openRunWords } from '../src/utils/deliveryWords.ts';
import { memberNow, runNow } from '../src/utils/memberState.ts';
import { getPlanStatusMeta, getThreadStatusMeta } from '../src/utils/format.ts';
import { RESUME_AGAIN, clockSince, isAtWork, partlyAmong, shownStatus, stateNamed, stateOf } from '../src/utils/shownStatus.ts';
import { memberPresence, pendingCards, systemEventText, threadEvent, workLine } from '../src/utils/teamVoice.ts';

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

const words = (threads: ThreadNode[]) => openRunWords({ sessionId: 's', runId: 'r', execution: 'working', review: 'waiting', reason: 'ACTIVE' }, threads).title;

/** Whether the usage panel and the roster count a member among those at work. */
const atWork = (who: AgentInfo, threads: ThreadNode[]) => memberNow({ agent: who, isLeader: false, threads, planStatus: undefined, signals: null }).tone === 'working';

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
  assert.equal(atWork(away, []), false);
  assert.deepEqual([PART, UNSEEN].map((partlyPaused) => deskSignals('s', [], [thread({ partlyPaused })], [], true).byThread.get('t1')?.label), ['部分停着', '可能部分停着']);
  // It waits for the user: named before what the same member does besides, and before what others do.
  const both = [thread({ partlyPaused: PART }), thread({ id: 't2', title: '接口', updatedAt: 9 })];
  assert.equal(at(both)[0].threadId, 't1');
  assert.match(memberPresence({ agent, isLeader: false, latestThreads: both, officeMember: undefined }).sentence, /^「登录页」有一部分还停着/);
});

test('those of whom a part stands are counted for themselves', () => {
  const partly = thread({ partlyPaused: PART });
  const other = thread({ id: 't2', agentId: 'claude', agentName: 'claude', title: '接口' });
  assert.deepEqual([isAtWork(partly), atWork(agent, [partly])], [false, false]);
  const { who, progress, tone, thread: about } = workLine([partly])!;
  assert.deepEqual({ who, progress, tone, about: about.id }, { who: 'codex 的「登录页」有一部分还停着：点「看过程」，再点「再恢复一次」', progress: '1 件事做完 0 件', tone: 'partly', about: 't1' });
  assert.match(workLine([partly, other, thread({ id: 't3', paused: true })])!.who, /再恢复一次」，另有 1 件在做，另有 1 件已暂停$/);
  assert.match(workLine([partly, { ...other, partlyPaused: UNSEEN }])!.who, /^codex、claude 的 2 件事可能有一部分还停着/);
  const summary = flowSummary([partly, other], [], null);
  assert.deepEqual([summary.running, summary.members, summary.paused, summary.partly?.count, summary.partly?.list], [1, 1, 0, 1, '部分停着']);
  assert.deepEqual([partlyAmong([other]), partlyAmong([partly, thread({ partlyPaused: UNSEEN })])?.list], [null, '可能部分停着']);
  assert.deepEqual(workspaceActiveBadge(0, 'connected', 0, partlyAmong([partly])), { text: '1 件部分停着', live: false });
  assert.deepEqual(workspaceActiveBadge(1, 'connected', 1, partlyAmong([partly])), { text: '1 件在做 · 1 件已暂停 · 1 件部分停着', live: true });
  // The receipt of a run: also while somebody else goes on.
  assert.deepEqual([words([partly, other]), words([thread({ partlyPaused: PART, runId: 'x' })])], ['有成员部分停着', '这一轮还没结束']);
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
  assert.equal(atWork(away, []), false);
  // Another task of the same member goes on: that is what the member does.
  const both = [thread({ paused: true, updatedAt: 9 }), thread({ id: 't2', title: '接口' })];
  assert.equal(at(both)[0].threadId, 't2');
  assert.match(memberPresence({ agent, isLeader: false, latestThreads: both, officeMember: undefined }).sentence, /我在做「接口」/);
});

test('a paused one is not counted among those at work', () => {
  const paused = thread({ paused: true });
  const other = thread({ id: 't2', agentId: 'claude', agentName: 'claude', title: '接口' });
  assert.deepEqual([isAtWork(paused), isAtWork(other), atWork(agent, [paused]), atWork(agent, [thread()]), atWork(agent, [])], [false, true, false, true, true]);
  assert.equal(workLine([paused, other])!.who, 'claude 在做「接口」，另有 1 件已暂停');
  assert.equal(workLine([paused, thread({ ...other, paused: true })])!.who, 'codex、claude 已暂停，2 件事停在半路');
  assert.deepEqual([workLine([paused])!.tone, workLine([paused, other])!.tone], ['paused', 'working']);
  const { running, members, paused: n } = flowSummary([paused, other], [], null);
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
  ].map((threads) => words(threads) === '成员已暂停'), [true, true, false, false, false, false, false, true, false, false]);
});

test('how long: minutes and seconds, hours when there are any, never less than nothing', () => {
  assert.deepEqual([0, 187_400, 3_599_999, 3_727_000, -5].map((ms) => clockSince(1000, 1000 + ms)), ['00:00', '03:07', '59:59', '1:02:07', '00:00']);
});

// What follows counts, file by file, the known ways to look at a state beside memberState.ts, so that a new one has to be
// written down here with its reason. It reads the source as text and does not know what a value means. It does NOT see:
//  - a state taken from something else: the time of the last output, whether there is a receipt, an exit code, a line of text;
//  - a tone that is given on under another name, or compared with one that is not written there (`tone === bad`, a Map);
//  - a component that takes the right tone and draws or words it wrongly: test/state-outlets.test.ts looks at what is shown.
// Reviewing those is left to whoever reads the change.

/** Where a state is named that the kernel sends (of a thread, a plan or a member), how often, and why that is not a second answer to what somebody is at. */
const RAW: Record<string, [number, string]> = {
  'utils/shownStatus.ts': [17, 'the one place that makes the shown state'],
  'utils/memberState.ts': [21, 'the one place that makes the state of a member'],
  'utils/teamVoice.ts': [17, 'sentences by shown state; how many are queued besides; a card that nobody has answered; what the kernel did with a task'],
  'utils/format.ts': [14, 'colours by shown state; the name of a plan, or of a due sentence, in the history'],
  'utils/flowEvents.ts': [2, 'the reason beside a queued task; how many are queued'],
  'utils/deskSignals.ts': [3, 'which tasks and plans have something to press; memberState asks here for it'],
  'utils/historyWindow.ts': [2, 'a plan that nobody has answered stays in view'],
  'utils/localFolderProject.ts': [2, 'the states of a folder, not of a task'],
  'utils/timeline.ts': [1, 'a plan that nobody has answered is not folded'],
  'components/uiNames.ts': [8, 'the words of the flowchart, by name; whether the plan is done'],
  'components/AgentTaskNode.tsx': [7, 'the frame and the bar of the task; its sign and its word are asked for'],
  'components/ChatTimeline.tsx': [12, 'colours by shown state; how a run ended'],
  'components/Flow2DView.tsx': [12, 'the edges, by shown state; whether the plan is done'],
  'components/GroupChat.tsx': [6, 'whether the run is over; a plan that nobody has answered'],
  'components/InspectorPane.tsx': [7, 'whether there is something to pause, resume or end'],
  'components/LeftRail.tsx': [2, 'the conversations in the list, not the members'],
  'components/OfficeDirectoryView.tsx': [2, 'the filters of the list of tasks'],
  'components/PlanCards.tsx': [1, 'whether the plan can still be answered'],
  'components/RecoveryPanel.tsx': [1, 'the phase of a recovery'],
  'components/RunningWorkLine.tsx': [6, 'whether there is something to stop; whether the run is closed'],
  'components/TeamUsage.tsx': [4, 'which thread stands for the usage of a member'],
  'components/schedule/HeldTurnCard.tsx': [1, 'whether the sentence can still be started'],
  'components/schedule/useConversation.ts': [8, 'whether the kernel would skip a scheduled run: its own list, and a paused member keeps the run away too'],
  'office3d/logic/members.ts': [8, 'the finer word of a member that memberState calls at work; whose tasks are done'],
  'store/useOfficeStore.ts': [17, 'what was just started; which thread is selected first; plans; installing a tool'],
};
/** Who asks for the state of a task alone, with what and how often, without asking what its member is at, and why that is enough. */
const ASKS: Record<string, [string, string]> = {
  'utils/shownStatus.ts': ['.atWork:2 shownStatus:3 stateOf:3', 'the one place that makes the shown state'],
  'utils/memberState.ts': ['isLiveThread:3 stateOf:1 stateOfAgent:1', 'the one place that makes the state of a member'],
  'utils/teamVoice.ts': ['isLiveThread:1 stateOf:2', 'the sentence of a task; whether anything is open'],
  'utils/deskSignals.ts': ['stateOf:5', 'what the button of a task says'],
  'utils/flowEvents.ts': ['shownStatus:1', 'the edge to a task'],
  'office3d/logic/members.ts': ['isLiveThread:1 stateOf:1', 'the finer word; how many colleagues a member waits for'],
  'components/AgentTaskNode.tsx': ['shownStatus:1', 'the word and the frame of a task'],
  'components/ChatTimeline.tsx': ['shownStatus:4', 'the line of a task in the conversation'],
  'components/CommandPaletteModal.tsx': ['getThreadStatusMeta:1 shownStatus:1', 'a list of tasks'],
  'components/ConversationHeader.tsx': ['countAtWork:1', 'whether somebody writes: new output behind the button'],
  'components/FloatingWorkspaceWindow.tsx': ['countAtWork:1', 'the count of memberState'],
  'components/Flow2DView.tsx': ['getPlanStatusMeta:1', 'the name of the plan, beside the state of the leader'],
  'components/HistoryDrawer.tsx': ['getPlanStatusMeta:2', 'the plans of old conversations'],
  'components/InspectorPane.tsx': ['getThreadStatusMeta:2 stateOf:1', 'the details of one task'],
  'components/MemberControls.tsx': ['.atWork:1 stateOf:1', 'what can be pressed for one task'],
  'components/OfficeDirectoryView.tsx': ['getThreadStatusMeta:2 isLiveThread:3 shownStatus:2', 'the list of tasks and its filters; the line of a card is about the task of its chip'],
  'components/uiNames.ts': ['shownStatus:1', 'the words of the chart, for the leader of an older run'],
  'utils/deliveryWords.ts': ['isLiveThread:1 stateOf:1', 'whether something goes on of which the run is not known; the words of a halt'],
  'utils/threadBatches.ts': ['isLiveThread:2', 'what goes on beside a task whose run is not known; one that is over and in no run'],
  'components/rosterCard.ts': ['stateOf:1', 'the line about a task'],
};
/** The words of the signs. Whoever wants one takes the name that comes with the state. */
const SAYS: Record<string, [number, string]> = {
  'utils/memberState.ts': [4, 'the one table'],
  'utils/shownStatus.ts': [6, 'the words of a task'],
  'utils/teamVoice.ts': [2, 'the line over the composer'],
  'components/uiNames.ts': [3, 'the two counts, of numbers that they are given'],
  'components/RecoveryPanel.tsx': [1, 'the phase of a recovery'],
};
const PAUSE_READS: Record<string, number> = {
  'components/FloatingWorkspaceWindow.tsx': 2, 'components/Flow2DView.tsx': 2, 'components/InspectorPane.tsx': 1, 'utils/shownStatus.ts': 5,
};
/** How often each file reads the status that the kernel sent for a thread: is it queued, over, the same as before. None says or draws it. */
const STATUS_READS: Record<string, number> = {
  'components/AgentTaskNode.tsx': 4, 'components/ChatTimeline.tsx': 1, 'components/Flow2DView.tsx': 1, 'components/GroupChat.tsx': 1,
  'components/InspectorPane.tsx': 6, 'components/OfficeDirectoryView.tsx': 1, 'components/RecoveryPanel.tsx': 5, 'components/RunningWorkLine.tsx': 1, 'components/TeamUsage.tsx': 1,
  'components/schedule/useConversation.ts': 1,
  'office3d/logic/members.ts': 2, 'store/useOfficeStore.ts': 8, 'utils/deskSignals.ts': 1, 'utils/flowEvents.ts': 2, 'utils/memberState.ts': 1, 'utils/shownStatus.ts': 5, 'utils/teamVoice.ts': 6,
};
/** Who takes the status out of something, or asks for it by its name in brackets: `({ status }) =>`. */
const STATUS_TAKEN: Record<string, [number, string]> = {
  'components/DeliveryBoard.tsx': [1, 'the calls of a run, for the export'],
  'components/MemberMessage.tsx': [1, 'what is shown at the end of the line, made by whoever uses it'],
  'components/schedule/ScheduleEntry.tsx': [1, 'whether the scheduled runs are read'],
  'components/schedule/SchedulePanel.tsx': [1, 'the same'],
  'components/QualityMatrix.tsx': [1, 'the verdict on a criterion'],
  'components/world/ShopItemRow.tsx': [1, 'whether a piece is owned'],
  'components/world/ShopPanel.tsx': [1, 'the same'],
  'schedule/store.ts': [1, 'whether the scheduled runs are read'],
  'world/store.ts': [1, 'whether the world is read'],
  'components/world/browserKept.ts': [1, 'whether the world is read'],
  'components/world/shopFilter.ts': [1, 'whether a piece is owned'],
};
/** Who reads how far something is. It is a number of the kernel and does not say whether anybody is at it. */
const PROGRESS_READS: Record<string, [number, string]> = {
  'components/AgentTaskNode.tsx': [1, 'the bar of the task, and its number'],
  'components/CommandPaletteModal.tsx': [1, 'the number beside the state'],
  'components/HistoryDrawer.tsx': [3, 'the number of a conversation'],
  'components/RunningWorkLine.tsx': [2, 'the second half of the sentence: how many are done'],
  'components/world/ShopSets.tsx': [7, 'how much of a set is owned'],
  'localFolder/model.ts': [5, 'the reading of a folder'],
  'localFolder/store.ts': [5, 'the same'],
  'store/useOfficeStore.ts': [1, 'installing a tool'],
  'utils/localFolderProject.ts': [1, 'the reading of a folder'],
};
/** Who asks which tone it is, or looks something up by it: each may be a second table of colours or words. */
const TONE_READS: Record<string, [number, string]> = {
  'utils/memberState.ts': [2, 'the one place'],
  'utils/flowEvents.ts': [1, 'the count under the chart'],
  'utils/teamVoice.ts': [1, 'who is not there is not there after the disconnect either'],
  'components/MemberToneMark.tsx': [4, 'the one table of the signs'],
  'components/MemberAvatar.tsx': [2, 'the stroke through who is not there'],
  'components/AgentTaskNode.tsx': [1, 'the frame of a task that somebody is at'],
  'components/ConversationHeader.tsx': [1, 'who is not there is not shown'],
  'components/GroupChat.tsx': [1, 'the same'],
  'components/Flow2DView.tsx': [2, 'the leader is done with the plan'],
  'components/InspectorPane.tsx': [1, 'green words beside the sign'],
  'components/LeftRail.tsx': [3, 'red words beside the sign; what a click does'],
  'components/OfficeDirectoryView.tsx': [1, 'who is counted under 执行中'],
  'components/RunningWorkLine.tsx': [1, 'a dot where there is no sign'],
  'components/TeamUsage.tsx': [3, 'who is counted; the name of the sign beside the member'],
  'components/uiNames.ts': [2, 'the words of the leader in the chart'],
  'office3d/logic/voice.ts': [1, 'the tone of voice of a bubble'],
};
/** Who asks what a task or a member is at and does not give the receipts: the lines, each on purpose. */
const WITHOUT_RECEIPTS: Record<string, [number, string]> = {
  'utils/memberState.ts': [1, 'the line over the composer: it tells of the receipt itself'],
  'utils/teamVoice.ts': [3, 'the words of that line; an online model that is not set up and has no task'],
  'utils/deliveryWords.ts': [1, 'the receipt itself'],
};
/** Who asks why a member or a task is shown as it is: the answer of memberState.ts taken apart again. */
const WHY_READS: Record<string, [number, string]> = {
  'utils/memberState.ts': [8, 'the one place'],
  'utils/teamVoice.ts': [4, 'the words of the line over the composer'],
  'utils/deliveryWords.ts': [3, 'the words of a receipt whose run goes on'],
  'components/RunningWorkLine.tsx': [1, 'the words that belong to the answer'],
  'components/InspectorPane.tsx': [1, 'a task whose receipt waits, in the head of the pane'],
  'office3d/logic/pets.ts': [4, 'why a pet goes somewhere'],
};
/** Who reads the title that the kernel puts on a member: it stays there after the work. */
const TITLE_READS: Record<string, [number, string]> = {
  'utils/memberState.ts': [1, 'work outside the conversation'],
};
/** Who asks a receipt how far its run is: it says nothing of a member. */
const RECEIPT_READS: Record<string, [number, string]> = {
  'utils/memberState.ts': [2, 'whether a run is being checked'],
  'components/DeliveryBoard.tsx': [4, 'the receipt itself'],
  'components/Flow2DView.tsx': [5, 'the receipt, under the chart'],
  'components/RunningWorkLine.tsx': [2, 'the receipt that waits for the user'],
  'components/RoutingPolicyTab.tsx': [1, 'the members for a review'],
};
/** Who asks the state of one of several tasks under any name, or takes the word itself apart. */
const ANY_STATUS: Record<string, [number, string]> = {
  'components/ChatTimeline.tsx': [1, 'how many are done, for old records'],
  'components/RunningWorkLine.tsx': [1, 'whether there is something to stop'],
  'components/schedule/useConversation.ts': [1, 'whether a scheduled run has to wait'],
  'office3d/logic/members.ts': [1, 'who else of the run is not done'],
  'utils/flowEvents.ts': [1, 'the queue under the chart'],
  'utils/teamVoice.ts': [1, 'what else the member has'],
};
/** Who asks what a sign is called instead of what it stands for. */
const NAME_READS: Record<string, [number, string]> = {
  'components/schedule/scheduleDraft.ts': [1, 'the name of a schedule'],
};
/** A run does not say whether somebody is at it. */
const RUN_READS: Record<string, [number, string]> = {};
/** The words of a halt: in the one table; as the name of the button in what the kernel's refusal is told as; and about something else. */
const OWN_WORDS: Record<string, number> = { 'api/errors.ts': 1, 'components/BenchmarkTab.tsx': 1, 'utils/shownStatus.ts': 13 };
const files = (dir: string): string[] => readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? files(join(dir, e.name)) : /\.tsx?$/.test(e.name) ? [join(dir, e.name)] : []));

test('the known ways to look at a state beside memberState.ts are counted: a new one asks there, or says here why not', () => {
  const code = (path: string) => readFileSync(path, 'utf8').replace(/\/\*[\s\S]*?\*\/|^\s*\/\/.*$/gm, '');
  const states = 'PENDING|DISPATCHING|RUNNING|REVIEWING|REWORKING|DONE|FAILED|ASKING|ENDED|PLANNING|AWAITING_PLAN_APPROVAL|AWAITING_TURN_START|EXECUTING|COMPLETED';
  // `{ …, name, … }` or `{ name: other }` where it takes something apart: before `=`, `of`, or as what a function is given.
  const taken = (name: string) => `\\{(?:[^{}();]*[\\s,{])?${name}\\s*(?=[,}=:])[^{}();]*\\}(?=\\s*(?:=[^=>]|:|of\\b|(?:,[^()]*)?\\)\\s*(?:=>|\\{)))`;
  for (const [table, what, where] of [
    [RAW, new RegExp(`['"\`](${states})['"\`]|\\b(${states})\\??:`, 'g'), 'names a state'],
    [ASKS, /(?<!function )(?<!const )\b(isAtWork|isLiveThread|countAtWork|shownStatus|stateOfAgent|stateOf|getThreadStatusMeta|getPlanStatusMeta)\b(?=[(),])(?![^\n]*from ')|\.atWork\b/g, 'asks for the state of a task'],
    [STATUS_TAKEN, new RegExp(`${taken('status')}|\\b[a-z]\\w*\\[['"]status['"]\\]`, 'g'), 'takes the status out'],
    [PROGRESS_READS, new RegExp(`\\.progress\\b|${taken('progress')}`, 'g'), 'reads how far it is'],
    [TONE_READS, /\b(?:\w*T|t)one\s*[=!]==?\s*['"`](working|paused|partly|waiting|waitingOthers|failed|done|idle|absent)['"`]|\bTONE_NAMES\[\w+\]|\b\w+\[[\w.]*\btone\]|switch \([\w.]*\btone\)/g, 'asks for the tone'],
    [WITHOUT_RECEIPTS, /^(?!.*Signals \| null).*\b(?:threadNow|foremost|countAtWork|memberNow|flowSummary)\(.*\bnull\b.*$/gm, 'does not give the receipts'],
    [WHY_READS, /\.why\b(?=\s*[=!]==|\s*\)|\]|\.\w+\()/g, 'asks why'],
    [TITLE_READS, /\.currentTaskTitle\b/g, 'reads the title on a member'],
    [RECEIPT_READS, /\.(?:execution|review|integration)\b(?=\s*[=!]==|\s*\)|\]|\??\.\w+\()/g, 'asks a receipt'],
    [ANY_STATUS, /[tT]hreads\)?\??\.\w+\(\(?(\w+)\)?\s*=>[^\n]*?\b\1\??\.status\b|\.status\??\.(?:length\b|\w+\()/g, 'asks for the status of one of several tasks'],
    [NAME_READS, /\b(?:now|presence|sign)\??\.(?:name|mark)\b(?:\s*[=!]==|\??\.\w+\()/g, 'asks for the name of a sign'],
    [RUN_READS, /\.has(?:Active|Busy|Running|Live|Working)\b/g, 'asks a run whether somebody is at it'],
    [SAYS, /['"`>](在做|等你|等同事|出错了|在忙|执行中)['"`<]|人在忙|件在做/g, 'writes the word of a sign'],
  ] as const) {
    const seen = files(src).map((path) => [path.slice(src.length).replaceAll('\\', '/'), [...code(path).matchAll(what)].map(([name]) => name)] as const).filter(([, names]) => names.length);
    // One that asks something else than before is a new one too, although the count is the same.
    const found = Object.fromEntries(seen.map(([path, names]) => [path, table === ASKS ? [...new Set(names)].sort().map((name) => `${name}:${names.filter((n) => n === name).length}`).join(' ') : names.length]));
    assert.deepEqual(found, Object.fromEntries(Object.entries(table).map(([path, [n]]) => [path, n])), where);
    for (const [path, [, why]] of Object.entries(table)) assert.ok(why, path);
  }
  // A pause, whole or in part, is read in one place only; what is left are counts of them, and the note that names the processes.
  const reads = (what: RegExp) => Object.fromEntries(files(src).map((path) => [path.slice(src.length).replaceAll('\\', '/'),
    [...readFileSync(path, 'utf8').matchAll(what)].length]).filter(([, n]) => n));
  assert.deepEqual(reads(/\.(paused|partlyPaused|currentTaskPaused|currentTaskPartlyPaused)\b/g), PAUSE_READS);
  assert.deepEqual(reads(/\b(t|b|th|thr|x|picked|\w*[tT]hread)\??\.status\b/g), STATUS_READS, 'the status of a thread');
  // Nobody makes up words or a sign for it: both come with the state.
  const words = ['PAUSED', 'PARTLY', 'MAYBE_PARTLY'] as const;
  const own = new RegExp([...new Set(words.flatMap((kind) => [stateNamed(kind).list, stateNamed(kind).stuck])), '再恢复一次', '实时输出传输中', '正在执行：'].join('|'), 'g');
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
    // The line over the composer: its words belong to the `why` (state-outlets.test.ts presses it).
    const line = runNow({ threads: [], leader: lead, planStatus, receipt: undefined, signals: null })?.why ?? null;
    const says = memberPresence({ agent: lead, isLeader: true, latestThreads: [], officeMember: m });
    return [says.sentence, line, getPlanStatusMeta(planStatus).label, says.mark, `${lineBesideStatus(m)}，${m.doing}`];
  };
  assert.deepEqual(says('AWAITING_TURN_START', true), ['有句定时的话等你开始', 'held', '有句定时的话等你开始', '等你', '有句话等你开始，定时的这句话没有自动开始，等你点：「今天怎么样」']);
  // The same member leads another conversation: it says where, and that one has no line of it.
  assert.deepEqual(says('AWAITING_TURN_START', false), ['别的对话里有句定时的话等你开始', null, '就绪', '等你', '别处有句话等你开始，别的对话里有句定时的话等你开始']);
  assert.deepEqual(says('AWAITING_PLAN_APPROVAL', true).slice(0, 4), ['方案写好了，等你点头', 'approval', '方案待确认', '等你']);
  const waits = { sessionId: 's', planId: 'plan_12345678', messageId: 'm' };
  assert.deepEqual([approvalLabel({ ...waits, held: true }, '周报'), approvalLabel(waits, '周报')], ['等你点开始 → 周报', '待确认 → 周报 · 12345678']);
  const waiting = (heldTurn?: object) => ({ planPayload: { status: 'PENDING', heldTurn } }) as unknown as Parameters<typeof pendingCards>[1][number];
  assert.deepEqual([pendingCards(1, [waiting({})]), pendingCards(2, [waiting(), waiting({})]), pendingCards(1, [waiting()])], ['1 张卡在等你处理', '2 张卡在等你处理', '1 份方案在等你点头']);
  assert.equal(systemEventText('这句定时的话没有开始，你收起了它。'), '这句定时的话没有开始，你收起了它。');
});

// Whoever reads the state has to say something for both; a new reader is looked at here.
test('every file that asks for the state of a waiting plan knows the due sentence too', () => {
  const asks = (word: string) => files(src).filter((path) => readFileSync(path, 'utf8').includes(`'${word}'`)).map((path) => path.slice(src.length).replaceAll('\\', '/')).sort();
  assert.deepEqual(asks('AWAITING_TURN_START'), ['utils/format.ts', 'utils/memberState.ts']);
  assert.deepEqual(asks('AWAITING_PLAN_APPROVAL'), ['utils/format.ts', 'utils/memberState.ts']);
});
