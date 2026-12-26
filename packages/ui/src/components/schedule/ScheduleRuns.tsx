import React, { useEffect, useState } from 'react';
import { Check, CircleAlert, SkipForward, X } from 'lucide-react';
import type { ScheduleRunView, ScheduleView } from '@agent-office/shared';
import { describeFailure, type UiError } from '../../api/errors.ts';
import { seenKey, unreadRuns } from '../../schedule/runs.ts';
import { useScheduleStore } from '../../schedule/store';
import { FormFailure } from '../FormFailure';
import { OUTCOME_WORDS, fixText, outcomeOf, runWhen, type Outcome } from './scheduleText.ts';

/** Told apart by sign and word; the colour only helps. */
const SIGNS: Record<Outcome, [React.ComponentType<{ className?: string }>, string]> = {
  sent: [Check, 'text-emerald-700 dark:text-emerald-400'],
  broke: [CircleAlert, 'text-red-700 dark:text-red-300'],
  skipped: [SkipForward, 'text-amber-700 dark:text-amber-300'],
  failed: [X, 'text-red-700 dark:text-red-300'],
};

/** What became of one run: the reason as the local service gave it, and what can be done. */
export const RunLine: React.FC<{ run: ScheduleRunView; task: ScheduleView; approval: boolean; now: number; fresh?: boolean }> = ({ run, task, approval, now, fresh }) => {
  const outcome = outcomeOf(run);
  const [Sign, tone] = SIGNS[outcome];
  const fix = fixText(run, task, approval);
  return (
    <div data-testid="schedule-run" data-outcome={outcome} data-reason={run.reasonCode ?? undefined} className="flex items-start gap-2 text-ao-body">
      <Sign className={`mt-0.5 w-3.5 h-3.5 shrink-0 ${tone}`} aria-hidden="true" />
      <div className="min-w-0 flex-1">
        <p className="text-ao-primary">
          <span className="font-medium">{OUTCOME_WORDS[outcome]}</span>
          <span className="text-ao-secondary"> · {runWhen(run, now)} · {run.trigger === 'manual' ? '你点了立即运行' : '到点运行'}</span>
          {fresh && <span className="ml-1.5 px-1 rounded border border-ao-strong text-ao-caption text-ao-primary">新</span>}
        </p>
        {run.reason && <p className="text-ao-secondary break-words">{run.reason}</p>}
        {fix && <p className="text-ao-secondary break-words">怎么办：{fix}</p>}
      </div>
    </div>
  );
};

const FIRST = 5;

/** The history of a task. Having it open is looking at it: what did not work stops counting, and stays marked 「新」 while it is open. */
export const ScheduleRuns: React.FC<{ id: string; task: ScheduleView; approval: boolean; now: number }> = ({ id, task, approval, now }) => {
  const list = useScheduleStore((s) => s.runs[task.id]);
  const seen = useScheduleStore((s) => s.seen[task.id]);
  const look = useScheduleStore((s) => s.look);
  const loadOlder = useScheduleStore((s) => s.loadOlder);
  const runs = list?.runs ?? [];
  const [before] = useState(() => new Set(seen));
  const isFresh = (run: ScheduleRunView) => run.reasonCode !== null && !before.has(seenKey(run));
  const [all, setAll] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<UiError | null>(null);
  const unread = unreadRuns(runs, seen).length;
  useEffect(() => { if (unread) look(task.id); }, [unread, look, task.id]);
  // Everything that is new stands there at once.
  const shown = all ? runs.length : Math.max(FIRST, runs.findLastIndex(isFresh) + 1);
  const more = async () => {
    if (shown < runs.length) return setAll(true);
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      await loadOlder(task.id);
      setAll(true);
    } catch (err) {
      setError(describeFailure('loadSchedules', err));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div id={id} data-testid="schedule-runs" className="mt-2 pt-2 border-t border-ao-hairline space-y-2">
      {runs.length === 0 && <p className="text-ao-body text-ao-secondary">还没有运行过。</p>}
      {runs.length > 0 && (
        <ol className="space-y-2">
          {runs.slice(0, shown).map((run) => <li key={run.id}><RunLine run={run} task={task} approval={approval} now={now} fresh={isFresh(run)} /></li>)}
        </ol>
      )}
      {(shown < runs.length || list?.nextCursor) && (
        <button type="button" data-testid="schedule-runs-more" aria-disabled={busy} onClick={() => void more()} className="h-6 px-2 rounded-md text-ao-caption text-ao-primary ao-btn cursor-pointer">
          {busy ? '正在读取…' : '看更早的'}
        </button>
      )}
      {error && <FormFailure testId="schedule-runs-failed" headline={error.headline} hint={error.hint} detail={error} />}
    </div>
  );
};
