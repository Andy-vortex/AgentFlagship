import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import type { AgentInfo, ChatMessage, ThreadNode } from '@agent-office/shared';
import { historyWindow } from '../src/utils/historyWindow.ts';
import { groupThreadsIntoRuns, type ThreadRunBatch } from '../src/utils/threadBatches.ts';
import { isVisible, liveWindow } from '../src/utils/timeline.ts';

type TimelineRow =
  | { kind: 'message'; key: string; msg: ChatMessage }
  | { kind: 'dispatch'; key: string; batch: ThreadRunBatch; leaderName?: string; agentById: ReadonlyMap<string, AgentInfo> };

function interleave(
  messages: ChatMessage[],
  batches: ThreadRunBatch[],
  firstPage: boolean,
  leaderName: string | undefined,
  agentById: ReadonlyMap<string, AgentInfo>,
): TimelineRow[] {
  if (messages.length === 0) return [];
  const from = firstPage ? -Infinity : messages[0].timestamp;
  const pending = batches.filter((b) => b.startedAt >= from).sort((a, b) => a.startedAt - b.startedAt);
  const out: TimelineRow[] = [];
  let i = 0;
  for (const msg of messages) {
    while (i < pending.length && pending[i].startedAt < msg.timestamp) {
      const batch = pending[i++];
      out.push({ kind: 'dispatch', key: batch.runId, batch, leaderName, agentById });
    }
    out.push({ kind: 'message', key: msg.id, msg });
  }
  while (i < pending.length) {
    const batch = pending[i++];
    out.push({ kind: 'dispatch', key: batch.runId, batch, leaderName, agentById });
  }
  return out;
}

/** 按 React.memo 默认浅比较语义，统计相邻两次渲染之间实际重渲染的逐条组件 key 列表。 */
function memoRerenderedKeys(prevRows: TimelineRow[], nextRows: TimelineRow[]): string[] {
  const prevByKey = new Map(prevRows.map((r) => [r.key, r]));
  const rerendered: string[] = [];
  for (const next of nextRows) {
    const prev = prevByKey.get(next.key);
    if (!prev || prev.kind !== next.kind) {
      rerendered.push(next.key);
      continue;
    }
    if (next.kind === 'message' && prev.kind === 'message') {
      if (!Object.is(prev.msg, next.msg)) rerendered.push(next.key);
    } else if (next.kind === 'dispatch' && prev.kind === 'dispatch') {
      if (
        !Object.is(prev.batch, next.batch) ||
        !Object.is(prev.leaderName, next.leaderName) ||
        !Object.is(prev.agentById, next.agentById)
      ) {
        rerendered.push(next.key);
      }
    }
  }
  return rerendered;
}

function buildLongSession(): { messages: ChatMessage[]; threads: ThreadNode[]; agentById: Map<string, AgentInfo> } {
  const now = 1_700_000_000_000;
  const messages: ChatMessage[] = [];
  for (let i = 0; i < 1000; i++) {
    const kind =
      i % 20 === 0
        ? 'PLAN_APPROVAL_CARD'
        : i % 20 === 19
          ? 'EXECUTION_FEEDBACK'
          : i % 2 === 0
            ? 'USER_TEXT'
            : 'SYSTEM_EVENT';
    messages.push({
      id: `msg_${i}`,
      sessionId: 'sess_long',
      senderId: kind === 'USER_TEXT' ? 'user' : 'claude',
      type: kind,
      content: `消息内容 #${i}`,
      attachments: [],
      timestamp: now - (1000 - i) * 10_000,
      ...(kind === 'PLAN_APPROVAL_CARD'
        ? {
            planPayload: {
              planId: `p_${i}`,
              runId: `run_p_${i}`,
              status: i === 980 ? 'PENDING' : 'APPROVED',
              revisionCount: 0,
              planMarkdown: '## Plan',
              proposedTasks: [],
            },
          }
        : {}),
    });
  }

  const threads: ThreadNode[] = [];
  for (let r = 0; r < 50; r++) {
    for (let k = 0; k < 3; k++) {
      const idx = r * 3 + k;
      threads.push({
        id: `thr_${idx}`,
        sessionId: 'sess_long',
        runId: `run_p_${r * 20}`,
        agentId: k === 0 ? 'claude' : k === 1 ? 'codex' : 'opencode',
        agentName: k === 0 ? 'Claude' : k === 1 ? 'Codex' : 'OpenCode',
        title: `任务 ${r}-${k}`,
        status: 'DONE',
        progress: 100,
        executionSpec: 'spec',
        targetFiles: ['src/a.ts'],
        attachments: [],
        latestLine: 'done',
        logSnapshot: 'log',
        attempt: 1,
        maxAttempts: 3,
        createdAt: now - (50 - r) * 200_000 + k * 1000,
        updatedAt: now - (50 - r) * 200_000 + k * 1000 + 5000,
      });
    }
  }

  const agentById = new Map<string, AgentInfo>([
    ['claude', { id: 'claude', name: 'claude', displayName: 'Claude', installed: true, status: 'IDLE', isSupervisor: true } as AgentInfo],
    ['codex', { id: 'codex', name: 'codex', displayName: 'Codex', installed: true, status: 'IDLE', isSupervisor: false } as AgentInfo],
    ['opencode', { id: 'opencode', name: 'opencode', displayName: 'OpenCode', installed: true, status: 'IDLE', isSupervisor: false } as AgentInfo],
  ]);

  return { messages, threads, agentById };
}

test('updating 1 message in a 1000-message session re-renders at most 2 timeline item components', () => {
  const { messages, threads, agentById } = buildLongSession();
  const batches = groupThreadsIntoRuns(threads);
  const pageBefore = historyWindow(messages.filter(isVisible));
  const rowsBefore = interleave(pageBefore.visible, batches, pageBefore.start === 0, 'Claude', agentById);
  assert.equal(rowsBefore.length, 105, 'expected 100 visible messages + 5 dispatch batches on current page');

  // 1) 流式更新最后一条消息内容
  const target = messages[999];
  const streamed = liveWindow({ messages }, { ...target, content: `${target.content} +delta`, streaming: true }, false);
  const pageAfterStream = historyWindow(streamed.messages.filter(isVisible));
  const rowsAfterStream = interleave(pageAfterStream.visible, batches, pageAfterStream.start === 0, 'Claude', agentById);
  const rerenderedStream = memoRerenderedKeys(rowsBefore, rowsAfterStream);
  assert.ok(rerenderedStream.length <= 2, `expected <= 2 re-renders on stream update, got ${rerenderedStream.length}`);
  assert.deepEqual(rerenderedStream, [target.id]);

  // 2) 流式结束（仅 streaming: true -> false，内容不变）必须触发该条消息重渲染
  const finished = liveWindow(streamed, { ...streamed.messages[999], streaming: false }, false);
  const pageAfterFinish = historyWindow(finished.messages.filter(isVisible));
  const rowsAfterFinish = interleave(pageAfterFinish.visible, batches, pageAfterFinish.start === 0, 'Claude', agentById);
  const rerenderedFinish = memoRerenderedKeys(rowsAfterStream, rowsAfterFinish);
  assert.ok(rerenderedFinish.length <= 2);
  assert.deepEqual(rerenderedFinish, [target.id]);

  // 3) 方案卡状态变更（PENDING -> APPROVED）必须触发该卡片重渲染，且不影响其他 104 项
  const planMsg = finished.messages[980];
  const approved = liveWindow(
    finished,
    { ...planMsg, planPayload: { ...planMsg.planPayload!, status: 'APPROVED', revisionCount: 1 } },
    false,
  );
  const pageAfterApprove = historyWindow(approved.messages.filter(isVisible));
  const rowsAfterApprove = interleave(pageAfterApprove.visible, batches, pageAfterApprove.start === 0, 'Claude', agentById);
  const rerenderedApprove = memoRerenderedKeys(rowsAfterFinish, rowsAfterApprove);
  assert.ok(rerenderedApprove.length <= 2);
  assert.deepEqual(rerenderedApprove, [planMsg.id]);
});

test('every field change on a message produces a new reference so React.memo never drops an update', () => {
  const { messages, threads, agentById } = buildLongSession();
  const batches = groupThreadsIntoRuns(threads);
  const base = messages[998];
  const toRows = (list: ChatMessage[]) => {
    const page = historyWindow(list.filter(isVisible));
    return interleave(page.visible, batches, page.start === 0, 'Claude', agentById);
  };
  const before = toRows(messages);

  const mutations: Array<[string, ChatMessage]> = [
    ['content', { ...base, content: 'updated content' }],
    ['streaming', { ...base, streaming: true }],
    ['timestamp', { ...base, timestamp: base.timestamp + 1 }],
    ['attachments', { ...base, attachments: [{ id: 'a1', originalName: 'a.txt', kind: 'document', size: 10, url: '/a', mimeType: 'text/plain' } as ChatMessage['attachments'][number]] }],
    ['skillUsed', { ...base, skillUsed: 'lint' }],
  ];

  for (const [field, mutated] of mutations) {
    const afterState = liveWindow({ messages }, mutated, false);
    const rerendered = memoRerenderedKeys(before, toRows(afterState.messages));
    assert.deepEqual(rerendered, [base.id], `changing ${field} must re-render ${base.id} and nothing else`);
  }
});

test('timeline components are wrapped in React.memo with stable Map lookup and thread-only signals', () => {
  const read = (rel: string) => readFileSync(new URL(`../src/components/${rel}`, import.meta.url), 'utf8');
  const timeline = read('ChatTimeline.tsx');
  assert.match(timeline, /export const UserMessage:[^\n]*=\s*React\.memo\(/);
  assert.match(timeline, /export const DispatchEvent:[^;{}]*\{[^}]*\}> = React\.memo\(/);
  assert.match(timeline, /export const RunSummary:[^\n]*=\s*React\.memo\(/);
  assert.match(timeline, /export const TimelineMessage:[^\n]*=\s*React\.memo\(/);
  assert.match(timeline, /export const ChatTimeline:[^;{}]*\{[^}]*\}> = React\.memo\(/);
  assert.match(timeline, /const MemoRecoveryPanel = React\.memo\(RecoveryPanel\)/);
  assert.match(timeline, /useThreadSignals\(\)/, 'DispatchEvent/RunSummary must use useThreadSignals so message streaming does not re-render them');
  assert.doesNotMatch(timeline, /\buseSignals\(/, 'ChatTimeline must not subscribe to full message-dependent useSignals');
  assert.doesNotMatch(timeline, /\bagents\??\.find\(/, 'DispatchEvent must use Map lookup instead of per-row agents.find');

  const feedback = read('ExecutionFeedbackCard.tsx');
  assert.match(feedback, /export const ExecutionFeedbackCard:[\s\S]*?=\s*React\.memo\(/);
  assert.doesNotMatch(feedback, /useOfficeStore\(\(s\)\s*=>\s*s\.ptyBuffers\)/, 'ExecutionFeedbackCard must not subscribe to whole ptyBuffers map');

  const planCards = read('PlanCards.tsx');
  assert.match(planCards, /export const StreamingPlanCard:[\s\S]*?=\s*React\.memo\(/);
  assert.match(planCards, /export const PlanApprovalCard:[\s\S]*?=\s*React\.memo\(/);

  const memberMessage = read('MemberMessage.tsx');
  assert.match(memberMessage, /export const MemberMessage:[\s\S]*?=\s*React\.memo\(/);

  const groupChat = read('GroupChat.tsx');
  assert.match(groupChat, /const onSent = useCallback\(/);
  assert.match(groupChat, /const scrollTo = useCallback\(/);
});
