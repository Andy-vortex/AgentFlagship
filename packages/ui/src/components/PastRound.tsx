import { History, Undo2 } from 'lucide-react';
import { useOfficeStore } from '../store/useOfficeStore';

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
