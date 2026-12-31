// WP1-UI-4: global worktree-leftovers store, WS signal/reconnect fetching, and main-window LeftRail reminder.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { WorktreeLeftover, WorktreeLeftovers } from '@agent-office/shared';
import { openMiniPage, PageEvent, settle } from './fixtures/miniPage.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root,
  configFile: false,
  logLevel: 'error',
  esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null },
  optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());

const { document } = openMiniPage();
const docEl = (document as unknown as { documentElement?: Record<string, unknown> }).documentElement;
if (docEl) {
  if (!docEl.dataset) docEl.dataset = {};
  if (!docEl.classList) docEl.classList = { toggle() {}, add() {}, remove() {} };
}
Object.assign(globalThis, { MutationObserver: class { observe() {} disconnect() {} } });
const { createRoot } = await import('react-dom/client');

const { worktreeLeftoversReminder } = await vite.ssrLoadModule('/src/components/WorktreeLeftoversPanel.tsx');
const { createWorktreeLeftoversStore, useWorktreeLeftovers } = await vite.ssrLoadModule('/src/store/worktreeLeftovers.ts');
const { LeftRail } = await vite.ssrLoadModule('/src/components/LeftRail.tsx');
const { useOfficeStore } = await vite.ssrLoadModule('/src/store/useOfficeStore.ts');

const LIST_PATH = 'D:\\data\\worktree-leftovers.json';

function baseEntry(overrides: Partial<WorktreeLeftover> = {}): WorktreeLeftover {
  return {
    path: 'D:\\data\\worktrees\\sess-1\\thread-1',
    place: 'D:\\data\\worktrees\\sess-1\\thread-1',
    nowAt: null,
    session: 'sess-1',
    sessionTitle: '示例对话',
    thread: 'thread-1',
    repository: 'D:\\proj\\repo',
    why: '数据库里没有它的对话',
    foundAt: 1700000000000,
    state: 'left',
    note: null,
    confirmedAt: null,
    touched: false,
    stillRegistered: false,
    stillOver: true,
    underWay: false,
    quarantined: false,
    kind: 'member',
    notRemovableHere: null,
    ...overrides,
  };
}

function emptyDone(overrides: Partial<WorktreeLeftovers> = {}): WorktreeLeftovers {
  return {
    checked: 'done',
    checkedAt: 1700000001000,
    why: null,
    nothing: true,
    listPath: LIST_PATH,
    brokenFiles: [],
    brokenError: null,
    entries: [],
    ...overrides,
  };
}

function deferred<T>() {
  let resolve!: (v: T) => void;
  let reject!: (e: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

test('store fetches on connect and again on WORKTREE_LEFTOVERS_UPDATED signal', async () => {
  let calls = 0;
  const first = emptyDone({ nothing: false, entries: [baseEntry()] });
  const second = emptyDone({ nothing: true, entries: [] });
  const store = createWorktreeLeftoversStore(async () => {
    calls += 1;
    return calls === 1 ? first : second;
  });

  await store.getState().onConnected();
  assert.equal(calls, 1);
  assert.deepEqual(store.getState().data, first);

  await store.getState().onSignal();
  assert.equal(calls, 2);
  assert.deepEqual(store.getState().data, second);
});

test('late response from an older request is discarded and does not overwrite newer data', async () => {
  const req1 = deferred<WorktreeLeftovers>();
  const req2 = deferred<WorktreeLeftovers>();
  let calls = 0;
  const store = createWorktreeLeftoversStore(() => {
    calls += 1;
    return calls === 1 ? req1.promise : req2.promise;
  });

  const p1 = store.getState().onConnected();
  const p2 = store.getState().refresh();
  assert.equal(calls, 2);

  const fresh = emptyDone({ checked: 'done', nothing: true, entries: [] });
  const stale = emptyDone({ checked: 'not-yet', checkedAt: null, nothing: false, entries: [baseEntry()] });

  req2.resolve(fresh);
  await p2;
  assert.deepEqual(store.getState().data, fresh);

  req1.resolve(stale);
  await p1;
  assert.deepEqual(store.getState().data, fresh, 'stale earlier response must not overwrite newer data');
});

test('signals arriving during an in-flight fetch trigger exactly one follow-up fetch after it settles', async () => {
  const req1 = deferred<WorktreeLeftovers>();
  const req2 = deferred<WorktreeLeftovers>();
  let calls = 0;
  const store = createWorktreeLeftoversStore(() => {
    calls += 1;
    return calls === 1 ? req1.promise : req2.promise;
  });

  const p1 = store.getState().onConnected();
  assert.equal(calls, 1);

  // Multiple signals arrive while req1 is in flight: must NOT spawn concurrent requests.
  void store.getState().onSignal();
  void store.getState().onSignal();
  void store.getState().onSignal();
  assert.equal(calls, 1, 'signals during in-flight fetch must coalesce, not stack concurrent fetches');

  const first = emptyDone({ checked: 'not-yet', checkedAt: null, nothing: false, entries: [] });
  req1.resolve(first);
  await p1;
  await settle();
  assert.equal(calls, 2, 'exactly one follow-up fetch after in-flight fetch settles');

  const final = emptyDone({ checked: 'done', nothing: false, entries: [baseEntry()] });
  req2.resolve(final);
  await settle();
  assert.equal(calls, 2, 'no extra fetches once follow-up settles');
  assert.deepEqual(store.getState().data, final);
});

test('fetch failure preserves existing data and never clears it', async () => {
  const initial = emptyDone({ nothing: false, entries: [baseEntry()] });
  let shouldFail = false;
  const store = createWorktreeLeftoversStore(async () => {
    if (shouldFail) throw new Error('network down');
    return initial;
  });

  await store.getState().onConnected();
  assert.deepEqual(store.getState().data, initial);

  shouldFail = true;
  await store.getState().onSignal();
  assert.deepEqual(store.getState().data, initial, 'existing data must be kept on failure');
});

test('reminder covers all 4 visible states and 2 hidden states, including rail vs settings not-yet rule', () => {
  // Hidden 1: null
  assert.equal(worktreeLeftoversReminder(null, { surface: 'rail' }), null);
  assert.equal(worktreeLeftoversReminder(null, { surface: 'settings' }), null);

  // Hidden 2: done + nothing + no broken files
  assert.equal(worktreeLeftoversReminder(emptyDone(), { surface: 'rail' }), null);
  assert.equal(worktreeLeftoversReminder(emptyDone(), { surface: 'settings' }), null);

  // not-yet + 0 active: hidden on rail, "还在检查" in settings
  const notYetEmpty = emptyDone({ checked: 'not-yet', checkedAt: null, nothing: false, entries: [] });
  assert.equal(worktreeLeftoversReminder(notYetEmpty, { surface: 'rail' }), null);
  const notYetSettings = worktreeLeftoversReminder(notYetEmpty, { surface: 'settings' });
  assert.ok(notYetSettings);
  assert.equal(notYetSettings.icon, 'loader');
  assert.equal(notYetSettings.label, '还在检查');

  // Visible 1: active entries counted by stillOver (not just state === 'left')
  const mixed = emptyDone({
    nothing: false,
    entries: [
      baseEntry({ path: 'p1', state: 'left', stillOver: true }),
      baseEntry({ path: 'p2', state: 'half', stillOver: true }),
      baseEntry({ path: 'p3', state: 'gone', stillRegistered: true, stillOver: true }),
      baseEntry({ path: 'p4', state: 'gone', stillRegistered: false, stillOver: false }),
    ],
  });
  const r1 = worktreeLeftoversReminder(mixed, { surface: 'rail' });
  assert.ok(r1);
  assert.equal(r1.icon, 'alert');
  assert.equal(r1.label, '残留 3');
  assert.equal(r1.count, 3);
  assert.equal(r1.compactCount, '3');
  assert.match(r1.fullLabel, /3/);

  // Visible 2: 0 active + not-updated -> 清单没更新
  const notUpdated = emptyDone({ checked: 'not-updated', checkedAt: null, why: '锁不上', nothing: false, entries: [] });
  const r2 = worktreeLeftoversReminder(notUpdated, { surface: 'rail' });
  assert.ok(r2);
  assert.equal(r2.icon, 'alert');
  assert.equal(r2.label, '清单没更新');
  assert.equal(r2.compactCount, null);
  assert.match(r2.fullLabel, /清单没更新/);

  // Visible 3: 0 active + brokenFiles (even if nothing === true) -> 清单没更新
  const broken = emptyDone({ nothing: true, brokenFiles: ['D:\\data\\worktree-leftovers.broken-1.json'], entries: [] });
  const r3 = worktreeLeftoversReminder(broken, { surface: 'rail' });
  assert.ok(r3);
  assert.equal(r3.icon, 'alert');
  assert.equal(r3.label, '清单没更新');
  assert.equal(r3.compactCount, null);

  // Visible 4: fallback (done + !nothing + 0 active + no broken) -> 有残留
  const fallback = emptyDone({ checked: 'done', nothing: false, entries: [] });
  const r4 = worktreeLeftoversReminder(fallback, { surface: 'rail' });
  assert.ok(r4);
  assert.equal(r4.icon, 'alert');
  assert.equal(r4.label, '有残留');
  assert.equal(r4.compactCount, null);

  // Over 99 compact badge is "99+" while fullLabel keeps the real number
  const manyEntries = Array.from({ length: 120 }, (_, i) => baseEntry({ path: `p-${i}`, stillOver: true }));
  const rMany = worktreeLeftoversReminder(emptyDone({ nothing: false, entries: manyEntries }), { surface: 'rail' });
  assert.ok(rMany);
  assert.equal(rMany.label, '残留 120');
  assert.equal(rMany.compactCount, '99+');
  assert.ok(rMany.fullLabel.includes('120'), `fullLabel must keep real number: ${rMany.fullLabel}`);
});

test('LeftRail renders reminder in expanded/collapsed states, opens update tab, and keeps rail-settings-button intact', async () => {
  const openedTabs: Array<string | undefined> = [];
  const origOpenSettings = useOfficeStore.getState().openSettings;
  useOfficeStore.setState({
    leftRailExpanded: true,
    openSettings: (tab?: string) => {
      openedTabs.push(tab);
    },
  });
  useWorktreeLeftovers.setState({
    data: emptyDone({
      nothing: false,
      entries: Array.from({ length: 105 }, (_, i) => baseEntry({ path: `p-${i}`, stillOver: true })),
    }),
  });

  const container = document.createElement('div');
  document.body.appendChild(container);
  const app = createRoot(container as unknown as Element);
  try {
    // Expanded state
    app.render(React.createElement(LeftRail));
    await settle();
    const btn = container.querySelector('[data-testid="rail-leftovers-reminder"]');
    assert.ok(btn, 'rail-leftovers-reminder must be rendered in expanded LeftRail');
    assert.ok((btn.textContent ?? '').includes('残留 105'));
    assert.ok((btn.getAttribute('aria-label') ?? '').includes('105'));
    assert.ok((btn.getAttribute('title') ?? '').includes('105'));
    assert.ok(btn.querySelector('svg'), 'must render an icon (not color-only)');

    // Clicking reminder opens update tab
    btn.dispatchEvent(new PageEvent('click'));
    await settle();
    assert.deepEqual(openedTabs, ['update']);

    // Clicking rail-settings-button still opens cli tab
    const settingsBtn = container.querySelector('[data-testid="rail-settings-button"]');
    assert.ok(settingsBtn);
    settingsBtn.dispatchEvent(new PageEvent('click'));
    await settle();
    assert.deepEqual(openedTabs, ['update', 'cli']);

    // Collapsed state: shows 99+ and real number in aria-label
    useOfficeStore.setState({ leftRailExpanded: false });
    await settle();
    const compactBtn = container.querySelector('[data-testid="rail-leftovers-reminder"]');
    assert.ok(compactBtn, 'rail-leftovers-reminder must be rendered in collapsed LeftRail');
    assert.equal((compactBtn.textContent ?? '').trim(), '99+');
    assert.ok((compactBtn.getAttribute('aria-label') ?? '').includes('105'));
    assert.ok(compactBtn.querySelector('svg'));

    // Collapsed state with no count (not-updated): icon only, full aria-label
    useWorktreeLeftovers.setState({
      data: emptyDone({ checked: 'not-updated', checkedAt: null, nothing: false, entries: [] }),
    });
    await settle();
    const noCountBtn = container.querySelector('[data-testid="rail-leftovers-reminder"]');
    assert.ok(noCountBtn);
    assert.equal((noCountBtn.textContent ?? '').trim(), '');
    assert.ok((noCountBtn.getAttribute('aria-label') ?? '').includes('清单没更新'));
    assert.ok(noCountBtn.querySelector('svg'));

    // Hidden when clean or not-yet with 0 active
    useWorktreeLeftovers.setState({ data: emptyDone({ checked: 'not-yet', checkedAt: null, nothing: false, entries: [] }) });
    await settle();
    assert.equal(container.querySelector('[data-testid="rail-leftovers-reminder"]'), null);
    assert.doesNotMatch(container.textContent ?? '', /没有残留|没有发现残留/);

    useWorktreeLeftovers.setState({ data: emptyDone() });
    await settle();
    assert.equal(container.querySelector('[data-testid="rail-leftovers-reminder"]'), null);
  } finally {
    app.unmount();
    await settle();
    document.body.removeChild(container);
    useOfficeStore.setState({ openSettings: origOpenSettings, leftRailExpanded: true });
    useWorktreeLeftovers.setState({ data: null });
  }
});

test('new leftovers fetching store contains no setInterval polling', () => {
  const src = readFileSync(join(root, 'src/store/worktreeLeftovers.ts'), 'utf8');
  assert.doesNotMatch(src, /\bsetInterval\b/, 'worktreeLeftovers store must not use setInterval polling');
});
