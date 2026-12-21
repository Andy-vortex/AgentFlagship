// Block B14 against the fake kernel: the drawer's three filters through B11's ledger actions, paging
// to the end, failures and retries, live entries, and 1000 entries through the list window.
import assert from 'node:assert/strict';
import test from 'node:test';
import type { LedgerQuery } from '@agent-office/shared';
import type { FixtureSalary } from '../src/world/fixture.ts';
import { createHttpWorldAdapter, setWorldAdapter } from '../src/world/api.ts';
import { createFixtureWorld } from '../src/world/fixture.ts';
import { ledgerFeedKey } from '../src/world/model.ts';
import { useWorldStore } from '../src/world/store.ts';
import { filterQuery, walletVisible, type LedgerFilter } from '../src/components/world/walletModel.ts';
import { describeLedgerEntry } from '../src/components/world/ledgerText.ts';
import {
  LEDGER_MAX_ROWS,
  LEDGER_ROW_HEIGHT,
  countNewer,
  newEntriesPlan,
  revealScrollTop,
  shouldLoadMore,
  visibleRange,
} from '../src/components/world/ledgerWindow.ts';

const store = () => useWorldStore.getState();
const ALL: LedgerFilter = { kind: 'all' };
const TREASURY: LedgerFilter = { kind: 'treasury' };
const A: LedgerFilter = { kind: 'member', agentId: 'a' };
const feedOf = (f: LedgerFilter) => store().ledgers[ledgerFeedKey(filterQuery(f))] ?? null;

async function setup(salaries = 0, purchases = 0) {
  store().reset();
  const fx = createFixtureWorld({ seed: false, agents: ['a', 'b'], now: () => 1_000_000 });
  setWorldAdapter({ ...createHttpWorldAdapter(fx.fetch), subscribe: fx.subscribe });
  const tasks: FixtureSalary[] = Array.from({ length: salaries }, (_, i) => ({
    taskId: 't' + i, agentId: i % 2 ? 'b' : 'a', baseTier: ((i % 3) + 1) as 1 | 2 | 3, taskTitle: '任务 ' + i,
  }));
  if (tasks.length) fx.paySalaries('run-1', tasks);
  await store().load();
  // Alternating: a member buys (each item once), then the treasury buys a plant.
  const memberItems = ['apparel.head.cap-blue', 'apparel.top.shirt-red', 'apparel.bottom.jeans'];
  for (let i = 0; i < purchases; i++) {
    const out = i % 2
      ? await store().purchase('furniture.plant', { kind: 'treasury' })
      : await store().purchase(memberItems[i / 2], { kind: 'member', agentId: 'a' });
    assert.equal(out.ok, true, 'purchase ' + i);
  }
  return fx;
}

async function loadAll(filter: LedgerFilter, limit: number) {
  const query: LedgerQuery = { ...filterQuery(filter), limit };
  await store().loadLedger(query);
  let pages = 1;
  while (feedOf(filter)?.nextBefore !== null) {
    await store().loadMoreLedger(query);
    pages += 1;
    assert.ok(pages < 1000, 'paging ends');
  }
  return pages;
}

test('feeds: each filter loads its first page and older pages, to the end', async () => {
  await setup(9, 0); // a: 5 salaries, b: 4
  assert.equal(walletVisible(store().status, store().error), true);
  for (const [filter, total] of [[ALL, 9], [TREASURY, 9], [A, 5]] as const) {
    const query = { ...filterQuery(filter), limit: 2 };
    await store().loadLedger(query);
    assert.equal(feedOf(filter)?.entries.length, 2);
    assert.notEqual(feedOf(filter)?.nextBefore, null);
    await store().loadMoreLedger(query);
    assert.equal(feedOf(filter)?.entries.length, 4);
    while (feedOf(filter)?.nextBefore !== null) await store().loadMoreLedger(query);
    const feed = feedOf(filter)!;
    assert.equal(feed.entries.length, total, ledgerFeedKey(filterQuery(filter)));
    assert.equal(feed.nextBefore, null, '没有更早的了');
    const ids = feed.entries.map((e) => e.id);
    assert.deepEqual(ids, [...ids].sort((x, y) => y - x), 'newest first');
    assert.equal(new Set(ids).size, ids.length, 'no duplicates');
    // Past the end, asking again does nothing.
    const before = feed.entries;
    await store().loadMoreLedger(query);
    assert.equal(feedOf(filter)!.entries, before);
  }
});

test('feeds: switching filters keeps each view to its own entries', async () => {
  await setup(20, 4); // salaries for a and b; purchases: 2 by a, 2 by the treasury
  await store().loadLedger(filterQuery(A));
  await store().loadLedger(filterQuery(TREASURY));
  await store().loadLedger(filterQuery(ALL));
  await store().loadLedger(filterQuery(A)); // back again: merged, not mixed
  const a = feedOf(A)!;
  assert.ok(a.entries.length > 0 && a.entries.every((e) => e.agentId === 'a'));
  assert.ok(a.entries.some((e) => e.kind === 'purchase'), 'a member view has its purchases');
  const t = feedOf(TREASURY)!;
  assert.ok(t.entries.every((e) => e.treasuryDelta !== 0));
  assert.ok(t.entries.some((e) => e.kind === 'purchase' && e.agentId === null));
  assert.equal(t.entries.some((e) => e.kind === 'purchase' && e.agentId === 'a'), false, 'a member purchase does not move the treasury');
  assert.equal(feedOf(ALL)!.entries.length, 24);
  assert.equal(feedOf({ kind: 'member', agentId: 'b' }), null, 'a view not opened is not loaded');
});

test('feeds: a failed first page shows an error, and 重试 loads it', async () => {
  const fx = await setup(3, 0);
  fx.failNext('getLedger', 'before');
  await store().loadLedger(filterQuery(A));
  let feed = feedOf(A)!;
  assert.equal(feed.status, 'error');
  assert.equal(feed.entries.length, 0);
  assert.equal(feed.error?.kind, 'network');
  await store().loadLedger(filterQuery(A)); // the drawer's retry on an empty view
  feed = feedOf(A)!;
  assert.equal(feed.status, 'ready');
  assert.equal(feed.error, null);
  assert.equal(feed.entries.length, 2);
});

test('feeds: a failed older page keeps the rows, stops auto-paging, and 重试 continues', async () => {
  const fx = await setup(5, 0);
  const query = { ...filterQuery(ALL), limit: 2 };
  await store().loadLedger(query);
  fx.failNext('getLedger', 'before');
  await store().loadMoreLedger(query);
  let feed = feedOf(ALL)!;
  assert.equal(feed.entries.length, 2, 'rows stay');
  assert.equal(feed.status, 'ready');
  assert.notEqual(feed.error, null);
  assert.equal(shouldLoadMore({ end: 2, count: 2, hasMore: feed.nextBefore !== null, busy: false, failed: feed.error !== null }), false);
  await store().loadMoreLedger(query); // the footer's retry
  feed = feedOf(ALL)!;
  assert.equal(feed.error, null);
  assert.equal(feed.entries.length, 4);
});

test('feeds: a new payroll goes to the top of every view it belongs to', async () => {
  const fx = await setup(2, 0);
  await store().loadLedger(filterQuery(ALL));
  await store().loadLedger(filterQuery(A));
  await store().loadLedger(filterQuery({ kind: 'member', agentId: 'b' }));
  await store().loadLedger(filterQuery(TREASURY));
  const topBefore = { all: feedOf(ALL)!.entries[0].id, a: feedOf(A)!.entries[0].id };
  fx.paySalaries('run-2', [{ taskId: 'x', agentId: 'a', baseTier: 3, taskTitle: '修登录页' }, { taskId: 'y', agentId: 'a', baseTier: 1 }]);
  assert.equal(countNewer(feedOf(ALL)!.entries, topBefore.all), 2);
  assert.equal(countNewer(feedOf(A)!.entries, topBefore.a), 2);
  assert.equal(feedOf({ kind: 'member', agentId: 'b' })!.entries.length, 1, "b's view is untouched");
  assert.equal(feedOf(TREASURY)!.entries.length, 4);
  assert.equal(store().balances.members.a, 80 + 240 + 80);
  const line = describeLedgerEntry(feedOf(A)!.entries[1], {
    nameOf: () => '小林', isUninstalled: () => false, itemOf: () => null, catalogLoaded: false, view: 'member',
  });
  assert.equal(line.title, '小林 完成了《修登录页》，得 300 金币；其中金库 60');
  assert.equal(line.amount, '+240');
  // A reader 40 rows down is not pulled up: the list moves by the two new rows and says so.
  assert.deepEqual(newEntriesPlan({ scrollTop: 40 * LEDGER_ROW_HEIGHT, added: 2 }), { notify: true, scrollTop: 42 * LEDGER_ROW_HEIGHT });
  // A member's purchase reaches everything and that member's view, not the treasury's.
  assert.equal((await store().purchase('apparel.head.cap-blue', { kind: 'member', agentId: 'a' })).ok, true);
  assert.equal(feedOf(ALL)!.entries[0].kind, 'purchase');
  assert.equal(feedOf(A)!.entries[0].kind, 'purchase');
  assert.equal(feedOf(TREASURY)!.entries[0].kind, 'salary');
  assert.equal(feedOf({ kind: 'member', agentId: 'b' })!.entries.length, 1);
});

test('feeds: 1000 entries page in and the list window stays bounded everywhere', async () => {
  await setup(1000, 0);
  const pages = await loadAll(ALL, 200);
  assert.equal(pages, 5);
  const entries = feedOf(ALL)!.entries;
  assert.equal(entries.length, 1000);
  for (const viewport of [200, 560, 900, 1400]) {
    let maxRows = 0;
    // Scroll through the whole list a row at a time, as fast scrolling would.
    for (let top = 0; top <= entries.length * LEDGER_ROW_HEIGHT; top += LEDGER_ROW_HEIGHT / 2) {
      const r = visibleRange({ count: entries.length, scrollTop: top, viewportHeight: viewport });
      maxRows = Math.max(maxRows, r.end - r.start);
      assert.ok(r.end <= entries.length && r.start >= 0);
    }
    assert.ok(maxRows <= LEDGER_MAX_ROWS, `${viewport}px: ${maxRows} rows`);
    assert.ok(maxRows <= Math.ceil(viewport / LEDGER_ROW_HEIGHT) + 1 + 2 * 6, `${viewport}px: ${maxRows} rows`);
  }
  // End key: the last row is in the window.
  const top = revealScrollTop(999, 0, 560);
  const r = visibleRange({ count: 1000, scrollTop: top, viewportHeight: 560 });
  assert.equal(r.end, 1000);
  // The member view of the same ledger pages separately.
  await loadAll(A, 200);
  assert.equal(feedOf(A)!.entries.length, 500);
  assert.ok(feedOf(A)!.entries.every((e) => e.agentId === 'a'));
});

test('feeds: on a kernel without world routes nothing loads and the wallet stays hidden', async () => {
  store().reset();
  const fx = createFixtureWorld({ seed: false, agents: ['a'] });
  setWorldAdapter({ ...createHttpWorldAdapter(fx.fetch), subscribe: fx.subscribe });
  fx.setUnavailable(404);
  assert.equal(walletVisible(store().status, store().error), false, 'idle: hidden');
  await store().load();
  assert.equal(store().status, 'unavailable');
  assert.equal(walletVisible(store().status, store().error), false);
  await store().loadLedger(filterQuery(ALL));
  assert.equal(feedOf(ALL), null);
});
