import React, { useRef, useState } from 'react';
import { Pause, Play, Square, TriangleAlert } from 'lucide-react';
import type { PartlyPaused, ThreadNode } from '@agent-office/shared';
import { apiClient } from '../api/client';
import { clockSince, isAtWork, isPartlyPaused, isPaused, shownStatus } from '../utils/shownStatus';
import { useSharedSecondClock } from '../utils/useSharedClock';
import { useRefusal } from './useRefusal';

/**
 * 暂停 / 恢复 / 中止 of a member at work. That it is paused is the kernel's word, never this button's; what
 * the kernel did not do is said in `notice`, below the buttons, for as long as the member is in the state it was said about.
 */
export function useMemberControls(thread: ThreadNode | null | undefined) {
  const { attempt, refusal, clear } = useRefusal();
  const stop = useRefusal();
  const id = thread?.id ?? '';
  const paused = !!thread && isPaused(thread);
  const partly = !!thread && isPartlyPaused(thread);
  const live = !!thread && (paused || isAtWork(thread));
  const state = `${id}:${thread ? shownStatus(thread) : ''}${partly ? ':partly' : ''}`;
  const [seen, setSeen] = useState({ state, id, live });
  // How many 中止 have no answer yet, by member.
  const stops = useRef(0);
  const [stopping, setStopping] = useState<Record<string, number>>({});
  if (seen.state !== state) {
    setSeen({ state, id, live });
    clear();
    if (seen.id !== id || !live) stop.clear();
  }
  const halt = () => void attempt(state, paused || partly ? 'resumeMember' : 'pauseMember', () =>
    apiClient.interveneThread(id, { action: paused || partly ? 'resume' : 'pause' }));
  // Whatever else is under way, and as often as it is pressed: each press is sent.
  const abort = async () => {
    const count = (by: number) => setStopping((all) => ({ ...all, [id]: (all[id] ?? 0) + by }));
    count(1);
    await stop.attempt(`${id}:${stops.current++}`, 'stopMember', () => apiClient.interveneThread(id, { action: 'abort' }), id);
    count(-1);
  };
  return {
    // One button for both, so that it keeps the focus when the answer comes.
    halt: (
      <button
        type="button"
        data-testid="member-halt"
        onClick={halt}
        className="h-6 px-2 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 cursor-pointer ao-btn"
      >
        {paused || partly ? <Play className="w-2.5 h-2.5" aria-hidden="true" /> : <Pause className="w-2.5 h-2.5" aria-hidden="true" />}
        <span>{partly ? '再恢复一次' : paused ? '恢复' : '暂停'}</span>
      </button>
    ),
    abort: (
      <button
        type="button"
        aria-label="中止当前线程"
        onClick={() => void abort()}
        title="中止当前线程"
        className="h-6 px-1 rounded-md bg-red-500/10 hover:bg-red-500/20 border border-red-500/30 text-red-600 dark:text-red-400 flex items-center cursor-pointer"
      >
        <Square className="w-2 h-2 fill-current" />
      </button>
    ),
    notice: (
      <>
        {live && (stopping[id] ?? 0) > 0 && (
          <p role="status" data-testid="member-stopping" className="mt-2 text-ao-caption text-ao-secondary">已发出中止，等它停下…</p>
        )}
        {refusal(state, '', 'mt-2')}
        {stop.refusal(id, '', 'mt-2')}
      </>
    ),
  };
}

/** `since`: from when on, as the kernel tells it. The clock is not read out every second. */
export const PausedNote: React.FC<{ since?: number }> = ({ since }) => {
  const now = useSharedSecondClock(since !== undefined);
  return (
    <div data-testid="member-paused" className="mt-2 px-2.5 py-2 rounded-lg border border-ao-strong bg-ao-elevated flex items-start gap-1.5 text-ao-caption leading-snug">
      <Pause className="w-3.5 h-3.5 mt-0.5 shrink-0 text-ao-primary" aria-hidden="true" />
      <p className="min-w-0 break-words text-ao-secondary">
        <span role="status" className="font-medium text-ao-primary">已暂停</span>
        {since !== undefined && (
          <span role="timer" aria-live="off" data-testid="member-paused-for" className="font-medium font-mono-tabular text-ao-primary"> {clockSince(since, now)}</span>
        )}
        。它和它启动的程序都停着。它们不会再开始新的操作；暂停前已经交给系统的文件改动，可能还会落完。现在发给它的话，恢复后才会读到；停着的时间不算进运行时限。
      </p>
    </div>
  );
};

/** Not called paused, and not called running either: who of it still stands, as far as the kernel could tell, and why. */
export const PartlyPausedNote: React.FC<{ partly: PartlyPaused }> = ({ partly: { pids, reason } }) => (
  <div data-testid="member-partly-paused" className="mt-2 px-2.5 py-2 rounded-lg border border-ao-strong bg-ao-elevated flex items-start gap-1.5 text-ao-caption leading-snug">
    <TriangleAlert className="w-3.5 h-3.5 mt-0.5 shrink-0 text-ao-primary" aria-hidden="true" />
    <p className="min-w-0 break-words text-ao-secondary">
      <span role="status" className="font-medium text-ao-primary">{pids.length > 0 ? '有一部分还停着' : '可能有一部分还停着'}</span>
      {pids.length > 0
        ? `。没恢复的进程有 ${pids.length} 个（进程号 ${pids.join('、')}），其余的已经放开`
        : '。没能看清是哪些进程'}
      （{reason}）。点「再恢复一次」，让它全部继续；还是不行，就中止它再重新规划。这段时间照常算进运行时限。
    </p>
  </div>
);
