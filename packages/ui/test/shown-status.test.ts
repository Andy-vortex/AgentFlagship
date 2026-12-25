// Paused is a state of its own: nothing on the screen says, draws or counts a paused member as being at work.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import type { AgentInfo, ThreadNode } from '@agent-office/shared';
import { flowThreadStatusLabel, workspaceActiveBadge } from '../src/components/uiNames.ts';
import { rosterTaskLine } from '../src/components/rosterCard.ts';
import { factsBetween } from '../src/office3d/logic/bubbles.ts';
import { describeChanges, deriveMembers, lineBesideStatus, memberStatus, memberZoneOf, screenToneFor, statusSnapshot } from '../src/office3d/logic/members.ts';
import { deskSignals } from '../src/utils/deskSignals.ts';
import { flowSummary } from '../src/utils/flowEvents.ts';
import { getThreadStatusMeta } from '../src/utils/format.ts';
import { clockSince, isAgentBusy, isAtWork, isRunPaused, shownStatus } from '../src/utils/shownStatus.ts';
import { memberPresence, threadEvent, workLine } from '../src/utils/teamVoice.ts';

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
  ].map((threads) => isRunPaused({ sessionId: 's', runId: 'r' }, threads)), [true, true, false, false, false, false, false, true, false, false]);
});

test('how long: minutes and seconds, hours when there are any, never less than nothing', () => {
  assert.deepEqual([0, 187_400, 3_599_999, 3_727_000, -5].map((ms) => clockSince(1000, 1000 + ms)), ['00:00', '03:07', '59:59', '1:02:07', '00:00']);
});

/** Where the kernel's own status is looked at, how often, and why a paused thread is right there. */
const RAW: Record<string, [number, string]> = {
  'utils/shownStatus.ts': [7, 'the one place that makes the shown state'],
  'utils/format.ts': [5, 'words by shown state; the rest are the states of agents and plans'],
  'components/uiNames.ts': [3, 'words by shown state'],
  'components/ChatTimeline.tsx': [3, 'colours by shown state'],
  'components/rosterCard.ts': [3, 'words by shown state'],
  'utils/deskSignals.ts': [3, 'words by shown state'],
  'utils/flowEvents.ts': [1, 'counts by shown state'],
  'utils/teamVoice.ts': [20, 'words by shown state; LIVE: neither over nor given up'],
  'office3d/logic/members.ts': [13, 'paused is taken out first; ACTIVE: whom a queued one waits for'],
  'components/Flow2DView.tsx': [5, 'the status of an edge is the shown one'],
  'components/AgentTaskNode.tsx': [2, 'the colour of a rework'],
  'components/InspectorPane.tsx': [3, 'whether there is something to pause, resume or end'],
  'components/GroupChat.tsx': [3, 'whether the run is over'],
  'components/OfficeDirectoryView.tsx': [3, 'which threads are not over'],
  'components/RunningWorkLine.tsx': [3, 'whether there is something to stop'],
  'components/TeamUsage.tsx': [3, 'which thread stands for the usage of a member'],
  'components/RecoveryPanel.tsx': [1, 'the phase of a recovery'],
  'store/useOfficeStore.ts': [11, 'what was just started; which thread is selected first'],
  'utils/threadBatches.ts': [3, 'whether a run is over'],
};
const files = (dir: string): string[] => readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? files(join(dir, e.name)) : /\.tsx?$/.test(e.name) ? [join(dir, e.name)] : []));

test('every place that looks at the status of the kernel is known: a new one takes the shown state, or says here why not', () => {
  const found = Object.fromEntries(files(src).map((path) => [path.slice(src.length).replaceAll('\\', '/'),
    [...readFileSync(path, 'utf8').matchAll(/['"`](RUNNING|DISPATCHING|REWORKING)['"`]|\b(RUNNING|DISPATCHING|REWORKING):/g)].length]).filter(([, n]) => n));
  assert.deepEqual(found, Object.fromEntries(Object.entries(RAW).map(([path, [n]]) => [path, n])));
  // The pause itself is read in one place only.
  const reads = files(src).filter((path) => /\.paused\b/.test(readFileSync(path, 'utf8'))).map((path) => path.slice(src.length).replaceAll('\\', '/')).sort();
  assert.deepEqual(reads, ['components/FloatingWorkspaceWindow.tsx', 'components/Flow2DView.tsx', 'components/RunningWorkLine.tsx', 'utils/shownStatus.ts'], 'counts of paused ones, and shownStatus');
});
