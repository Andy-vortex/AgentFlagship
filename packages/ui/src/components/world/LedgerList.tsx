// The ledger list (block B14): a fixed-row-height window over the loaded entries, so a thousand
// entries keep a few dozen rows in the DOM. Keyboard: arrows, PageUp/PageDown, Home/End move one
// row at a time and the scroll follows. New entries at the top never pull a reader who scrolled down.
import React, { useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { ArrowUp, Loader2 } from 'lucide-react';
import type { LedgerEntry } from '@agent-office/shared';
import type { UiError } from '../../api/errors.ts';
import { describeLedgerEntry, fullTime, relativeTime, type LedgerTextContext } from './ledgerText.ts';
import {
  keyTarget,
  newEntriesPlan,
  revealScrollTop,
  rowsPerPage,
  shouldLoadMore,
  topChange,
  visibleRange,
} from './ledgerWindow.ts';
import { ledgerCountText } from './walletModel.ts';

const FOOTER_HEIGHT = 48;
/**
 * A row's height: who and why (up to two lines), the money in full, then kind, detail and time (block P3c:
 * nothing a reader needs is cut off with an ellipsis). Every window helper gets it passed in.
 */
export const LEDGER_LIST_ROW_HEIGHT = 80;
const ROW = LEDGER_LIST_ROW_HEIGHT;
export const RELOADED_TEXT = '账本已重新加载，现在从最新的一条开始显示。';

export interface LedgerListProps {
  /** Changes when the filter changes: scroll, focus and the "new entries" count start over. */
  feedKey: string;
  entries: LedgerEntry[];
  hasMore: boolean;
  loadingMore: boolean;
  /** A failed page (older or a refresh) while entries are on screen. */
  failure: UiError | null;
  /** Which page failed: a refresh of the first page shows at the top, an older page at the bottom. */
  failureAt: 'first' | 'older';
  text: LedgerTextContext;
  label: string;
  onLoadMore: () => void;
  onRetry: () => void;
  /** Spoken updates for the drawer's live region. */
  onAnnounce: (text: string) => void;
}

interface Seen {
  key: string;
  topId: number | null;
  /** New entries that arrived while the reader was scrolled down. */
  pending: number;
  /** The list was replaced by a fresh first page (after a reconnect) and the reader taken back to the top. */
  reloaded: boolean;
}

export const LedgerList: React.FC<LedgerListProps> = ({
  feedKey, entries, hasMore, loadingMore, failure, failureAt, text, label, onLoadMore, onRetry, onAnnounce,
}) => {
  const countId = useId();
  const scrollerRef = useRef<HTMLDivElement | null>(null);
  const listRef = useRef<HTMLDivElement | null>(null);
  const [viewport, setViewport] = useState(480);
  // scroll.top mirrors the scroller; `forced` goes up when the code (not the user) moves it.
  const [scroll, setScroll] = useState({ top: 0, forced: 0 });
  const [active, setActive] = useState(0);
  const [focusRequest, setFocusRequest] = useState(0);
  const [now, setNow] = useState(() => Date.now());
  const topId = entries.length ? entries[0].id : null;
  const [seen, setSeen] = useState<Seen>({ key: feedKey, topId, pending: 0, reloaded: false });

  // Adjust during render (React's pattern for state that follows props): a new filter starts over;
  // new entries on top either just appear (reader at the top) or keep the reader's rows in place.
  // A whole list replaced by a fresh first page is not "new entries": back to the top, say so.
  if (seen.key !== feedKey) {
    setSeen({ key: feedKey, topId, pending: 0, reloaded: false });
    setScroll((s) => ({ top: 0, forced: s.forced + 1 }));
    setActive(0);
  } else if (seen.topId !== topId) {
    const change = topChange(entries, seen.topId);
    if (change.kind === 'replaced') {
      setSeen({ key: feedKey, topId, pending: 0, reloaded: true });
      setScroll((s) => ({ top: 0, forced: s.forced + 1 }));
      setActive(0);
    } else {
      const plan = newEntriesPlan({ scrollTop: scroll.top, added: change.added, rowHeight: ROW });
      setSeen({ key: feedKey, topId, pending: plan.notify ? seen.pending + change.added : seen.pending, reloaded: seen.reloaded });
      if (change.added > 0) setActive((a) => a + change.added);
      if (plan.notify) setScroll((s) => ({ top: plan.scrollTop, forced: s.forced + 1 }));
    }
  }

  useLayoutEffect(() => {
    const el = scrollerRef.current;
    if (el && Math.abs(el.scrollTop - scroll.top) >= 1) el.scrollTop = scroll.top;
    // Only when the code moved it; the user's own scrolling is already in the DOM.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [scroll.forced]);

  useEffect(() => {
    const el = scrollerRef.current;
    if (!el) return;
    // The observer reports the first size right away, then every change of the drawer height.
    const observer = new ResizeObserver(() => setViewport(el.clientHeight));
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => window.clearInterval(timer);
  }, []);

  useEffect(() => {
    if (seen.pending > 0) onAnnounce(`有 ${seen.pending} 条新流水`);
  }, [seen.pending, onAnnounce]);

  useEffect(() => {
    if (seen.reloaded) onAnnounce(RELOADED_TEXT);
  }, [seen.reloaded, onAnnounce]);

  const count = entries.length;
  const range = visibleRange({ count, scrollTop: scroll.top, viewportHeight: viewport, rowHeight: ROW });
  const activeIndex = Math.min(active, Math.max(0, count - 1));
  // The one row Tab reaches: the active row while it is rendered, else the first row in view.
  const firstInView = Math.min(Math.max(0, count - 1), Math.floor(scroll.top / ROW));
  const tabbable = activeIndex >= range.start && activeIndex < range.end ? activeIndex : firstInView;

  useEffect(() => {
    if (shouldLoadMore({ end: range.end, count, hasMore, busy: loadingMore, failed: failure !== null })) onLoadMore();
  }, [range.end, count, hasMore, loadingMore, failure, onLoadMore]);

  useLayoutEffect(() => {
    if (focusRequest === 0) return;
    listRef.current?.querySelector<HTMLElement>(`[data-row-index="${activeIndex}"]`)?.focus({ preventScroll: true });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [focusRequest]);

  const onScroll = (e: React.UIEvent<HTMLDivElement>) => {
    const top = e.currentTarget.scrollTop;
    setScroll((s) => (s.top === top ? s : { top, forced: s.forced }));
    if (seen.pending > 0 && top < ROW / 2) setSeen((s) => ({ ...s, pending: 0 }));
    if (seen.reloaded && top > ROW) setSeen((s) => ({ ...s, reloaded: false }));
  };

  // Native listeners on the list (it is a list, not a widget, for screen readers): the keys move
  // one row, and focusing a row (click or Tab) makes it the active one.
  useEffect(() => {
    const list = listRef.current;
    if (!list) return;
    const onKeyDown = (e: KeyboardEvent) => {
      const target = keyTarget(e.key, activeIndex, count, rowsPerPage(viewport, ROW));
      if (target === null) return;
      e.preventDefault();
      const top = revealScrollTop(target, scroll.top, viewport, ROW);
      if (top !== scroll.top) setScroll((s) => ({ top, forced: s.forced + 1 }));
      setActive(target);
      setFocusRequest((n) => n + 1);
    };
    const onFocusIn = (e: FocusEvent) => {
      const index = Number((e.target as HTMLElement).dataset?.rowIndex);
      if (Number.isInteger(index)) setActive(index);
    };
    list.addEventListener('keydown', onKeyDown);
    list.addEventListener('focusin', onFocusIn);
    return () => {
      list.removeEventListener('keydown', onKeyDown);
      list.removeEventListener('focusin', onFocusIn);
    };
  }, [activeIndex, count, viewport, scroll.top]);

  // A footer or banner button that is about to turn into something else hands focus to a row.
  const focusRow = (index: number) => {
    setActive(index);
    setFocusRequest((n) => n + 1);
  };
  const loadOlder = () => {
    onLoadMore();
    focusRow(count - 1);
  };
  const retryAndKeepFocus = () => {
    onRetry();
    focusRow(failureAt === 'older' ? count - 1 : tabbable);
  };

  const backToTop = () => {
    setSeen((s) => ({ ...s, pending: 0 }));
    setScroll((s) => ({ top: 0, forced: s.forced + 1 }));
    setActive(0);
    setFocusRequest((n) => n + 1);
  };

  const rows: React.ReactNode[] = [];
  for (let i = range.start; i < range.end; i += 1) {
    const entry = entries[i];
    const line = describeLedgerEntry(entry, text);
    const time = fullTime(entry.createdAt);
    rows.push(
      <div
        key={entry.id}
        role="listitem"
        aria-posinset={i + 1}
        aria-setsize={hasMore ? -1 : count}
        aria-label={`${line.spoken}。${time}`}
        data-row-index={i}
        data-testid="ledger-row"
        tabIndex={i === tabbable ? 0 : -1}
        title={line.ids}
        style={{ top: i * ROW, height: ROW }}
        className="absolute left-0 right-0 px-3 py-1.5 flex items-center gap-3 border-b border-ao-hairline hover:bg-ao-hover focus:bg-ao-hover outline-none focus-visible:shadow-[inset_0_0_0_2px_var(--ao-accent)]"
      >
        <div className="min-w-0 flex-1" aria-hidden="true">
          <div data-testid="ledger-row-headline" className="text-ao-body leading-[18px] text-ao-primary line-clamp-2 break-words">{line.headline}</div>
          <div data-testid="ledger-row-money" className="text-ao-caption leading-4 text-ao-secondary font-mono-tabular">{line.money}</div>
          <div className="text-ao-caption leading-4 text-ao-muted truncate">
            <span>{line.kind}</span>
            <span> · {line.detail} · </span>
            <time dateTime={Number.isFinite(entry.createdAt) ? new Date(entry.createdAt).toISOString() : undefined} title={time}>
              {relativeTime(entry.createdAt, now)}
            </time>
          </div>
        </div>
        <div aria-hidden="true" data-testid="ledger-row-amount" className="shrink-0 flex flex-col items-end">
          <span className={`font-mono-tabular text-ao-body ${line.delta > 0 ? 'text-ao-primary font-medium' : 'text-ao-secondary'}`}>{line.amount}</span>
          <span className="text-ao-caption text-ao-muted">{line.amountLabel}</span>
        </div>
      </div>,
    );
  }

  return (
    <div className="relative flex-1 min-h-0 flex flex-col">
      {seen.pending > 0 && (
        <button
          type="button"
          data-testid="ledger-new-entries"
          onClick={backToTop}
          className="absolute top-2 left-1/2 -translate-x-1/2 z-10 h-7 px-3 rounded-full ao-btn-primary text-ao-body flex items-center gap-1 shadow-ao-card cursor-pointer"
        >
          <ArrowUp className="w-3.5 h-3.5" aria-hidden="true" />
          有 {seen.pending} 条新流水，回到顶部
        </button>
      )}
      <p id={countId} className="px-3 py-1 text-ao-caption text-ao-muted border-b border-ao-hairline" data-testid="ledger-count">
        {ledgerCountText(count, hasMore)}
      </p>
      {failure && failureAt === 'first' && (
        <div role="alert" className="px-3 py-1 flex items-center gap-2 border-b border-ao-hairline text-ao-caption text-ao-muted" data-testid="ledger-refresh-error">
          <span className="min-w-0 flex-1 truncate" title={failure.hint}>{failure.headline}，下面是之前读到的流水</span>
          <button type="button" onClick={retryAndKeepFocus} className="h-7 px-2 rounded-md ao-btn text-ao-body text-ao-primary cursor-pointer shrink-0">
            重试
          </button>
        </div>
      )}
      {seen.reloaded && (
        <p className="px-3 py-1 border-b border-ao-hairline text-ao-caption text-ao-secondary" data-testid="ledger-reloaded">{RELOADED_TEXT}</p>
      )}
      <div ref={scrollerRef} onScroll={onScroll} className="flex-1 min-h-0 overflow-y-auto" data-testid="ledger-scroller">
        <div
          ref={listRef}
          role="list"
          aria-label={label}
          aria-describedby={countId}
          className="relative"
          style={{ height: range.totalHeight }}
        >
          {rows}
        </div>
        <div style={{ height: FOOTER_HEIGHT }} className="px-3 flex items-center justify-center text-ao-caption text-ao-muted" data-testid="ledger-footer">
          {failure && failureAt === 'older' ? (
            <div role="alert" className="flex items-center gap-2 min-w-0">
              <span className="truncate" title={failure.hint}>{failure.headline}</span>
              <button type="button" onClick={retryAndKeepFocus} className="h-7 px-2 rounded-md ao-btn text-ao-body text-ao-primary cursor-pointer shrink-0">
                重试
              </button>
            </div>
          ) : loadingMore ? (
            <span className="flex items-center gap-1">
              <Loader2 className="w-3.5 h-3.5 animate-spin motion-reduce:animate-none" aria-hidden="true" />
              正在加载更早的流水…
            </span>
          ) : hasMore ? (
            <button type="button" onClick={loadOlder} className="h-7 px-2 rounded-md ao-btn-quiet text-ao-body text-ao-secondary hover:text-ao-primary cursor-pointer">
              加载更早的流水
            </button>
          ) : (
            <span data-testid="ledger-end">没有更早的了</span>
          )}
        </div>
      </div>
    </div>
  );
};
