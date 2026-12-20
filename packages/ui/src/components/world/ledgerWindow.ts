// Windowing for the ledger list (block B14): fixed-height rows, only the visible ones plus a small
// buffer are in the DOM. Pure functions; LedgerList.tsx and the tests use the same constants.

/** Every ledger row is exactly this tall (two text lines and padding). */
export const LEDGER_ROW_HEIGHT = 56;
/** Rows kept above and below the visible ones. */
export const LEDGER_OVERSCAN = 6;
/** Hard cap on rows in the DOM at once, whatever the viewport. */
export const LEDGER_MAX_ROWS = 60;
/** Ask for the next older page when the window ends this close to the last loaded row. */
export const LEDGER_LOAD_AHEAD = 10;

export interface WindowInput {
  count: number;
  scrollTop: number;
  viewportHeight: number;
  rowHeight?: number;
  overscan?: number;
  maxRows?: number;
}

export interface WindowRange {
  /** First rendered row (inclusive). */
  start: number;
  /** Last rendered row (exclusive). */
  end: number;
  /** Pixel offset of row `start`. */
  offsetTop: number;
  /** Height of the whole list. */
  totalHeight: number;
}

const whole = (value: number, min: number) => (Number.isFinite(value) ? Math.max(min, Math.floor(value)) : min);
const nonNegative = (value: number) => (Number.isFinite(value) ? Math.max(0, value) : 0);

/** Which rows to render. Any input that is not a finite number counts as 0 (or the default); never NaN. */
export function visibleRange(input: WindowInput): WindowRange {
  const count = whole(input.count, 0);
  const rowHeight = Number.isFinite(input.rowHeight) && (input.rowHeight as number) > 0 ? (input.rowHeight as number) : LEDGER_ROW_HEIGHT;
  const overscan = input.overscan === undefined ? LEDGER_OVERSCAN : whole(input.overscan, 0);
  const maxRows = input.maxRows === undefined ? LEDGER_MAX_ROWS : whole(input.maxRows, 1);
  const totalHeight = count * rowHeight;
  if (count === 0) return { start: 0, end: 0, offsetTop: 0, totalHeight: 0 };
  const viewport = nonNegative(input.viewportHeight);
  const scrollTop = Math.min(nonNegative(input.scrollTop), Math.max(0, totalHeight - viewport));
  const first = Math.min(count - 1, Math.floor(scrollTop / rowHeight));
  const visible = Math.max(1, Math.ceil((scrollTop + viewport) / rowHeight) - first);
  const start = Math.max(0, first - overscan);
  const end = Math.min(count, first + visible + overscan, start + maxRows);
  return { start, end, offsetTop: start * rowHeight, totalHeight };
}

/** Rows that fit in the viewport (for PageUp / PageDown), at least 1. */
export function rowsPerPage(viewportHeight: number, rowHeight: number = LEDGER_ROW_HEIGHT): number {
  return Math.max(1, Math.floor(nonNegative(viewportHeight) / (rowHeight > 0 ? rowHeight : LEDGER_ROW_HEIGHT)));
}

/** The scrollTop that brings row `index` fully into view, moving as little as possible. */
export function revealScrollTop(index: number, scrollTop: number, viewportHeight: number, rowHeight: number = LEDGER_ROW_HEIGHT): number {
  const top = whole(index, 0) * rowHeight;
  const current = nonNegative(scrollTop);
  const viewport = nonNegative(viewportHeight);
  if (top < current) return top;
  if (top + rowHeight > current + viewport) return Math.max(0, top + rowHeight - viewport);
  return current;
}

/** The row a key moves to, or null for keys the list does not handle. */
export function keyTarget(key: string, index: number, count: number, pageRows: number): number | null {
  if (count <= 0) return null;
  const at = Math.min(count - 1, whole(index, 0));
  const page = whole(pageRows, 1);
  const clamp = (i: number) => Math.max(0, Math.min(count - 1, i));
  switch (key) {
    case 'ArrowDown': return clamp(at + 1);
    case 'ArrowUp': return clamp(at - 1);
    case 'PageDown': return clamp(at + page);
    case 'PageUp': return clamp(at - page);
    case 'Home': return 0;
    case 'End': return count - 1;
    default: return null;
  }
}

/** Whether to ask for the next older page now. Never while one is loading or after a failure (the user retries). */
export function shouldLoadMore(input: { end: number; count: number; hasMore: boolean; busy: boolean; failed: boolean; ahead?: number }): boolean {
  if (!input.hasMore || input.busy || input.failed) return false;
  return input.end >= input.count - (input.ahead ?? LEDGER_LOAD_AHEAD);
}

/** How many entries (newest first) are newer than the one that was on top before; 0 when there was none. */
export function countNewer(entries: readonly { id: number }[], previousTopId: number | null): number {
  if (previousTopId === null) return 0;
  let n = 0;
  while (n < entries.length && entries[n].id > previousTopId) n += 1;
  return n;
}

/**
 * New entries arrived at the top. A reader at the top just sees them appear. A reader further down
 * keeps the rows they are looking at (the scroll moves down by the inserted height) and gets a
 * "有 N 条新流水" notice instead of being pulled back to the top.
 */
export function newEntriesPlan(input: { scrollTop: number; added: number; rowHeight?: number }): { notify: boolean; scrollTop: number } {
  const rowHeight = input.rowHeight ?? LEDGER_ROW_HEIGHT;
  const scrollTop = nonNegative(input.scrollTop);
  const added = whole(input.added, 0);
  if (added === 0 || scrollTop < rowHeight / 2) return { notify: false, scrollTop };
  return { notify: true, scrollTop: scrollTop + added * rowHeight };
}

/**
 * How the top of the list changed since `previousTopId` was on top:
 * - added: newer entries were put in front of it (a live payroll or purchase);
 * - replaced: it is gone. B11 replaced the whole list with a fresh first page that did not reach
 *   the entries held before (after a reconnect). The rows are not "new": the reader goes back to
 *   the top and is told the ledger was reloaded, instead of a scroll shift by a page of rows;
 * - none: same top (an older page was appended, or nothing changed).
 */
export function topChange(entries: readonly { id: number }[], previousTopId: number | null): { kind: 'none' | 'added' | 'replaced'; added: number } {
  if (previousTopId === null || !entries.length) return { kind: 'none', added: 0 };
  if (entries[0].id === previousTopId) return { kind: 'none', added: 0 };
  if (!entries.some((e) => e.id === previousTopId)) return { kind: 'replaced', added: 0 };
  const added = countNewer(entries, previousTopId);
  return added > 0 ? { kind: 'added', added } : { kind: 'none', added: 0 };
}
