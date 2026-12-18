// Block B14: the ledger list's windowing, keyboard moves, paging trigger and new-entry handling.
import assert from 'node:assert/strict';
import test from 'node:test';
import {
  LEDGER_MAX_ROWS,
  LEDGER_OVERSCAN,
  LEDGER_ROW_HEIGHT,
  countNewer,
  keyTarget,
  newEntriesPlan,
  revealScrollTop,
  rowsPerPage,
  shouldLoadMore,
  visibleRange,
} from '../src/components/world/ledgerWindow.ts';

const H = LEDGER_ROW_HEIGHT;
const VIEW = 560; // ten rows

function sane(r: ReturnType<typeof visibleRange>) {
  for (const v of Object.values(r)) assert.ok(Number.isFinite(v), JSON.stringify(r));
  assert.ok(r.start >= 0 && r.end >= r.start && r.end - r.start <= LEDGER_MAX_ROWS, JSON.stringify(r));
}

test('window: empty list renders nothing', () => {
  assert.deepEqual(visibleRange({ count: 0, scrollTop: 0, viewportHeight: VIEW }), { start: 0, end: 0, offsetTop: 0, totalHeight: 0 });
  assert.deepEqual(visibleRange({ count: 0, scrollTop: 500, viewportHeight: VIEW }), { start: 0, end: 0, offsetTop: 0, totalHeight: 0 });
});

test('window: one row, and exactly one screen of rows', () => {
  assert.deepEqual(visibleRange({ count: 1, scrollTop: 0, viewportHeight: VIEW }), { start: 0, end: 1, offsetTop: 0, totalHeight: H });
  const screen = visibleRange({ count: 10, scrollTop: 0, viewportHeight: VIEW });
  assert.deepEqual(screen, { start: 0, end: 10, offsetTop: 0, totalHeight: 10 * H });
  // A list that fits cannot scroll: a stray scrollTop is clamped.
  assert.deepEqual(visibleRange({ count: 10, scrollTop: 999, viewportHeight: VIEW }), screen);
});

test('window: 1000 rows at the top, in the middle and at the bottom', () => {
  const top = visibleRange({ count: 1000, scrollTop: 0, viewportHeight: VIEW });
  assert.deepEqual(top, { start: 0, end: 10 + LEDGER_OVERSCAN, offsetTop: 0, totalHeight: 1000 * H });
  const middle = visibleRange({ count: 1000, scrollTop: 500 * H, viewportHeight: VIEW });
  assert.deepEqual(middle, { start: 500 - LEDGER_OVERSCAN, end: 510 + LEDGER_OVERSCAN, offsetTop: (500 - LEDGER_OVERSCAN) * H, totalHeight: 1000 * H });
  const between = visibleRange({ count: 1000, scrollTop: 500 * H + H / 2, viewportHeight: VIEW });
  assert.equal(between.start, 500 - LEDGER_OVERSCAN);
  assert.equal(between.end, 511 + LEDGER_OVERSCAN, 'a half row at each edge');
  const bottom = visibleRange({ count: 1000, scrollTop: 1000 * H - VIEW, viewportHeight: VIEW });
  assert.deepEqual(bottom, { start: 990 - LEDGER_OVERSCAN, end: 1000, offsetTop: (990 - LEDGER_OVERSCAN) * H, totalHeight: 1000 * H });
  assert.deepEqual(visibleRange({ count: 1000, scrollTop: 10 ** 9, viewportHeight: VIEW }), bottom, 'past the end: the last screen');
  for (const r of [top, middle, between, bottom]) sane(r);
});

test('window: the container height changes', () => {
  const small = visibleRange({ count: 1000, scrollTop: 0, viewportHeight: 3 * H });
  const tall = visibleRange({ count: 1000, scrollTop: 0, viewportHeight: 20 * H });
  assert.equal(small.end, 3 + LEDGER_OVERSCAN);
  assert.equal(tall.end, 20 + LEDGER_OVERSCAN);
  // A huge window (a 4K screen) still has a bounded number of rows in the DOM.
  const huge = visibleRange({ count: 1000, scrollTop: 0, viewportHeight: 10_000 });
  assert.equal(huge.end - huge.start, LEDGER_MAX_ROWS);
  assert.deepEqual(visibleRange({ count: 1000, scrollTop: 0, viewportHeight: 0 }).end, 1 + LEDGER_OVERSCAN);
});

test('window: bad input never gives NaN', () => {
  const bad = [Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY, -5];
  for (const count of [...bad, 2.7, 1000]) {
    for (const scrollTop of [...bad, 0, 300]) {
      for (const viewportHeight of [...bad, 0, VIEW]) {
        sane(visibleRange({ count, scrollTop, viewportHeight }));
        sane(visibleRange({ count, scrollTop, viewportHeight, rowHeight: Number.NaN, overscan: Number.NaN, maxRows: Number.NaN }));
        sane(visibleRange({ count, scrollTop, viewportHeight, rowHeight: 0, overscan: -3, maxRows: 0 }));
      }
    }
  }
  assert.deepEqual(visibleRange({ count: 2.7, scrollTop: 0, viewportHeight: VIEW }).end, 2, 'a fractional count rounds down');
});

test('window: keyboard targets, paging and revealing the row', () => {
  assert.equal(keyTarget('ArrowDown', 0, 10, 5), 1);
  assert.equal(keyTarget('ArrowDown', 9, 10, 5), 9);
  assert.equal(keyTarget('ArrowUp', 0, 10, 5), 0);
  assert.equal(keyTarget('PageDown', 2, 10, 5), 7);
  assert.equal(keyTarget('PageDown', 8, 10, 5), 9);
  assert.equal(keyTarget('PageUp', 3, 10, 5), 0);
  assert.equal(keyTarget('Home', 7, 10, 5), 0);
  assert.equal(keyTarget('End', 0, 1000, 5), 999);
  assert.equal(keyTarget('a', 0, 10, 5), null);
  assert.equal(keyTarget('ArrowDown', 0, 0, 5), null, 'empty list');
  assert.equal(keyTarget('ArrowDown', 50, 10, 5), 9, 'an index past the end (list shrank) is clamped');
  assert.equal(rowsPerPage(VIEW), 10);
  assert.equal(rowsPerPage(0), 1);
  assert.equal(rowsPerPage(Number.NaN), 1);
  // Scroll follows: down past the bottom edge, up past the top edge, nothing when already visible.
  assert.equal(revealScrollTop(10, 0, VIEW), H);
  assert.equal(revealScrollTop(3, 0, VIEW), 0);
  assert.equal(revealScrollTop(2, 5 * H, VIEW), 2 * H);
  assert.equal(revealScrollTop(999, 0, VIEW), 1000 * H - VIEW);
  // Every row reached by End is inside the window computed for the new scroll position.
  const top = revealScrollTop(999, 0, VIEW);
  const r = visibleRange({ count: 1000, scrollTop: top, viewportHeight: VIEW });
  assert.ok(999 >= r.start && 999 < r.end);
});

test('window: when to load the next older page', () => {
  assert.equal(shouldLoadMore({ end: 16, count: 50, hasMore: true, busy: false, failed: false }), false);
  assert.equal(shouldLoadMore({ end: 40, count: 50, hasMore: true, busy: false, failed: false }), true);
  assert.equal(shouldLoadMore({ end: 50, count: 50, hasMore: false, busy: false, failed: false }), false, 'nothing older');
  assert.equal(shouldLoadMore({ end: 50, count: 50, hasMore: true, busy: true, failed: false }), false, 'one page at a time');
  assert.equal(shouldLoadMore({ end: 50, count: 50, hasMore: true, busy: false, failed: true }), false, 'after a failure the user retries');
});

test('window: new entries at the top notify a reader who scrolled down, and keep their rows in place', () => {
  const entries = [{ id: 12 }, { id: 11 }, { id: 10 }, { id: 9 }];
  assert.equal(countNewer(entries, 10), 2);
  assert.equal(countNewer(entries, 12), 0);
  assert.equal(countNewer(entries, null), 0, 'first load is not "new"');
  assert.equal(countNewer([], 5), 0);
  assert.deepEqual(newEntriesPlan({ scrollTop: 0, added: 3 }), { notify: false, scrollTop: 0 }, 'at the top: rows just appear');
  assert.deepEqual(newEntriesPlan({ scrollTop: H / 2 - 1, added: 3 }), { notify: false, scrollTop: H / 2 - 1 });
  assert.deepEqual(newEntriesPlan({ scrollTop: 40 * H, added: 3 }), { notify: true, scrollTop: 43 * H }, 'scrolled down: stay on the same rows');
  assert.deepEqual(newEntriesPlan({ scrollTop: 40 * H, added: 0 }), { notify: false, scrollTop: 40 * H });
  assert.deepEqual(newEntriesPlan({ scrollTop: Number.NaN, added: 3 }), { notify: false, scrollTop: 0 });
});
