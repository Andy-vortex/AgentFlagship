import React from 'react';
import { Pause, Play, Square } from 'lucide-react';
import type { ThreadNode } from '@agent-office/shared';
import { apiClient } from '../api/client';
import { useRefusal } from './useRefusal';

const ACTIONS = { pause: 'pauseMember', resume: 'resumeMember', abort: 'stopMember' } as const;

/**
 * 暂停 / 恢复 / 中止 of a member at work. That it is paused is the kernel's word (`thread.paused`), never this button's; what
 * the kernel did not do is said in `notice`, below the buttons.
 */
export function useMemberControls(thread: ThreadNode | null | undefined) {
  const { attempt, refusal } = useRefusal();
  const id = thread?.id ?? '';
  const paused = !!thread?.paused;
  const act = (action: keyof typeof ACTIONS) => void attempt(id, ACTIONS[action], () => apiClient.interveneThread(id, { action }));
  return {
    // One button for both, so that it keeps the focus when the answer comes.
    halt: (
      <button
        type="button"
        data-testid="member-halt"
        onClick={() => act(paused ? 'resume' : 'pause')}
        className="h-6 px-2 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 cursor-pointer ao-btn"
      >
        {paused ? <Play className="w-2.5 h-2.5" aria-hidden="true" /> : <Pause className="w-2.5 h-2.5" aria-hidden="true" />}
        <span>{paused ? '恢复' : '暂停'}</span>
      </button>
    ),
    abort: (
      <button
        type="button"
        aria-label="中止当前线程"
        onClick={() => act('abort')}
        title="中止当前线程"
        className="h-6 px-1 rounded-md bg-red-500/10 hover:bg-red-500/20 border border-red-500/30 text-red-600 dark:text-red-400 flex items-center cursor-pointer"
      >
        <Square className="w-2 h-2 fill-current" />
      </button>
    ),
    notice: refusal(id, '', 'mt-2'),
  };
}

export const PausedNote: React.FC = () => (
  <div role="status" data-testid="member-paused" className="mt-2 px-2.5 py-2 rounded-lg border border-ao-strong bg-ao-elevated flex items-start gap-1.5 text-ao-caption leading-snug">
    <Pause className="w-3.5 h-3.5 mt-0.5 shrink-0 text-ao-primary" aria-hidden="true" />
    <p className="min-w-0 break-words text-ao-secondary">
      <span className="font-medium text-ao-primary">已暂停。</span>
      它和它启动的程序都停着。现在发给它的话，恢复后才会读到；运行时限照常计时。
    </p>
  </div>
);
