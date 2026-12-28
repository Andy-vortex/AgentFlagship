import { CircleHelp, History, RotateCw, Undo2 } from 'lucide-react';
import { useOfficeStore } from '../store/useOfficeStore';
import { leaveForPlace } from './disabledFocus';
import type { Unplaced } from '../utils/threadBatches';

/** Before the state of a task of a run that is over: it was that then. */
export const THEN = '那一轮：';

/** Beside whatever shows a run that is not the newest: which one, by a sign and in words, and the way back. */
export function PastRound({ index, back = false, className = '' }: { index: number; back?: boolean; className?: string }) {
  const toNewest = () => useOfficeStore.setState({ selectedRunId: 'latest', deliveryFocus: null, impactFocus: null });
  return (
    <span data-testid="past-round" className={`inline-flex flex-wrap items-center gap-1 text-ao-caption text-ao-primary ${className}`}>
      <History className="w-3 h-3 shrink-0" aria-hidden="true" />
      <span>第 {index} 轮（不是最新一轮）</span>
      {back && (
        <button type="button" data-testid="past-round-back" onClick={toNewest}
          className="min-h-6 px-2 rounded-md ao-btn text-ao-primary inline-flex items-center gap-1 cursor-pointer">
          <Undo2 className="w-3 h-3" aria-hidden="true" />
          回到最新一轮
        </button>
      )}
    </span>
  );
}

/** Of a task whose run is not known (utils/threadBatches.ts): that, and nothing about which one it may be. */
export const NOT_KNOWN = { asked: '正在核对属于哪一轮', unread: '没读到属于哪一轮' } as const satisfies Record<Unplaced, string>;

/** The same of the receipts (store/recoverySlice.ts, receiptsUnread): what waits for the user is told by them alone. */
export const RECEIPTS_UNREAD = { asked: '正在核对有没有要你处理的', unread: '没读到有没有要你处理的' } as const;

/** To read it again. Without the kernel there is nothing to press: when it is back, the whole conversation is read. */
export function ReadRunsAgain({ place }: { place: Unplaced | undefined }) {
  const again = useOfficeStore((s) => s.askForRunsAgain);
  const connected = useOfficeStore((s) => s.wsStatus === 'connected');
  if (place !== 'unread' || !connected) return null;
  return (
    <button type="button" data-testid="read-runs-again" onClick={(e) => { leaveForPlace(e.currentTarget); again(); }}
      className="min-h-6 px-2 rounded-md ao-btn text-ao-caption text-ao-primary inline-flex items-center gap-1 whitespace-nowrap cursor-pointer">
      <RotateCw className="w-3 h-3" aria-hidden="true" />
      再读一次
    </button>
  );
}

export function RunNotKnown({ place, className = '' }: { place: Unplaced; className?: string }) {
  return (
    <span data-testid="run-not-known" role="status" className={`inline-flex flex-wrap items-center gap-1 text-ao-caption text-ao-primary ${className}`}>
      <CircleHelp className="w-3 h-3 shrink-0" aria-hidden="true" />
      <span>有的活{NOT_KNOWN[place]}</span>
      <ReadRunsAgain place={place} />
    </span>
  );
}
