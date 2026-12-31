import React, { useEffect, useState, useSyncExternalStore } from 'react';
import { RefreshCw } from 'lucide-react';
import type { PlanCardShown } from '@agent-office/shared';
import type { FolderAnswer } from '../utils/localFolderProject';
import { sameLineup } from './Lineup';

type Routes = NonNullable<PlanCardShown['routes']>;
type Limits = PlanCardShown['limits'];
export type Told = { key?: string; shown?: string; routes?: Routes; limits?: Limits };
export interface News {
  /** What the card shows: while the kernel is asked again, what it said last. */
  routes?: Routes;
  /** Position limits from `PlanCardShown.limits`: kept while re-fetching, cleared when the kernel answers `null` or empty. */
  limits?: Limits;
  /** The card told something else before, without the user choosing anything on it: the tasks that go another way. */
  changed?: string[];
}

/** The tasks whose list is another one than before. */
export const changedTasks = (before: Routes = {}, now: Routes = {}): string[] =>
  Object.keys(now).filter((task) => !sameLineup(before[task], now[task]));

/** What is new on the card `now` for who has read `before`; nothing when it is another card (another choice on it). */
export function newsOf(before: Told | undefined, now: Told): string[] | undefined {
  if (!before?.shown || !now.shown || before.key !== now.key || before.shown === now.shown) return undefined;
  return changedTasks(before.routes, now.routes);
}

/** What one card has told so far. */
function createTold() {
  let state: { told?: Told; changed?: string[] } = {};
  const readers = new Set<() => void>();
  return {
    get: () => state,
    subscribe(reader: () => void) {
      readers.add(reader);
      return () => { readers.delete(reader); };
    },
    tell(now: Told) {
      if (!now.shown || (state.told?.shown === now.shown && state.told.key === now.key)) return;
      state = { told: now, changed: newsOf(state.told, now) };
      readers.forEach((reader) => reader());
    },
  };
}

export function useCardNews(key: string | undefined, { shown, routes, limits }: FolderAnswer): News {
  const [card] = useState(createTold);
  const last = useSyncExternalStore(card.subscribe, card.get, card.get);
  useEffect(() => card.tell({ key, shown, routes, limits }), [card, key, shown, routes, limits]);
  return {
    routes: routes ?? last.told?.routes,
    limits: limits !== undefined ? limits : last.told?.limits,
    changed: last.changed,
  };
}

/** Says that the card is not the one the user has read. */
export const CardUpdated: React.FC<{ news: News; titles: { id: string; title: string }[] }> = ({ news: { changed }, titles }) => (
  // Always there, so that it is read out when it gets words; without them it takes no room in the row of the buttons.
  <div role="status" className={changed ? 'w-full' : 'w-full -mt-2'}>
    {changed && (
      <p data-testid="card-updated" className="flex items-start gap-2 text-ao-body text-ao-primary">
        <RefreshCw className="mt-0.5 w-4 h-4 shrink-0" aria-hidden="true" />
        <span className="min-w-0 [overflow-wrap:anywhere]">
          {changed.length
            ? `设置变了，卡片已更新。谁来做或用什么模型和刚才不一样了：${changed.map((id) => titles.find((t) => t.id === id)?.title ?? id).join('、')}。`
            : '设置或文件夹的情况变了，卡片已更新。'}请看过现在的内容再确认。
        </span>
      </p>
    )}
  </div>
);
