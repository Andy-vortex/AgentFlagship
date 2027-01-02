import React, { useMemo } from 'react';
import { FileText, Image as ImageIcon } from 'lucide-react';
import type { AgentInfo, ChatMessage, ThreadNode } from '@agent-office/shared';
import { useOfficeStore } from '../store/useOfficeStore';
import { formatBytes, formatDuration } from '../utils/format';
import { shownStatus, type ShownStatus } from '../utils/shownStatus';
import { threadNow } from '../utils/memberState';
import type { ThreadRunBatch } from '../utils/threadBatches';
import { fullTime, humanTime, systemEventText, threadEvent } from '../utils/teamVoice';
import { renderFormattedText } from './ChatStreaming';
import { ExecutionFeedbackCard } from './ExecutionFeedbackCard';
import { MemberAvatar } from './MemberAvatar';
import { MemberMessage, messageAction } from './MemberMessage';
import { ToneSign } from './MemberToneMark';
import { PlanApprovalCard, StreamingPlanCard } from './PlanCards';
import { RecoveryPanel } from './RecoveryPanel';
import { ScheduledMessage } from './schedule/ScheduledMark';
import { useThreadSignals } from './useSignals';

const MemoRecoveryPanel = React.memo(RecoveryPanel);

export type TimelineItem = { kind: 'message'; msg: ChatMessage } | { kind: 'dispatch'; batch: ThreadRunBatch };

const STATE_TONE: Record<ShownStatus, string> = {
  PAUSED: 'text-ao-primary',
  PARTLY: 'text-ao-primary',
  MAYBE_PARTLY: 'text-ao-primary',
  PENDING: 'text-ao-muted',
  ASKING: 'text-amber-700 dark:text-amber-300',
  DISPATCHING: 'text-ao-accent',
  RUNNING: 'text-ao-accent',
  REWORKING: 'text-ao-accent',
  REVIEWING: 'text-amber-700 dark:text-amber-300',
  DONE: 'text-emerald-700 dark:text-emerald-400',
  UNFINISHED: 'text-amber-700 dark:text-amber-300',
  ENDED: 'text-ao-secondary',
  FAILED: 'text-red-600 dark:text-red-400',
};

/** 你说的话：靠右，淡淡的主色底。 */
export const UserMessage: React.FC<{ msg: ChatMessage }> = React.memo(({ msg }) => {
  const setPreviewAttachment = useOfficeStore((s) => s.setPreviewAttachment);
  return (
    <div className="flex flex-col items-end gap-1 pl-12">
      <div className="h-6 flex items-center gap-2 text-ao-caption text-ao-secondary">
        {msg.skillUsed && <span>用了技能 {msg.skillUsed}</span>}
        <span className="text-ao-secondary font-medium">你</span>
        <time title={fullTime(msg.timestamp)}>{humanTime(msg.timestamp)}</time>
      </div>
      <div className="max-w-full rounded-2xl rounded-tr-md px-4 py-2 bg-ao-accent-soft text-ao-title leading-relaxed text-ao-primary whitespace-pre-wrap break-words">
        {renderFormattedText(msg.content)}
      </div>
      {msg.attachments && msg.attachments.length > 0 && (
        <div className="flex flex-wrap justify-end gap-2">
          {msg.attachments.map((att) => (
            <button
              key={att.id}
              type="button"
              onClick={() => setPreviewAttachment(att)}
              className="h-7 px-2 rounded-lg flex items-center gap-2 text-ao-caption text-ao-secondary hover:text-ao-primary ao-btn cursor-pointer"
            >
              {att.kind === 'image' ? <ImageIcon className="w-3.5 h-3.5 text-ao-muted" aria-hidden="true" /> : <FileText className="w-3.5 h-3.5 text-ao-muted" aria-hidden="true" />}
              <span className="truncate max-w-[180px]">{att.originalName}</span>
              <span className="text-ao-muted">{formatBytes(att.size)}</span>
            </button>
          ))}
        </div>
      )}
    </div>
  );
});

/** 活分下去的那一刻：每位成员接手了哪件事，现在怎么样。点一行看它的过程。 */
export const DispatchEvent: React.FC<{
  batch: ThreadRunBatch;
  leaderName?: string;
  agentById?: ReadonlyMap<string, AgentInfo>;
}> = React.memo(({ batch, leaderName, agentById }) => {
  const agents = useOfficeStore((s) => (agentById ? null : s.agents));
  const fallbackAgentById = useMemo(
    () => (agents ? new Map(agents.map((a) => [a.id, a])) : null),
    [agents],
  );
  const lookup = agentById ?? fallbackAgentById;
  const selectThread = useOfficeStore((s) => s.selectThread);
  const signals = useThreadSignals();
  const people = new Set(batch.threads.map((t) => t.agentId)).size;
  return (
    <div className="pl-10" style={{ ['--ao-dot-ring' as string]: 'var(--ao-bg-canvas)' }}>
      <p className="h-6 flex items-center gap-2 text-ao-caption text-ao-secondary">
        <span>
          {leaderName ? `${leaderName} 把活分给了 ${people} 位成员` : `活分给了 ${people} 位成员`}
        </span>
        <time title={fullTime(batch.startedAt)}>{humanTime(batch.startedAt)}</time>
      </p>
      <ul className="mt-1 space-y-0.5">
        {batch.threads.map((t: ThreadNode) => {
          const ev = threadEvent(t);
          return (
            <li key={t.id}>
              <button
                type="button"
                onClick={() => selectThread(t.id, true, true, 'terminal')}
                title="看这件事的过程"
                className="w-full min-h-8 px-2 -mx-2 rounded-lg flex items-center gap-2 text-left text-ao-body hover:bg-ao-hover transition-colors duration-ao-fast cursor-pointer"
              >
                <MemberAvatar agent={lookup?.get(t.agentId)} fallbackName={t.agentName} size="sm" />
                <span className="flex-1 min-w-0 truncate text-ao-secondary">{ev.text}</span>
                <span className={`text-ao-caption shrink-0 inline-flex items-center gap-1 ${STATE_TONE[shownStatus(t)]}`}>
                  <ToneSign tone={threadNow(t, signals).tone} />
                  <span>{ev.state}</span>
                </span>
              </button>
            </li>
          );
        })}
      </ul>
    </div>
  );
});

/** 旧记录里没有总结消息时，由带队的人补一段这一轮的结果。 */
export const RunSummary: React.FC<{ batch: ThreadRunBatch; leaderId?: string; leaderName: string }> = React.memo(({ batch, leaderId, leaderName }) => {
  const selectThread = useOfficeStore((s) => s.selectThread);
  const signals = useThreadSignals();
  const done = batch.threads.filter((t) => shownStatus(t) === 'DONE').length;
  const failed = batch.threads.some((t) => shownStatus(t) === 'FAILED');
  const ended = batch.threads.filter((t) => shownStatus(t) === 'ENDED').length;
  const cut = batch.threads.filter((t) => shownStatus(t) === 'UNFINISHED').length;
  return (
    <MemberMessage senderId={leaderId} name={leaderName} timestamp={batch.threads.reduce((m, t) => Math.max(m, t.updatedAt), batch.startedAt)} testId="synthetic-run-feedback-card">
      <div className="mt-1 rounded-2xl rounded-tl-md bg-ao-surface border border-ao-hairline px-4 py-3 space-y-2">
        <p className="text-ao-title text-ao-primary">
          {failed || ended > 0 || cut > 0 ? `这一轮 ${batch.threads.length} 件事，做完 ${done} 件${cut > 0 ? `，${cut} 件可能没做完` : ''}${ended > 0 ? `，你中止了 ${ended} 件` : ''}${failed ? '，有没做成的' : ''}。` : `这一轮 ${batch.threads.length} 件事都做完了。`}
        </p>
        <ul className="divide-y divide-ao-hairline">
          {batch.threads.map((t) => (
            <li key={t.id} className="py-2 flex flex-wrap items-center gap-x-3 gap-y-1">
              <span className="flex-1 min-w-0 text-ao-body text-ao-secondary">
                <span className="text-ao-primary">{t.agentName}</span>「{t.title}」
                <span className={`ml-2 text-ao-caption inline-flex items-center gap-1 ${STATE_TONE[shownStatus(t)]}`}>
                  <ToneSign tone={threadNow(t, signals).tone} />
                  <span>{threadEvent(t).state}</span>
                </span>
                {t.receipt?.durationMs ? <span className="ml-2 text-ao-caption text-ao-muted">用了 {formatDuration(t.receipt.durationMs)}</span> : null}
                {t.receipt?.summary && <span className="block text-ao-caption text-ao-muted">{t.receipt.summary}</span>}
              </span>
              <span className="flex items-center gap-1">
                <button type="button" onClick={() => selectThread(t.id, true, true, 'receipt')} className={messageAction}>
                  看改动
                </button>
                <button type="button" onClick={() => selectThread(t.id, true, true, 'terminal')} className={messageAction}>
                  看过程
                </button>
              </span>
            </li>
          ))}
        </ul>
      </div>
    </MemberMessage>
  );
});

/** 一条消息 */
export const TimelineMessage: React.FC<{ msg: ChatMessage }> = React.memo(({ msg }) => {
  if (msg.type === 'USER_TEXT') return msg.source?.kind === 'schedule' ? <ScheduledMessage msg={msg} /> : <UserMessage msg={msg} />;
  if (msg.type === 'SUPERVISOR_PLAN' && !msg.planPayload) return <StreamingPlanCard message={msg} />;
  if ((msg.type === 'PLAN_APPROVAL_CARD' || msg.type === 'SUPERVISOR_PLAN') && msg.planPayload) {
    return (
      <div
        key={JSON.stringify([msg.sessionId, msg.id, msg.planPayload.planId, msg.planPayload.revisionCount])}
        id={'approval-' + msg.id}
        tabIndex={-1}
        className="rounded-xl outline-none focus-visible:ring-2 focus-visible:ring-[color:var(--ao-focus-ring)]"
      >
        <PlanApprovalCard message={msg} plan={msg.planPayload} />
      </div>
    );
  }
  if (msg.type === 'EXECUTION_FEEDBACK') return <ExecutionFeedbackCard message={msg} />;
  return (
    <p data-testid="system-message" className="py-1 flex items-center justify-center gap-2 text-ao-caption text-ao-secondary text-center">
      <span className="break-words">{systemEventText(msg.content)}</span>
      <time className="shrink-0" title={fullTime(msg.timestamp)}>
        {humanTime(msg.timestamp)}
      </time>
    </p>
  );
});

/** 整段对话：消息和「谁接手了什么」按时间排好，最后是需要你处理的交付和恢复。 */
export const ChatTimeline: React.FC<{
  items: TimelineItem[];
  leaderId?: string;
  leaderName?: string;
  summary: ThreadRunBatch | null;
  endRef: React.RefObject<HTMLDivElement>;
}> = React.memo(({ items, leaderId, leaderName, summary, endRef }) => {
  const agents = useOfficeStore((s) => s.agents);
  const agentById = useMemo(() => new Map(agents.map((a) => [a.id, a])), [agents]);
  return (
    <div className="py-6 space-y-6">
      {items.map((item) =>
        item.kind === 'message' ? (
          <TimelineMessage key={item.msg.id} msg={item.msg} />
        ) : (
          <DispatchEvent key={item.batch.runId} batch={item.batch} leaderName={leaderName} agentById={agentById} />
        ),
      )}
      {summary && <RunSummary batch={summary} leaderId={leaderId} leaderName={leaderName ?? '带队的成员'} />}
      <MemoRecoveryPanel />
      <div ref={endRef} />
    </div>
  );
});
