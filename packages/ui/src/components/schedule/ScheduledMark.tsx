import React, { useEffect, useMemo, useSyncExternalStore } from 'react';
import { CalendarClock } from 'lucide-react';
import type { ChatMessage } from '@agent-office/shared';
import { useScheduleStore } from '../../schedule/store';
import { useOfficeStore } from '../../store/useOfficeStore';
import { renderFormattedText } from '../ChatStreaming';
import { fullTime, humanTime } from '../../utils/teamVoice';
import { senders } from './senders.ts';

const chip = 'inline-flex items-center gap-1 px-1.5 rounded border border-ao-strong text-ao-caption text-ao-primary max-w-full';

const Chip: React.FC<{ name: string; testId: string }> = ({ name, testId }) => (
  <span data-testid={testId} title={name ? `由定时任务「${name}」发起，不是你当场说的` : '由定时任务发起，不是你当场说的'} className={chip}>
    <CalendarClock className="w-3 h-3 shrink-0" aria-hidden="true" />
    <span className="truncate">定时发起{name && ` · ${name}`}</span>
  </span>
);

/** A sentence a scheduled task posted. The user wrote it, but did not say it now: never shown as 「你」. */
export const ScheduledMessage: React.FC<{ msg: ChatMessage }> = ({ msg }) => {
  const manual = useScheduleStore((s) => Object.values(s.runs).some((list) => list.runs.some((r) => r.messageId === msg.id && r.trigger === 'manual')));
  return (
    <div data-testid="scheduled-message" className="flex flex-col items-end gap-1 pl-12">
      <div className="max-w-full min-h-6 flex flex-wrap items-center justify-end gap-x-2 text-ao-caption text-ao-secondary">
        {msg.skillUsed && <span>用了技能 {msg.skillUsed}</span>}
        <Chip name={msg.source?.name ?? ''} testId="scheduled-chip" />
        {manual && <span>你点了立即运行</span>}
        <time dateTime={new Date(msg.timestamp).toISOString()} title={fullTime(msg.timestamp)}>{humanTime(msg.timestamp)}</time>
      </div>
      <div className="max-w-full rounded-2xl rounded-tr-md px-4 py-2 bg-ao-surface border border-dashed border-ao-strong text-ao-title leading-relaxed text-ao-primary whitespace-pre-wrap break-words">
        {renderFormattedText(msg.content)}
      </div>
    </div>
  );
};

/** On a plan card: the plan answers a sentence of a scheduled task. Nothing for every other plan. */
export const ScheduledPlanMark: React.FC<{ originMessageId?: string }> = ({ originMessageId: id }) => {
  const origin = useOfficeStore((s) => s.messages.find((m) => m.id === id));
  // Out of the loaded part of the history: whose message it was is asked for once.
  const asked = !origin && id ? id : undefined;
  useEffect(() => { if (asked) senders.ask(asked); }, [asked]);
  const read = useMemo(() => () => (asked ? senders.taskOf(asked) : undefined), [asked]);
  const far = useSyncExternalStore(senders.subscribe, read, read);
  const name = origin ? (origin.source?.kind === 'schedule' ? origin.source.name : undefined) : far;
  return name === undefined ? null : <Chip name={name} testId="plan-scheduled" />;
};
