// WP1-UI-3b: notRemovableHere, quarantined === null, and guarded strike-out flow.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, beforeEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type {
  WorktreeLeftover,
  WorktreeLeftoverInspectResponse,
  WorktreeLeftoverRemoveResponse,
  WorktreeLeftoverReport,
  WorktreeLeftoverState,
  WorktreeLeftoverStrikeOutResponse,
  WorktreeLeftovers,
} from '@agent-office/shared';
import { PageElement, PageEvent, openMiniPage, settle } from './fixtures/miniPage.ts';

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

const { window, document } = openMiniPage();
const proto = PageElement.prototype;

// ---- Deterministic clock & rAF for pressOrigin.ts ----
let clock = 1000;
const frames: (() => void)[] = [];
performance.now = () => clock;
Object.assign(globalThis, {
  requestAnimationFrame: (run: () => void) => {
    frames.push(run);
    return frames.length;
  },
  cancelAnimationFrame() {},
});
function frame(ms = 16) {
  clock += ms;
  for (const run of frames.splice(0)) run();
}

const rect = (left: number, top: number, width: number, height: number) => ({
  x: left,
  y: top,
  left,
  top,
  width,
  height,
  right: left + width,
  bottom: top + height,
});

function boxOf(el: PageElement) {
  const li = el.closest('[data-testid="worktree-leftover-entry"]');
  let rowIndex = 0;
  if (li && li.parentNode instanceof PageElement) {
    const siblings = [...li.parentNode.childNodes].filter(
      (n) => n instanceof PageElement && n.getAttribute('data-testid') === 'worktree-leftover-entry',
    );
    const idx = siblings.indexOf(li);
    if (idx >= 0) rowIndex = idx;
  }
  const yOff = rowIndex * 300;
  const place = el.closest('[data-focus-place]');
  if (el.hasAttribute('data-agreed-text')) {
    return rect(20, 40 + yOff, 560, 120);
  }
  if (
    el.getAttribute('data-testid') === 'worktree-leftover-strike-confirm' ||
    el.getAttribute('data-testid') === 'worktree-leftover-delete'
  ) {
    return rect(20, 180 + yOff, 160, 32);
  }
  if (
    el.getAttribute('data-testid') === 'worktree-leftover-strike-cancel' ||
    el.getAttribute('data-testid') === 'worktree-leftover-cancel-inspect'
  ) {
    return rect(200, 180 + yOff, 80, 32);
  }
  if (place && el === place) {
    return rect(10, 30 + yOff, 600, 220);
  }
  return rect(20, 10 + yOff, 160, 32);
}

proto.getBoundingClientRect = function (this: PageElement) {
  return boxOf(this);
};
for (const [prop, size] of [
  ['offsetWidth', 'width'],
  ['offsetHeight', 'height'],
] as const) {
  Object.defineProperty(proto, prop, {
    configurable: true,
    get(this: PageElement) {
      return boxOf(this)[size];
    },
  });
}
Object.defineProperty(proto, 'clientHeight', {
  configurable: true,
  get(this: PageElement) {
    return this.hasAttribute('data-agreed-text') ? 120 : 32;
  },
});
Object.defineProperty(proto, 'scrollHeight', {
  configurable: true,
  get(this: PageElement) {
    return this.hasAttribute('data-agreed-text') ? 120 : 32;
  },
});
Object.defineProperty(proto, 'scrollTop', {
  configurable: true,
  get() {
    return 0;
  },
  set() {},
});
Object.defineProperty(proto, 'parentElement', {
  configurable: true,
  get(this: PageElement) {
    return this.parentNode instanceof PageElement ? this.parentNode : null;
  },
});

const holds = (el: PageElement, x: number, y: number) => {
  const b = boxOf(el);
  return x >= b.left && x <= b.right && y >= b.top && y <= b.bottom;
};

function elementAt(x: number, y: number): PageElement {
  const candidates = [
    ...document.documentElement.querySelectorAll('button'),
    ...document.documentElement.querySelectorAll('[data-agreed-text]'),
    ...document.documentElement.querySelectorAll('[data-focus-place]'),
  ];
  return candidates.find((el) => !el.hasAttribute('disabled') && holds(el, x, y)) ?? document.body;
}

Object.assign(window, { innerHeight: 2000 });
Object.assign(document, {
  elementFromPoint: elementAt,
  hasFocus: () => true,
  visibilityState: 'visible',
});
Object.assign(globalThis, { MutationObserver: class { observe() {} disconnect() {} } });

const { createRoot } = await import('react-dom/client');
const { SEEN } = await vite.ssrLoadModule('/src/components/pressOrigin.ts');
const { explainAny, kernelHttpError } = await vite.ssrLoadModule('/src/api/errors.ts');
const { WorktreeLeftoversPanel } = await vite.ssrLoadModule('/src/components/WorktreeLeftoversPanel.tsx');

const LIST_PATH = 'D:\\data\\worktree-leftovers.json';
const SEEN_A = 'a'.repeat(64);

function makeEntry(overrides: Partial<WorktreeLeftover> = {}): WorktreeLeftover {
  const path = overrides.path ?? 'D:\\data\\worktrees\\sess-1\\thread-a';
  return {
    path,
    place: overrides.nowAt ?? overrides.place ?? path,
    nowAt: null,
    session: 'sess-1',
    sessionTitle: '示例对话',
    thread: 'thread-a',
    repository: 'D:\\proj\\repo',
    why: '数据库里没有它的对话',
    foundAt: 1700000000000,
    state: 'gone',
    note: null,
    confirmedAt: null,
    touched: false,
    stillRegistered: false,
    stillOver: false,
    underWay: false,
    quarantined: false,
    kind: 'member',
    notRemovableHere: null,
    ...overrides,
  };
}

function makeList(entries: WorktreeLeftover[], overrides: Partial<WorktreeLeftovers> = {}): WorktreeLeftovers {
  return {
    checked: 'done',
    checkedAt: 1700000001000,
    why: null,
    nothing: entries.every((e) => !e.stillOver),
    listPath: LIST_PATH,
    brokenFiles: [],
    brokenError: null,
    entries,
    ...overrides,
  };
}

function makeReport(overrides: Partial<WorktreeLeftoverReport> = {}): WorktreeLeftoverReport {
  return {
    lost: [],
    stays: ['分支会留着'],
    unclear: [],
    seen: SEEN_A,
    nothing: true,
    files: 0,
    bytes: 0,
    ...overrides,
  };
}

function clickButton(btn: PageElement) {
  btn.dispatchEvent(new PageEvent('click', { detail: 1, button: 0 }));
}

function moveAndClickGuarded(btn: PageElement, opts: { wait?: boolean; burst?: number } = {}) {
  const b = boxOf(btn);
  const cx = b.left + b.width / 2;
  const cy = b.top + b.height / 2;
  document.body.dispatchEvent(
    new PageEvent('pointermove', { pointerType: 'mouse', clientX: 500, clientY: 500, screenX: 500, screenY: 500, buttons: 0 }),
  );
  btn.dispatchEvent(
    new PageEvent('pointermove', { pointerType: 'mouse', clientX: cx, clientY: cy, screenX: cx, screenY: cy, buttons: 0 }),
  );
  if (opts.wait) {
    frame(16);
    frame(16);
    frame(SEEN + 100);
    frame(16);
  }
  const detail = opts.burst ?? 1;
  btn.dispatchEvent(
    new PageEvent('pointerdown', { pointerType: 'mouse', clientX: cx, clientY: cy, screenX: cx, screenY: cy, buttons: 1, button: 0 }),
  );
  btn.dispatchEvent(new PageEvent('mousedown', { detail, button: 0, clientX: cx, clientY: cy }));
  btn.dispatchEvent(
    new PageEvent('pointerup', { pointerType: 'mouse', clientX: cx, clientY: cy, screenX: cx, screenY: cy, buttons: 0, button: 0 }),
  );
  btn.dispatchEvent(new PageEvent('click', { detail, button: 0, clientX: cx, clientY: cy }));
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

interface TestApi {
  list: () => Promise<WorktreeLeftovers>;
  inspect?: (path: string) => Promise<WorktreeLeftoverInspectResponse>;
  remove?: (path: string, seen: string) => Promise<WorktreeLeftoverRemoveResponse>;
  strikeOut?: (path: string) => Promise<WorktreeLeftoverStrikeOutResponse>;
}

async function mountPanel(
  api: TestApi,
  run: (ctx: { container: PageElement; unmount: () => Promise<void> }) => Promise<void>,
) {
  const container = document.createElement('div');
  document.body.appendChild(container);
  const app = createRoot(container as unknown as Element);
  let unmounted = false;
  const unmount = async () => {
    if (unmounted) return;
    unmounted = true;
    app.unmount();
    await settle();
    if (container.parentNode) document.body.removeChild(container);
  };
  const fullApi = {
    list: api.list,
    inspect:
      api.inspect ??
      (async () => {
        throw new Error('unexpected inspect');
      }),
    remove:
      api.remove ??
      (async () => {
        throw new Error('unexpected remove');
      }),
    strikeOut:
      api.strikeOut ??
      (async () => {
        throw new Error('unexpected strikeOut');
      }),
  };
  app.render(React.createElement(WorktreeLeftoversPanel, { api: fullApi }));
  await settle();
  frame(16);
  frame(SEEN + 100);
  try {
    await run({ container, unmount });
  } finally {
    await unmount();
  }
}

beforeEach(() => {
  clock += 5000;
  frame(16);
  frame(SEEN + 100);
});

test('notRemovableHere non-null hides inspect/delete and shows verbatim reason with icon; null keeps inspect', async () => {
  const reason = '它不在程序放成员工作目录的地方，不能从这里删';
  const stray = makeEntry({
    path: 'D:\\other\\stray-dir',
    state: 'left',
    stillOver: true,
    kind: 'stray',
    notRemovableHere: reason,
  });
  const normal = makeEntry({
    path: 'D:\\data\\worktrees\\s\\ok',
    state: 'left',
    stillOver: true,
    kind: 'member',
    notRemovableHere: null,
  });

  await mountPanel({ list: async () => makeList([stray, normal]) }, async ({ container }) => {
    const rows = container.querySelectorAll('[data-testid="worktree-leftover-entry"]');
    assert.equal(rows.length, 2);

    // Non-null: no inspect or delete button, verbatim reason + icon present
    assert.equal(Boolean(rows[0].querySelector('[data-testid="worktree-leftover-inspect"]')), false);
    assert.equal(Boolean(rows[0].querySelector('[data-testid="worktree-leftover-delete"]')), false);
    const notice = rows[0].querySelector('[data-testid="worktree-leftover-not-removable"]');
    assert.ok(notice, 'notRemovableHere notice must be rendered');
    assert.ok(notice.textContent.includes(reason), `expected verbatim reason, got: ${notice.textContent}`);
    assert.ok(notice.querySelector('svg'), 'notRemovableHere notice must have an icon');

    // Null: inspect button present, no notRemovableHere notice
    assert.ok(rows[1].querySelector('[data-testid="worktree-leftover-inspect"]'));
    assert.equal(Boolean(rows[1].querySelector('[data-testid="worktree-leftover-not-removable"]')), false);
  });
});

test('quarantined three states (true, false, null) have distinct text and icon names', async () => {
  const qTrue = makeEntry({ path: 'D:\\data\\worktrees\\s\\q-true', state: 'left', stillOver: true, quarantined: true });
  const qFalse = makeEntry({ path: 'D:\\data\\worktrees\\s\\q-false', state: 'left', stillOver: true, quarantined: false });
  const qNull = makeEntry({ path: 'D:\\data\\worktrees\\s\\q-null', state: 'left', stillOver: true, quarantined: null });

  await mountPanel({ list: async () => makeList([qTrue, qFalse, qNull]) }, async ({ container }) => {
    const rows = container.querySelectorAll('[data-testid="worktree-leftover-entry"]');
    assert.equal(rows.length, 3);

    const trueBadge = rows[0].querySelector('[data-testid="worktree-leftover-quarantined"]');
    assert.ok(trueBadge, 'quarantined=true must render quarantined badge');
    assert.equal(Boolean(rows[0].querySelector('[data-testid="worktree-leftover-quarantine-unknown"]')), false);
    const trueIcon = trueBadge.getAttribute('data-icon');
    const trueText = trueBadge.textContent.trim();
    assert.ok(trueBadge.querySelector('svg'));
    assert.equal(trueText, '在隔离清单里');

    assert.equal(Boolean(rows[1].querySelector('[data-testid="worktree-leftover-quarantined"]')), false);
    assert.equal(Boolean(rows[1].querySelector('[data-testid="worktree-leftover-quarantine-unknown"]')), false);
    const falseIcon = null;
    const falseText = '';

    const nullBadge = rows[2].querySelector('[data-testid="worktree-leftover-quarantine-unknown"]');
    assert.ok(nullBadge, 'quarantined=null must render unknown quarantine notice');
    assert.equal(Boolean(rows[2].querySelector('[data-testid="worktree-leftover-quarantined"]')), false);
    const nullIcon = nullBadge.getAttribute('data-icon');
    const nullText = nullBadge.textContent.trim();
    assert.ok(nullBadge.querySelector('svg'));
    assert.ok(nullText.includes('隔离清单现在读不了'), `expected unreadable quarantine text, got: ${nullText}`);

    // All three icons and texts are pairwise distinct
    assert.equal(new Set([trueIcon, falseIcon, nullIcon]).size, 3, `icons must be distinct: ${[trueIcon, falseIcon, nullIcon]}`);
    assert.equal(new Set([trueText, falseText, nullText]).size, 3, `texts must be distinct: ${[trueText, falseText, nullText]}`);
  });
});

test('strike-out entry visibility matrix across all states x underWay, and gone entry distinguishes clear-registration vs strike-out', async () => {
  const cases: Array<{ state: WorktreeLeftoverState; underWay: boolean; expectStrike: boolean }> = [
    { state: 'left', underWay: false, expectStrike: false },
    { state: 'left', underWay: true, expectStrike: false },
    { state: 'half', underWay: false, expectStrike: false },
    { state: 'half', underWay: true, expectStrike: false },
    { state: 'removing', underWay: false, expectStrike: false },
    { state: 'removing', underWay: true, expectStrike: false },
    { state: 'gone', underWay: false, expectStrike: true },
    { state: 'gone', underWay: true, expectStrike: false },
    { state: 'removed', underWay: false, expectStrike: true },
    { state: 'removed', underWay: true, expectStrike: false },
    { state: 'used', underWay: false, expectStrike: true },
    { state: 'used', underWay: true, expectStrike: false },
  ];

  const entries = cases.map((c, i) =>
    makeEntry({
      path: `D:\\data\\worktrees\\s\\case-${i}`,
      state: c.state,
      underWay: c.underWay,
      stillRegistered: c.state === 'gone' || c.state === 'removed',
      stillOver: c.state !== 'used',
    }),
  );

  await mountPanel({ list: async () => makeList(entries) }, async ({ container }) => {
    for (let i = 0; i < cases.length; i += 1) {
      const c = cases[i];
      const row = container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="D:\\data\\worktrees\\s\\case-${i}"]`)!;
      assert.ok(row, `missing row for ${c.state} underWay=${c.underWay}`);
      const strikeBtn = row.querySelector('[data-testid="worktree-leftover-strike-out"]');
      assert.equal(Boolean(strikeBtn), c.expectStrike, `state=${c.state} underWay=${c.underWay} expectStrike=${c.expectStrike}`);
    }

    // On gone (stillOver=true, underWay=false): both clear-registration and strike-out buttons exist with distinct labels
    const goneRow = container.querySelector('[data-testid="worktree-leftover-entry"][data-path="D:\\data\\worktrees\\s\\case-6"]')!;
    const inspectBtn = goneRow.querySelector('[data-testid="worktree-leftover-inspect"]')!;
    const strikeBtn = goneRow.querySelector('[data-testid="worktree-leftover-strike-out"]')!;
    assert.ok(inspectBtn);
    assert.ok(strikeBtn);
    assert.ok(inspectBtn.textContent.includes('查看这条登记'), `expected 查看这条登记 on gone inspect button, got: ${inspectBtn.textContent}`);
    assert.equal(inspectBtn.textContent.includes('清掉'), false, `inspect entry button must not say 清掉: ${inspectBtn.textContent}`);
    assert.ok(strikeBtn.textContent.includes('划掉这一条'), `expected 划掉这一条 on strike button, got: ${strikeBtn.textContent}`);
    assert.notEqual(inspectBtn.textContent.trim(), strikeBtn.textContent.trim());
  });
});

test('strike-out confirmation copy for stillRegistered true vs false, mutual exclusion with inspect, and single active confirm', async () => {
  const regEntry = makeEntry({
    path: 'D:\\data\\worktrees\\s\\gone-reg',
    state: 'gone',
    stillRegistered: true,
    stillOver: true,
  });
  const plainEntry = makeEntry({
    path: 'D:\\data\\worktrees\\s\\gone-plain',
    state: 'gone',
    stillRegistered: false,
    stillOver: false,
  });

  await mountPanel(
    {
      list: async () => makeList([regEntry, plainEntry]),
      inspect: async () => ({ entry: regEntry, report: makeReport() }),
    },
    async ({ container }) => {
      const regRow = container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${regEntry.path}"]`)!;
      const plainRow = container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${plainEntry.path}"]`)!;

      // Open inspect on regEntry first, then open strike-out -> inspect box must collapse (mutually exclusive)
      clickButton(regRow.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();
      assert.ok(regRow.querySelector('[data-testid="worktree-leftover-inspect-box"]'));

      clickButton(regRow.querySelector('[data-testid="worktree-leftover-strike-out"]')!);
      await settle();
      assert.equal(Boolean(regRow.querySelector('[data-testid="worktree-leftover-inspect-box"]')), false);
      const regBox = regRow.querySelector('[data-testid="worktree-leftover-strike-box"]')!;
      assert.ok(regBox);
      assert.ok(regBox.textContent.includes('只把这条记录从残留清单里拿掉'));
      assert.ok(regBox.textContent.includes('不删任何文件夹'));
      assert.ok(regBox.textContent.includes('git worktree prune'));
      assert.ok(regBox.textContent.includes('隔离清单'));
      assert.ok(regBox.querySelector('[data-testid="worktree-leftover-strike-cancel"]')?.textContent.includes('先不划'));

      // Open strike-out on plainEntry -> regEntry's strike-out box closes (only one at a time)
      clickButton(plainRow.querySelector('[data-testid="worktree-leftover-strike-out"]')!);
      await settle();
      assert.equal(Boolean(regRow.querySelector('[data-testid="worktree-leftover-strike-box"]')), false);
      const plainBox = plainRow.querySelector('[data-testid="worktree-leftover-strike-box"]')!;
      assert.ok(plainBox);
      assert.ok(plainBox.textContent.includes('只把这条记录从残留清单里拿掉'));
      assert.equal(plainBox.textContent.includes('git worktree prune'), false, 'stillRegistered=false must not show git worktree prune warning');

      // Rushed click on strike confirm is blocked with role=alert
      const confirmBtn = plainBox.querySelector('[data-testid="worktree-leftover-strike-confirm"]')!;
      moveAndClickGuarded(confirmBtn, { wait: false });
      await settle();
      const alert = plainBox.querySelector('[data-testid="worktree-leftover-strike-press-alert"]');
      assert.ok(alert);
      assert.equal(alert.getAttribute('role'), 'alert');
    },
  );
});

test('strike-out 200 with rest and without rest removes entry and shows role=status notice verbatim', async () => {
  const withRest = makeEntry({ path: 'D:\\data\\worktrees\\s\\with-rest', state: 'gone', stillRegistered: true, stillOver: true });
  const noRest = makeEntry({ path: 'D:\\data\\worktrees\\s\\no-rest', state: 'used', stillRegistered: false, stillOver: false });
  const restMsg = '它在项目仓库里的登记还留着，或者可能还留着；它还在隔离清单里，下次启动会再列出来：登记没了才会移出去';

  await mountPanel(
    {
      list: async () => makeList([withRest, noRest]),
      strikeOut: async (path) => ({ ok: true, rest: path === withRest.path ? restMsg : null }),
    },
    async ({ container }) => {
      // 1. Strike out withRest
      const row1 = container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${withRest.path}"]`)!;
      clickButton(row1.querySelector('[data-testid="worktree-leftover-strike-out"]')!);
      await settle();
      moveAndClickGuarded(row1.querySelector('[data-testid="worktree-leftover-strike-confirm"]')!, { wait: true });
      await settle();

      assert.equal(Boolean(container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${withRest.path}"]`)), false);
      const notice1 = container.querySelector(`[data-testid="worktree-leftover-struck-notice"][data-path="${withRest.path}"]`)!;
      assert.ok(notice1);
      assert.equal(notice1.getAttribute('role'), 'status');
      assert.ok(notice1.querySelector('svg'));
      assert.ok(notice1.textContent.includes('已从清单里划掉'));
      assert.ok(notice1.textContent.includes(restMsg), `rest must be shown verbatim: ${notice1.textContent}`);

      // 2. Strike out noRest
      const row2 = container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${noRest.path}"]`)!;
      clickButton(row2.querySelector('[data-testid="worktree-leftover-strike-out"]')!);
      await settle();
      moveAndClickGuarded(row2.querySelector('[data-testid="worktree-leftover-strike-confirm"]')!, { wait: true });
      await settle();

      assert.equal(Boolean(container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${noRest.path}"]`)), false);
      const notice2 = container.querySelector(`[data-testid="worktree-leftover-struck-notice"][data-path="${noRest.path}"]`)!;
      assert.ok(notice2);
      assert.equal(notice2.getAttribute('role'), 'status');
      assert.ok(notice2.textContent.includes('已从清单里划掉'));
      assert.equal(Boolean(notice2.querySelector('[data-testid="worktree-leftover-struck-rest"]')), false);
    },
  );
});

test('strike-out 409 WORKTREE_LEFTOVER_NOT_STRUCK: matching entry.path patches entry; mismatched path triggers list reload; confirm collapses', async () => {
  const entryA = makeEntry({ path: 'D:\\data\\worktrees\\s\\A', state: 'gone', stillRegistered: true, stillOver: true });
  const entryB = makeEntry({ path: 'D:\\data\\worktrees\\s\\B', state: 'left', stillRegistered: false, stillOver: true });
  const kernelMsg = '文件夹还在，没有划掉；不要它了可以删掉它';

  // Case 1: matching entry.path -> patches entry to 'left', collapses confirm, shows verbatim alert, no reload
  let listCalls1 = 0;
  await mountPanel(
    {
      list: async () => {
        listCalls1 += 1;
        return makeList([entryA]);
      },
      strikeOut: async () => {
        throw kernelHttpError(
          409,
          { error: kernelMsg, code: 'WORKTREE_LEFTOVER_NOT_STRUCK', entry: { ...entryA, state: 'left', stillOver: true } },
          '',
        );
      },
    },
    async ({ container }) => {
      const before = listCalls1;
      const row = container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${entryA.path}"]`)!;
      clickButton(row.querySelector('[data-testid="worktree-leftover-strike-out"]')!);
      await settle();
      moveAndClickGuarded(row.querySelector('[data-testid="worktree-leftover-strike-confirm"]')!, { wait: true });
      await settle();

      assert.equal(listCalls1, before, 'matching entry.path should patch without reloading');
      const errBox = row.querySelector('[data-testid="worktree-leftover-action-error"]')!;
      assert.ok(errBox);
      assert.equal(errBox.getAttribute('role'), 'alert');
      assert.ok(errBox.textContent.includes(kernelMsg));
      assert.equal(row.getAttribute('data-state'), 'left');
      assert.equal(Boolean(row.querySelector('[data-testid="worktree-leftover-strike-box"]')), false);
    },
  );

  // Case 2: mismatched entry.path -> calls list() instead of overwriting A with B
  let listCalls2 = 0;
  await mountPanel(
    {
      list: async () => {
        listCalls2 += 1;
        return makeList([entryA, entryB]);
      },
      strikeOut: async () => {
        throw kernelHttpError(
          409,
          { error: kernelMsg, code: 'WORKTREE_LEFTOVER_NOT_STRUCK', entry: entryB },
          '',
        );
      },
    },
    async ({ container }) => {
      const before = listCalls2;
      const rowA = container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${entryA.path}"]`)!;
      clickButton(rowA.querySelector('[data-testid="worktree-leftover-strike-out"]')!);
      await settle();
      moveAndClickGuarded(rowA.querySelector('[data-testid="worktree-leftover-strike-confirm"]')!, { wait: true });
      await settle();

      assert.equal(listCalls2, before + 1, 'mismatched entry.path must trigger reload');
      const rowAAfter = container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${entryA.path}"]`)!;
      assert.equal(rowAAfter.getAttribute('data-state'), 'gone');
      assert.equal(Boolean(rowAAfter.querySelector('[data-testid="worktree-leftover-strike-box"]')), false);
    },
  );
});

test('strike-out 404 waits for list reload before saying 已重新读取残留清单; other errors show verbatim + code and keep confirm open', async () => {
  // 404
  const entry404 = makeEntry({ path: 'D:\\data\\worktrees\\s\\404', state: 'gone', stillRegistered: false, stillOver: false });
  let listCalls = 0;
  const pendingList = deferred<WorktreeLeftovers>();

  await mountPanel(
    {
      list: async () => {
        listCalls += 1;
        return listCalls === 1 ? makeList([entry404]) : pendingList.promise;
      },
      strikeOut: async () => {
        throw kernelHttpError(404, { error: '清单里没有这一条', code: 'WORKTREE_LEFTOVER_NOT_FOUND' }, '');
      },
    },
    async ({ container }) => {
      const row = container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${entry404.path}"]`)!;
      clickButton(row.querySelector('[data-testid="worktree-leftover-strike-out"]')!);
      await settle();
      moveAndClickGuarded(row.querySelector('[data-testid="worktree-leftover-strike-confirm"]')!, { wait: true });
      await settle();

      const errDuring = container.querySelector('[data-testid="worktree-leftover-not-found-error"]')!;
      assert.ok(errDuring.textContent.includes('正在重新读取残留清单'));
      assert.equal(errDuring.textContent.includes('已重新读取残留清单'), false);

      pendingList.resolve(makeList([]));
      await settle();
      const errAfter = container.querySelector('[data-testid="worktree-leftover-not-found-error"]')!;
      assert.ok(errAfter.textContent.includes('已重新读取残留清单。'));
    },
  );

  // Other error (500 INTERNAL_ERROR): verbatim message + error code shown, confirm box stays open for retry
  const entry500 = makeEntry({ path: 'D:\\data\\worktrees\\s\\500', state: 'gone', stillRegistered: false, stillOver: false });
  let attempts = 0;
  await mountPanel(
    {
      list: async () => makeList([entry500]),
      strikeOut: async () => {
        attempts += 1;
        if (attempts === 1) {
          throw kernelHttpError(500, { error: '清单文件写入失败', code: 'INTERNAL_ERROR' }, '');
        }
        return { ok: true, rest: null };
      },
    },
    async ({ container }) => {
      const row = container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${entry500.path}"]`)!;
      clickButton(row.querySelector('[data-testid="worktree-leftover-strike-out"]')!);
      await settle();
      moveAndClickGuarded(row.querySelector('[data-testid="worktree-leftover-strike-confirm"]')!, { wait: true });
      await settle();

      const errBox = row.querySelector('[data-testid="worktree-leftover-action-error"]')!;
      assert.ok(errBox);
      assert.ok(errBox.textContent.includes('清单文件写入失败'), `expected verbatim error, got: ${errBox.textContent}`);
      assert.ok(errBox.textContent.includes('INTERNAL_ERROR'), `expected error code, got: ${errBox.textContent}`);
      // Confirm box stays open so user can retry
      const confirmBtn = row.querySelector('[data-testid="worktree-leftover-strike-confirm"]')!;
      assert.ok(confirmBtn);
      moveAndClickGuarded(confirmBtn, { wait: true });
      await settle();
      assert.equal(attempts, 2);
      assert.ok(container.querySelector(`[data-testid="worktree-leftover-struck-notice"][data-path="${entry500.path}"]`));
    },
  );
});

test('state keyed by path: list reorder during in-flight strike-out keeps buttons disabled on A only and lands result on A, never B', async () => {
  const entryA = makeEntry({ path: 'D:\\data\\worktrees\\s\\A', thread: 'A', state: 'gone', stillRegistered: true, stillOver: true });
  const entryB = makeEntry({ path: 'D:\\data\\worktrees\\s\\B', thread: 'B', state: 'gone', stillRegistered: true, stillOver: true });
  let currentEntries = [entryA, entryB];
  const pendingStrike = deferred<WorktreeLeftoverStrikeOutResponse>();
  const strikeCalls: string[] = [];

  await mountPanel(
    {
      list: async () => makeList(currentEntries),
      strikeOut: async (path) => {
        strikeCalls.push(path);
        return pendingStrike.promise;
      },
    },
    async ({ container }) => {
      // Open strike confirm on A (index 0)
      const rowA = container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${entryA.path}"]`)!;
      clickButton(rowA.querySelector('[data-testid="worktree-leftover-strike-out"]')!);
      await settle();

      // Reorder list [A, B] -> [B, A] before confirming: confirm box must stay on A, never B
      currentEntries = [entryB, entryA];
      clickButton(container.querySelector('[data-testid="worktree-leftovers-refresh"]')!);
      await settle();
      const rowsAfterReorder = container.querySelectorAll('[data-testid="worktree-leftover-entry"]');
      assert.equal(rowsAfterReorder[0].getAttribute('data-path'), entryB.path);
      assert.equal(rowsAfterReorder[1].getAttribute('data-path'), entryA.path);
      assert.equal(Boolean(rowsAfterReorder[0].querySelector('[data-testid="worktree-leftover-strike-box"]')), false);
      assert.ok(rowsAfterReorder[1].querySelector('[data-testid="worktree-leftover-strike-box"]'));

      // Confirm strike-out on A -> in flight: all buttons on A disabled, B unaffected
      moveAndClickGuarded(rowsAfterReorder[1].querySelector('[data-testid="worktree-leftover-strike-confirm"]')!, { wait: true });
      await settle();
      assert.deepEqual(strikeCalls, [entryA.path]);

      for (const btn of rowsAfterReorder[1].querySelectorAll('button')) {
        assert.equal(btn.hasAttribute('disabled'), true, `all buttons on striking entry A must be disabled: ${btn.textContent}`);
      }
      for (const btn of rowsAfterReorder[0].querySelectorAll('button')) {
        assert.equal(btn.hasAttribute('disabled'), false, `buttons on other entry B must stay enabled: ${btn.textContent}`);
      }

      // Swap back [A, B] while in flight, then resolve -> A is removed, B remains, notice is for A
      currentEntries = [entryA, entryB];
      clickButton(container.querySelector('[data-testid="worktree-leftovers-refresh"]')!);
      await settle();

      pendingStrike.resolve({ ok: true, rest: '划掉附带提示-A' });
      await settle();

      assert.equal(Boolean(container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${entryA.path}"]`)), false);
      assert.ok(container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${entryB.path}"]`));
      const notice = container.querySelector(`[data-testid="worktree-leftover-struck-notice"][data-path="${entryA.path}"]`)!;
      assert.ok(notice);
      assert.ok(notice.textContent.includes('划掉附带提示-A'));
    },
  );
});

test('WP1-UI-3b2: strike-out unsure errors (TypeError & TimeoutError) avoid 失败, collapse confirm, reload list, and handle gone / still-there / reload-failed', async () => {
  // Confirm explainAny evaluation for strike-out inputs
  assert.equal(explainAny(new TypeError('Failed to fetch')).unsure, true);
  assert.equal(explainAny(Object.assign(new Error('timed out'), { name: 'TimeoutError' })).unsure, true);
  assert.equal(
    explainAny(kernelHttpError(500, { error: '清单文件写入失败', code: 'INTERNAL_ERROR' }, '')).unsure,
    false,
  );

  // 1. TypeError (connection dropped) -> reload shows entry is gone
  const entry1 = makeEntry({ path: 'D:\\data\\worktrees\\s\\strike-unsure-gone', state: 'gone', stillRegistered: false, stillOver: false });
  let listCalls1 = 0;
  const reload1 = deferred<WorktreeLeftovers>();
  await mountPanel(
    {
      list: async () => {
        listCalls1 += 1;
        return listCalls1 === 1 ? makeList([entry1]) : reload1.promise;
      },
      strikeOut: async () => {
        throw new TypeError('Failed to fetch');
      },
    },
    async ({ container }) => {
      const row = container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${entry1.path}"]`)!;
      clickButton(row.querySelector('[data-testid="worktree-leftover-strike-out"]')!);
      await settle();
      const before = listCalls1;
      moveAndClickGuarded(row.querySelector('[data-testid="worktree-leftover-strike-confirm"]')!, { wait: true });
      await settle();

      assert.equal(listCalls1, before + 1, 'TypeError on strike-out must trigger one list reload');
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-strike-box"]')), false, 'strike confirm box must collapse');
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-strike-confirm"]')), false, 'strike confirm button must not remain');

      const during = row.querySelector('[data-testid="worktree-leftover-action-error"]')!;
      assert.ok(during);
      assert.ok(during.textContent.includes('划掉没有等到结果：连不上本地服务'), `unexpected headline: ${during.textContent}`);
      assert.equal(during.textContent.includes('失败'), false, `must not say 失败: ${during.textContent}`);
      assert.ok(during.textContent.includes('可能已经做完了'));

      reload1.resolve(makeList([]));
      await settle();

      assert.equal(Boolean(container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${entry1.path}"]`)), false);
      const afterGone = container.querySelector('[data-testid="worktree-leftover-action-error"]')!;
      assert.ok(afterGone, 'gone notice must remain visible after entry leaves list');
      assert.ok(afterGone.textContent.includes('划掉没有等到结果：连不上本地服务'));
      assert.equal(afterGone.textContent.includes('失败'), false);
      assert.ok(afterGone.textContent.includes('已重新读取残留清单：这一条已经不在了。'));
    },
  );

  // 2. TimeoutError -> reload shows entry is still there with updated state
  const entry2 = makeEntry({ path: 'D:\\data\\worktrees\\s\\strike-unsure-stays', state: 'gone', stillRegistered: true, stillOver: true });
  const entry2Updated = { ...entry2, state: 'left' as const, note: '文件夹重新出现' };
  let listCalls2 = 0;
  await mountPanel(
    {
      list: async () => {
        listCalls2 += 1;
        return listCalls2 === 1 ? makeList([entry2]) : makeList([entry2Updated]);
      },
      strikeOut: async () => {
        throw Object.assign(new Error('timed out'), { name: 'TimeoutError' });
      },
    },
    async ({ container }) => {
      const row = container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${entry2.path}"]`)!;
      clickButton(row.querySelector('[data-testid="worktree-leftover-strike-out"]')!);
      await settle();
      const before = listCalls2;
      moveAndClickGuarded(row.querySelector('[data-testid="worktree-leftover-strike-confirm"]')!, { wait: true });
      await settle();

      assert.equal(listCalls2, before + 1);
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-strike-box"]')), false);
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-strike-confirm"]')), false);

      const rowAfter = container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${entry2.path}"]`)!;
      assert.equal(rowAfter.getAttribute('data-state'), 'left', 'row must be updated with re-read entry');
      assert.ok(rowAfter.textContent.includes('文件夹重新出现'));
      const errBox = rowAfter.querySelector('[data-testid="worktree-leftover-action-error"]')!;
      assert.ok(errBox);
      assert.ok(errBox.textContent.includes('划掉没有等到结果：本地服务太久没有响应'));
      assert.equal(errBox.textContent.includes('失败'), false);
      assert.ok(errBox.textContent.includes('已重新读取残留清单：这一条还在，状态以清单为准。'));
    },
  );

  // 3. TimeoutError -> reload also fails
  const entry3 = makeEntry({ path: 'D:\\data\\worktrees\\s\\strike-unsure-reload-fail', state: 'gone', stillRegistered: false, stillOver: false });
  let listCalls3 = 0;
  await mountPanel(
    {
      list: async () => {
        listCalls3 += 1;
        if (listCalls3 === 1) return makeList([entry3]);
        throw new TypeError('Failed to fetch');
      },
      strikeOut: async () => {
        throw Object.assign(new Error('timed out'), { name: 'TimeoutError' });
      },
    },
    async ({ container }) => {
      const row = container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${entry3.path}"]`)!;
      clickButton(row.querySelector('[data-testid="worktree-leftover-strike-out"]')!);
      await settle();
      const before = listCalls3;
      moveAndClickGuarded(row.querySelector('[data-testid="worktree-leftover-strike-confirm"]')!, { wait: true });
      await settle();

      assert.equal(listCalls3, before + 1);
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-strike-box"]')), false);
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-strike-confirm"]')), false);

      const errBox = row.querySelector('[data-testid="worktree-leftover-action-error"]')!;
      assert.ok(errBox);
      assert.ok(errBox.textContent.includes('划掉没有等到结果：本地服务太久没有响应'));
      assert.equal(errBox.textContent.includes('失败'), false);
      assert.ok(errBox.textContent.includes('可能已经做完了'));
      assert.ok(errBox.textContent.includes('清单现在也读不了，稍后点刷新再看。'));
    },
  );

  // 4. Control: HTTP 500 (unsure=false) keeps 划掉失败：…, keeps confirm box open, and does not auto-reload
  const entry500 = makeEntry({ path: 'D:\\data\\worktrees\\s\\strike-500-control', state: 'gone', stillRegistered: false, stillOver: false });
  let listCalls500 = 0;
  await mountPanel(
    {
      list: async () => {
        listCalls500 += 1;
        return makeList([entry500]);
      },
      strikeOut: async () => {
        throw kernelHttpError(500, { error: '清单文件写入失败', code: 'INTERNAL_ERROR' }, '');
      },
    },
    async ({ container }) => {
      const row = container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${entry500.path}"]`)!;
      clickButton(row.querySelector('[data-testid="worktree-leftover-strike-out"]')!);
      await settle();
      const before = listCalls500;
      moveAndClickGuarded(row.querySelector('[data-testid="worktree-leftover-strike-confirm"]')!, { wait: true });
      await settle();

      assert.equal(listCalls500, before, 'HTTP 500 must not trigger unsure reload');
      const errBox = row.querySelector('[data-testid="worktree-leftover-action-error"]')!;
      assert.ok(errBox);
      assert.ok(errBox.textContent.includes('划掉失败：'));
      assert.equal(errBox.textContent.includes('没有等到结果'), false);
      assert.ok(row.querySelector('[data-testid="worktree-leftover-strike-confirm"]'), 'confirm box must stay open on HTTP 500');
    },
  );
});

test('WP1-UI-3b2: strike-out unsure result lands on original path even if list reorders while in flight', async () => {
  const entryA = makeEntry({ path: 'D:\\data\\worktrees\\s\\strike-reorder-A', thread: 'A', state: 'gone', stillRegistered: true, stillOver: true });
  const entryB = makeEntry({ path: 'D:\\data\\worktrees\\s\\strike-reorder-B', thread: 'B', state: 'gone', stillRegistered: true, stillOver: true });
  let entries = [entryA, entryB];
  const pendingStrike = deferred<WorktreeLeftoverStrikeOutResponse>();

  await mountPanel(
    {
      list: async () => makeList(entries),
      strikeOut: async () => pendingStrike.promise,
    },
    async ({ container }) => {
      const rowA = container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${entryA.path}"]`)!;
      clickButton(rowA.querySelector('[data-testid="worktree-leftover-strike-out"]')!);
      await settle();
      moveAndClickGuarded(rowA.querySelector('[data-testid="worktree-leftover-strike-confirm"]')!, { wait: true });
      await settle();

      entries = [entryB, { ...entryA, note: '状态已更新' }];
      clickButton(container.querySelector('[data-testid="worktree-leftovers-refresh"]')!);
      await settle();

      pendingStrike.reject(new TypeError('Failed to fetch'));
      await settle();

      const rowB = container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${entryB.path}"]`)!;
      const rowAAfter = container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${entryA.path}"]`)!;
      assert.equal(Boolean(rowB.querySelector('[data-testid="worktree-leftover-action-error"]')), false, 'error must not land on B');
      const errA = rowAAfter.querySelector('[data-testid="worktree-leftover-action-error"]')!;
      assert.ok(errA, 'error must land on original entry A');
      assert.ok(errA.textContent.includes('划掉没有等到结果：'));
      assert.ok(errA.textContent.includes('已重新读取残留清单：这一条还在，状态以清单为准。'));
      assert.ok(rowAAfter.textContent.includes('状态已更新'));
    },
  );
});
