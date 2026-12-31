// WP1-UI-2b: inspect and guarded deletion for leftover member work trees.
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

// ---- Minimal geometry so pressOrigin.ts sees buttons and data-agreed-text ----
let contentOverflow = false;
let contentScrollTop = 0;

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
  if (el.getAttribute('data-testid') === 'worktree-leftover-delete') {
    return rect(20, 180 + yOff, 160, 32);
  }
  if (el.getAttribute('data-testid') === 'worktree-leftover-cancel-inspect') {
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
for (const [prop, size] of [['offsetWidth', 'width'], ['offsetHeight', 'height']] as const) {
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
    return this.hasAttribute('data-agreed-text') ? (contentOverflow ? 400 : 120) : 32;
  },
});
Object.defineProperty(proto, 'scrollTop', {
  configurable: true,
  get(this: PageElement) {
    return this.hasAttribute('data-agreed-text') ? contentScrollTop : 0;
  },
  set(this: PageElement, v: number) {
    if (this.hasAttribute('data-agreed-text')) contentScrollTop = v;
  },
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
const { KernelError, explainAny, kernelHttpError } = await vite.ssrLoadModule('/src/api/errors.ts');
const { WorktreeLeftoversPanel } = await vite.ssrLoadModule('/src/components/WorktreeLeftoversPanel.tsx');

const LIST_PATH = 'D:\\data\\worktree-leftovers.json';
const SEEN_A = 'a'.repeat(64);
const SEEN_B = 'b'.repeat(64);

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
    lost: ['有改过但没提交，或者没有记录过的文件：draft.txt'],
    stays: ['有提交还没有合入：1234567890ab（在项目仓库的分支上，分支会留着）'],
    unclear: [],
    seen: SEEN_A,
    nothing: false,
    files: 3,
    bytes: 2048,
    ...overrides,
  };
}

function clickButton(btn: PageElement) {
  btn.dispatchEvent(new PageEvent('click', { detail: 1, button: 0 }));
}

function moveAndClickDelete(btn: PageElement, opts: { wait?: boolean; burst?: number } = {}) {
  const b = boxOf(btn);
  const cx = b.left + b.width / 2;
  const cy = b.top + b.height / 2;
  // Move from elsewhere onto the button so pressOrigin knows the pointer went to it.
  document.body.dispatchEvent(new PageEvent('pointermove', { pointerType: 'mouse', clientX: 500, clientY: 500, screenX: 500, screenY: 500, buttons: 0 }));
  btn.dispatchEvent(new PageEvent('pointermove', { pointerType: 'mouse', clientX: cx, clientY: cy, screenX: cx, screenY: cy, buttons: 0 }));
  if (opts.wait) {
    frame(16);
    frame(16);
    frame(SEEN + 100);
    frame(16);
  }
  const detail = opts.burst ?? 1;
  btn.dispatchEvent(new PageEvent('pointerdown', { pointerType: 'mouse', clientX: cx, clientY: cy, screenX: cx, screenY: cy, buttons: 1, button: 0 }));
  btn.dispatchEvent(new PageEvent('mousedown', { detail, button: 0, clientX: cx, clientY: cy }));
  btn.dispatchEvent(new PageEvent('pointerup', { pointerType: 'mouse', clientX: cx, clientY: cy, screenX: cx, screenY: cy, buttons: 0, button: 0 }));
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

async function mountPanel(
  api: {
    list: () => Promise<WorktreeLeftovers>;
    inspect: (path: string) => Promise<WorktreeLeftoverInspectResponse>;
    remove: (path: string, seen: string) => Promise<WorktreeLeftoverRemoveResponse>;
  },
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
  app.render(React.createElement(WorktreeLeftoversPanel, { api }));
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
  contentOverflow = false;
  contentScrollTop = 0;
  clock += 5000;
  frame(16);
  frame(SEEN + 100);
});

test('no auto-inspect on open or refresh; cannot click inspect twice while inspecting; underWay disabled', async () => {
  const entryA = makeEntry({ path: 'D:\\data\\worktrees\\s\\a' });
  const entryBusy = makeEntry({ path: 'D:\\data\\worktrees\\s\\busy', state: 'removing', underWay: true });
  let inspectCalls = 0;
  const pending = deferred<WorktreeLeftoverInspectResponse>();

  await mountPanel(
    {
      list: async () => makeList([entryA, entryBusy]),
      inspect: async () => {
        inspectCalls += 1;
        return pending.promise;
      },
      remove: async () => {
        throw new Error('unexpected remove');
      },
    },
    async ({ container }) => {
      // Open: 0 inspect calls
      assert.equal(inspectCalls, 0);

      // Refresh: still 0 inspect calls
      const refreshBtn = container.querySelector('[data-testid="worktree-leftovers-refresh"]')!;
      clickButton(refreshBtn);
      await settle();
      assert.equal(inspectCalls, 0);

      // underWay entry button is disabled and says 正在处理中
      const rows = container.querySelectorAll('[data-testid="worktree-leftover-entry"]');
      assert.equal(rows.length, 2);
      const busyBtn = rows[1].querySelector('[data-testid="worktree-leftover-inspect"]')!;
      assert.equal(busyBtn.hasAttribute('disabled'), true);
      assert.ok(busyBtn.textContent.includes('正在处理中'));

      // Click inspect once -> disabled + "正在查看…", second click does nothing
      const inspectBtn = rows[0].querySelector('[data-testid="worktree-leftover-inspect"]')!;
      clickButton(inspectBtn);
      await settle();
      assert.equal(inspectCalls, 1);
      assert.equal(inspectBtn.hasAttribute('disabled'), true);
      assert.ok(inspectBtn.textContent.includes('正在查看…'));
      clickButton(inspectBtn);
      await settle();
      assert.equal(inspectCalls, 1);

      pending.resolve({ entry: entryA, report: makeReport() });
      await settle();
    },
  );
});

test('verbatim display of 300-char and HTML-tag items; unclear at same level as lost; null files/bytes show no digits; seen null hides delete button', async () => {
  const longText = '这是一条很长的说明'.repeat(40);
  assert.ok(longText.length >= 300);
  const htmlText = '包含标签的文件 <b>bold.txt</b> <script>alert(1)</script>';
  const entry = makeEntry({
    path: 'D:\\data\\worktrees\\s\\a',
    nowAt: 'D:\\data\\worktrees\\s\\a.deleting',
  });

  await mountPanel(
    {
      list: async () => makeList([entry]),
      inspect: async () => ({
        entry,
        report: makeReport({
          lost: [longText, htmlText],
          unclear: ['子目录无权限读取'],
          stays: ['分支会留着'],
          seen: null,
          files: null,
          bytes: 4096,
        }),
      }),
      remove: async () => {
        throw new Error('unexpected remove');
      },
    },
    async ({ container }) => {
      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();

      const box = container.querySelector('[data-testid="worktree-leftover-inspect-box"]')!;
      assert.ok(box);

      // Target folder uses nowAt ?? path
      assert.equal(box.querySelector('[data-testid="worktree-leftover-target-path"]')?.textContent, 'D:\\data\\worktrees\\s\\a.deleting');

      // 300-char and raw <b> text rendered verbatim as text (no <b> element created)
      const lostBox = box.querySelector('[data-testid="worktree-leftover-lost"]')!;
      assert.ok(lostBox.textContent.includes(longText));
      assert.ok(lostBox.textContent.includes(htmlText));
      assert.equal(lostBox.querySelectorAll('b').length, 0, 'HTML tags must be rendered as plain text');
      assert.equal(lostBox.querySelectorAll('script').length, 0);

      // unclear is at the same heading level (h4) as lost and not folded inside <details>
      const unclearBox = box.querySelector('[data-testid="worktree-leftover-unclear"]')!;
      assert.ok(unclearBox);
      assert.equal(unclearBox.closest('details'), null, 'unclear must never be folded');
      assert.equal(unclearBox.querySelector('h4')?.localName, lostBox.querySelector('h4')?.localName);
      assert.ok(unclearBox.textContent.includes('子目录无权限读取'));

      // stays rendered verbatim
      const staysBox = box.querySelector('[data-testid="worktree-leftover-stays"]')!;
      assert.ok(staysBox.textContent.includes('分支会留着'));

      // files is null (even though bytes is 4096) -> no digits in size text
      const sizeText = box.querySelector('[data-testid="worktree-leftover-size"]')?.textContent ?? '';
      assert.equal(/\d/.test(sizeText), false, `size must not contain digits when files or bytes is null: ${sizeText}`);
      assert.ok(sizeText.includes('有内容没看全，数不出确切的文件数和大小'));

      // seen === null -> no delete button, explains why
      assert.equal(Boolean(box.querySelector('[data-testid="worktree-leftover-delete"]')), false, 'seen null must not render delete button');
      assert.ok(box.querySelector('[data-testid="worktree-leftover-cannot-delete"]')?.textContent.includes('没能确认的'));
    },
  );
});

test('rushed click, double-click burst, and unread overflow are blocked with role=alert; after reading, delete fires once with exact path and seen', async () => {
  const entry = makeEntry({ path: 'D:\\data\\worktrees\\s\\guard' });
  const removeCalls: Array<{ path: string; seen: string }> = [];
  contentOverflow = true;
  contentScrollTop = 0;

  await mountPanel(
    {
      list: async () => makeList([entry]),
      inspect: async () => ({ entry, report: makeReport({ seen: SEEN_A }) }),
      remove: async (path, seen) => {
        removeCalls.push({ path, seen });
        return { ok: true, rest: null, entry: { ...entry, state: 'removed', stillOver: false } };
      },
    },
    async ({ container }) => {
      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();

      const delBtn = container.querySelector('[data-testid="worktree-leftover-delete"]')!;
      assert.ok(delBtn);

      // 1. Rushed click right after inspect appears (without waiting SEEN) -> blocked, role=alert
      moveAndClickDelete(delBtn, { wait: false });
      await settle();
      assert.equal(removeCalls.length, 0);
      assert.ok(container.querySelector('[data-testid="worktree-leftover-press-alert"]')?.getAttribute('role') === 'alert');

      // 2. Double-click burst (detail = 2) -> blocked by oneClickPerBurst
      moveAndClickDelete(delBtn, { wait: true, burst: 2 });
      await settle();
      assert.equal(removeCalls.length, 0);

      // 3. After SEEN, but content still has unread overflow -> first press asks to finish reading, remove still 0
      moveAndClickDelete(delBtn, { wait: true });
      await settle();
      assert.equal(removeCalls.length, 0);
      const alertText = container.querySelector('[data-testid="worktree-leftover-press-alert"]')?.textContent ?? '';
      assert.ok(alertText.includes('请先看完'), `expected 请先看完 alert, got: ${alertText}`);

      // 4. Scroll to bottom so all content is read, wait SEEN, then click -> remove called exactly once
      const contentEl = container.querySelector('[data-testid="worktree-leftover-inspect-content"]')!;
      contentScrollTop = 400;
      contentEl.dispatchEvent(new PageEvent('scroll'));
      await settle();
      moveAndClickDelete(delBtn, { wait: true });
      await settle();
      assert.deepEqual(removeCalls, [{ path: entry.path, seen: SEEN_A }]);
    },
  );
});

test('200 OK shows deleted and verbatim rest, updates entry, and refreshes list', async () => {
  const entry = makeEntry({ path: 'D:\\data\\worktrees\\s\\ok' });
  let listCount = 0;
  let removed = false;

  await mountPanel(
    {
      list: async () => {
        listCount += 1;
        return makeList(
          removed ? [{ ...entry, state: 'removed', stillRegistered: true, stillOver: true }] : [entry],
        );
      },
      inspect: async () => ({ entry, report: makeReport({ seen: SEEN_A, nothing: true, lost: [], stays: [] }) }),
      remove: async () => {
        removed = true;
        return {
          ok: true,
          rest: '它在项目仓库里的登记还留着：git 没有答应',
          entry: { ...entry, state: 'removed', stillRegistered: true, stillOver: true },
        };
      },
    },
    async ({ container }) => {
      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();
      assert.ok(container.querySelector('[data-testid="worktree-leftover-nothing"]')?.textContent.includes('里面没有别处没有的东西'));

      const beforeList = listCount;
      const delBtn = container.querySelector('[data-testid="worktree-leftover-delete"]')!;
      moveAndClickDelete(delBtn, { wait: true });
      await settle();

      const notice = container.querySelector('[data-testid="worktree-leftover-removed-notice"]')!;
      assert.ok(notice);
      assert.ok(notice.textContent.includes('已删除'));
      assert.ok(notice.textContent.includes('它在项目仓库里的登记还留着：git 没有答应'));
      assert.equal(listCount, beforeList + 1, 'should refresh list after 200 remove');
    },
  );
});

test('409 _NOT_REMOVED shows verbatim kernel error, updates entry to half, invalidates old inspect report', async () => {
  const entry = makeEntry({ path: 'D:\\data\\worktrees\\s\\half' });
  const halfEntry: WorktreeLeftover = {
    ...entry,
    state: 'half',
    nowAt: 'D:\\data\\worktrees\\s\\half.deleting',
    place: 'D:\\data\\worktrees\\s\\half.deleting',
    touched: true,
  };
  const kernelMsg = '没有删干净，剩下的在 half.deleting：文件被占用';

  await mountPanel(
    {
      list: async () => makeList([entry]),
      inspect: async () => ({ entry, report: makeReport({ seen: SEEN_A }) }),
      remove: async () => {
        throw kernelHttpError(409, { error: kernelMsg, code: 'WORKTREE_LEFTOVER_NOT_REMOVED', entry: halfEntry }, '');
      },
    },
    async ({ container }) => {
      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();
      const delBtn = container.querySelector('[data-testid="worktree-leftover-delete"]')!;
      moveAndClickDelete(delBtn, { wait: true });
      await settle();

      // Verbatim kernel error shown; never shows 已删除
      const errBox = container.querySelector('[data-testid="worktree-leftover-action-error"]')!;
      assert.ok(errBox);
      assert.ok(errBox.textContent.includes(kernelMsg));
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-removed-notice"]')), false);

      // Entry updated to half with nowAt
      const row = container.querySelector('[data-testid="worktree-leftover-entry"]')!;
      assert.equal(row.getAttribute('data-state'), 'half');
      assert.ok(row.textContent.includes('half.deleting'));

      // Old inspect report is invalidated and collapsed (no delete button)
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-inspect-box"]')), false);
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-delete"]')), false);
    },
  );
});

test('409 _BUSY, 404 _NOT_FOUND, and 400 _SEEN_REQUIRED each show appropriate alert and invalidate old report', async () => {
  // 409 _BUSY
  const entryBusy = makeEntry({ path: 'D:\\data\\worktrees\\s\\b' });
  await mountPanel(
    {
      list: async () => makeList([entryBusy]),
      inspect: async () => ({ entry: entryBusy, report: makeReport({ seen: SEEN_A }) }),
      remove: async () => {
        throw new KernelError({ kind: 'http', status: 409, code: 'WORKTREE_LEFTOVER_BUSY', serverMessage: '已经在删它了', raw: 'HTTP 409 · WORKTREE_LEFTOVER_BUSY' });
      },
    },
    async ({ container }) => {
      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();
      moveAndClickDelete(container.querySelector('[data-testid="worktree-leftover-delete"]')!, { wait: true });
      await settle();
      assert.ok(container.querySelector('[data-testid="worktree-leftover-action-error"]')?.textContent.includes('正在被处理'));
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-inspect-box"]')), false);
    },
  );

  // 404 _NOT_FOUND -> says gone from list and refreshes
  const entryGone = makeEntry({ path: 'D:\\data\\worktrees\\s\\gone404' });
  let listCalls = 0;
  await mountPanel(
    {
      list: async () => {
        listCalls += 1;
        return makeList(listCalls > 1 ? [] : [entryGone]);
      },
      inspect: async () => ({ entry: entryGone, report: makeReport({ seen: SEEN_A }) }),
      remove: async () => {
        throw kernelHttpError(404, { error: '清单里没有这一条', code: 'WORKTREE_LEFTOVER_NOT_FOUND' }, '');
      },
    },
    async ({ container }) => {
      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();
      const before = listCalls;
      moveAndClickDelete(container.querySelector('[data-testid="worktree-leftover-delete"]')!, { wait: true });
      await settle();
      assert.ok(container.querySelector('[data-testid="worktree-leftover-not-found-error"]')?.textContent.includes('不在清单里'));
      assert.equal(listCalls, before + 1);
    },
  );

  // 400 _SEEN_REQUIRED -> FormFailure + old report invalidated
  const entry400 = makeEntry({ path: 'D:\\data\\worktrees\\s\\bad400' });
  await mountPanel(
    {
      list: async () => makeList([entry400]),
      inspect: async () => ({ entry: entry400, report: makeReport({ seen: SEEN_A }) }),
      remove: async () => {
        throw kernelHttpError(400, { error: '请先查看里面的内容，再确认删除', code: 'WORKTREE_LEFTOVER_SEEN_REQUIRED' }, '');
      },
    },
    async ({ container }) => {
      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();
      moveAndClickDelete(container.querySelector('[data-testid="worktree-leftover-delete"]')!, { wait: true });
      await settle();
      assert.ok(container.querySelector('[data-testid="worktree-leftover-action-error"]')?.textContent.includes('请先查看里面的内容'));
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-inspect-box"]')), false);
    },
  );
});

test('no misattribution when list order swaps [A, B] -> [B, A]; delete still sends A path and seen', async () => {
  const entryA = makeEntry({ path: 'D:\\data\\worktrees\\s\\A', thread: 'A' });
  const entryB = makeEntry({ path: 'D:\\data\\worktrees\\s\\B', thread: 'B' });
  let swapped = false;
  const removeCalls: Array<{ path: string; seen: string }> = [];

  await mountPanel(
    {
      list: async () => makeList(swapped ? [entryB, entryA] : [entryA, entryB]),
      inspect: async (path) => ({
        entry: path === entryA.path ? entryA : entryB,
        report: makeReport({ lost: [`专属内容：${path}`], seen: path === entryA.path ? SEEN_A : SEEN_B }),
      }),
      remove: async (path, seen) => {
        removeCalls.push({ path, seen });
        return { ok: true, rest: null, entry: { ...entryA, state: 'removed', stillOver: false } };
      },
    },
    async ({ container }) => {
      // Inspect A (index 0)
      const rowsBefore = container.querySelectorAll('[data-testid="worktree-leftover-entry"]');
      assert.equal(rowsBefore[0].getAttribute('data-path'), entryA.path);
      clickButton(rowsBefore[0].querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();

      // Swap list order to [B, A] and refresh
      swapped = true;
      clickButton(container.querySelector('[data-testid="worktree-leftovers-refresh"]')!);
      await settle();

      const rowsAfter = container.querySelectorAll('[data-testid="worktree-leftover-entry"]');
      assert.equal(rowsAfter[0].getAttribute('data-path'), entryB.path);
      assert.equal(rowsAfter[1].getAttribute('data-path'), entryA.path);
      assert.equal(Boolean(rowsAfter[0].querySelector('[data-testid="worktree-leftover-inspect-box"]')), false, 'B must not get A report');
      assert.ok(rowsAfter[1].querySelector('[data-testid="worktree-leftover-inspect-box"]')?.textContent.includes(entryA.path));

      // Click delete under A -> sends A's path and A's seen
      const delBtn = rowsAfter[1].querySelector('[data-testid="worktree-leftover-delete"]')!;
      moveAndClickDelete(delBtn, { wait: true });
      await settle();
      assert.deepEqual(removeCalls, [{ path: entryA.path, seen: SEEN_A }]);
    },
  );
});

test('refresh changing entry state invalidates and collapses inspect report (no delete button)', async () => {
  const entryA = makeEntry({ path: 'D:\\data\\worktrees\\s\\A', state: 'left' });
  let changed = false;

  await mountPanel(
    {
      list: async () => makeList([changed ? { ...entryA, state: 'half' } : entryA]),
      inspect: async () => ({ entry: entryA, report: makeReport({ seen: SEEN_A }) }),
      remove: async () => {
        throw new Error('unexpected remove');
      },
    },
    async ({ container }) => {
      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();
      assert.ok(container.querySelector('[data-testid="worktree-leftover-delete"]'));

      changed = true;
      clickButton(container.querySelector('[data-testid="worktree-leftovers-refresh"]')!);
      await settle();

      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-inspect-box"]')), false);
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-delete"]')), false);
    },
  );
});

test('stale inspect results are ignored: unmount before resolve, and out-of-order double inspect', async () => {
  const entry = makeEntry({ path: 'D:\\data\\worktrees\\s\\stale' });

  // Case 1: unmount while inspect is in flight -> resolving later does nothing
  const slowUnmount = deferred<WorktreeLeftoverInspectResponse>();
  await mountPanel(
    {
      list: async () => makeList([entry]),
      inspect: async () => slowUnmount.promise,
      remove: async () => {
        throw new Error('unexpected remove');
      },
    },
    async ({ container, unmount }) => {
      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();
      await unmount();
      slowUnmount.resolve({ entry, report: makeReport({ lost: ['过期结果'] }) });
      await settle();
      assert.equal(Boolean(document.querySelector('[data-testid="worktree-leftover-inspect-box"]')), false);
    },
  );

  // Case 2: out-of-order double inspect on the same entry:
  // inspect #1 starts, refresh sees state change (cancelling #1's token), inspect #2 starts and resolves first,
  // then inspect #1 resolves late -> #1 must be ignored and #2 must stay shown.
  const first = deferred<WorktreeLeftoverInspectResponse>();
  const second = deferred<WorktreeLeftoverInspectResponse>();
  let call = 0;
  let currentEntry = entry;
  await mountPanel(
    {
      list: async () => makeList([currentEntry]),
      inspect: async () => {
        call += 1;
        return call === 1 ? first.promise : second.promise;
      },
      remove: async () => {
        throw new Error('unexpected remove');
      },
    },
    async ({ container }) => {
      const inspectBtn = container.querySelector('[data-testid="worktree-leftover-inspect"]')!;
      clickButton(inspectBtn);
      await settle();
      assert.equal(call, 1);

      // Refresh with changed state clears the stale in-flight inspect so user can inspect again
      currentEntry = { ...entry, state: 'half' };
      clickButton(container.querySelector('[data-testid="worktree-leftovers-refresh"]')!);
      await settle();

      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();
      assert.equal(call, 2);

      // #2 resolves first
      second.resolve({ entry: currentEntry, report: makeReport({ lost: ['第二次查看结果'], seen: SEEN_B }) });
      await settle();
      assert.ok(container.querySelector('[data-testid="worktree-leftover-lost"]')?.textContent.includes('第二次查看结果'));

      // #1 resolves later -> must NOT overwrite #2
      first.resolve({ entry, report: makeReport({ lost: ['第一次过期结果'], seen: SEEN_A }) });
      await settle();
      const lostText = container.querySelector('[data-testid="worktree-leftover-lost"]')?.textContent ?? '';
      assert.ok(lostText.includes('第二次查看结果'));
      assert.equal(lostText.includes('第一次过期结果'), false);

      // Click 先不删 -> collapses without calling remove
      clickButton(container.querySelector('[data-testid="worktree-leftover-cancel-inspect"]')!);
      await settle();
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-inspect-box"]')), false);
    },
  );
});

test('409 _NOT_REMOVED with unchanged state (still left) still invalidates and collapses old inspect report', async () => {
  const entry = makeEntry({ path: 'D:\\data\\worktrees\\s\\same-state', state: 'left' });
  const kernelMsg = '看过以后里面又变了，请重新看一遍再决定';

  await mountPanel(
    {
      list: async () => makeList([entry]),
      inspect: async () => ({ entry, report: makeReport({ seen: SEEN_A }) }),
      remove: async () => {
        throw kernelHttpError(409, { error: kernelMsg, code: 'WORKTREE_LEFTOVER_NOT_REMOVED', entry }, '');
      },
    },
    async ({ container }) => {
      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();
      assert.ok(container.querySelector('[data-testid="worktree-leftover-delete"]'));

      moveAndClickDelete(container.querySelector('[data-testid="worktree-leftover-delete"]')!, { wait: true });
      await settle();

      assert.ok(container.querySelector('[data-testid="worktree-leftover-action-error"]')?.textContent.includes(kernelMsg));
      assert.equal(container.querySelector('[data-testid="worktree-leftover-entry"]')?.getAttribute('data-state'), 'left');
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-inspect-box"]')), false);
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-delete"]')), false);
    },
  );
});

test('5A: X and Y both inspected & expanded; click delete on X, refresh swaps to [Y, X] while remove in flight -> sends X+SEEN_X, result lands on X', async () => {
  const entryX = makeEntry({ path: 'D:\\data\\worktrees\\s\\X', thread: 'X' });
  const entryY = makeEntry({ path: 'D:\\data\\worktrees\\s\\Y', thread: 'Y' });
  let listEntries = [entryX, entryY];
  const removeCalls: Array<{ path: string; seen: string }> = [];
  const pendingRemove = deferred<WorktreeLeftoverRemoveResponse>();

  await mountPanel(
    {
      list: async () => makeList(listEntries),
      inspect: async (path) => ({
        entry: path === entryX.path ? entryX : entryY,
        report: makeReport({ lost: [`内容-${path}`], seen: path === entryX.path ? SEEN_A : SEEN_B }),
      }),
      remove: async (path, seen) => {
        removeCalls.push({ path, seen });
        return pendingRemove.promise;
      },
    },
    async ({ container }) => {
      const rows = container.querySelectorAll('[data-testid="worktree-leftover-entry"]');
      clickButton(rows[0].querySelector('[data-testid="worktree-leftover-inspect"]')!);
      clickButton(rows[1].querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();

      assert.ok(rows[0].querySelector('[data-testid="worktree-leftover-inspect-box"]'));
      assert.ok(rows[1].querySelector('[data-testid="worktree-leftover-inspect-box"]'));

      moveAndClickDelete(rows[0].querySelector('[data-testid="worktree-leftover-delete"]')!, { wait: true });
      await settle();
      assert.deepEqual(removeCalls, [{ path: entryX.path, seen: SEEN_A }]);

      listEntries = [entryY, entryX];
      clickButton(container.querySelector('[data-testid="worktree-leftovers-refresh"]')!);
      await settle();

      const rowsSwapped = container.querySelectorAll('[data-testid="worktree-leftover-entry"]');
      assert.equal(rowsSwapped[0].getAttribute('data-path'), entryY.path);
      assert.equal(rowsSwapped[1].getAttribute('data-path'), entryX.path);
      assert.ok(rowsSwapped[1].querySelector('[data-testid="worktree-leftover-delete"]')?.textContent.includes('正在删除'));
      assert.equal(rowsSwapped[0].querySelector('[data-testid="worktree-leftover-delete"]')?.hasAttribute('disabled'), false);

      const removedX = { ...entryX, state: 'removed' as const, stillOver: false };
      listEntries = [entryY, removedX];
      pendingRemove.resolve({ ok: true, rest: null, entry: removedX });
      await settle();

      const notice = container.querySelector('[data-testid="worktree-leftover-removed-notice"]');
      assert.ok(notice);
      assert.equal(notice.getAttribute('data-path'), entryX.path);
      const activeList = container.querySelector('[data-testid="worktree-leftovers-active-list"]')!;
      const activeRows = activeList.querySelectorAll('[data-testid="worktree-leftover-entry"]');
      assert.equal(activeRows.length, 1);
      assert.equal(activeRows[0].getAttribute('data-path'), entryY.path);
      assert.ok(activeRows[0].querySelector('[data-testid="worktree-leftover-inspect-box"]')?.textContent.includes(entryY.path));
    },
  );
});

test('5B: X inspected & expanded; refresh prepends W -> inspect box stays under X, delete sends X', async () => {
  const entryW = makeEntry({ path: 'D:\\data\\worktrees\\s\\W', thread: 'W' });
  const entryX = makeEntry({ path: 'D:\\data\\worktrees\\s\\X', thread: 'X' });
  let listEntries = [entryX];
  const removeCalls: Array<{ path: string; seen: string }> = [];

  await mountPanel(
    {
      list: async () => makeList(listEntries),
      inspect: async () => ({ entry: entryX, report: makeReport({ seen: SEEN_A }) }),
      remove: async (path, seen) => {
        removeCalls.push({ path, seen });
        return { ok: true, rest: null, entry: { ...entryX, state: 'removed', stillOver: false } };
      },
    },
    async ({ container }) => {
      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();

      listEntries = [entryW, entryX];
      clickButton(container.querySelector('[data-testid="worktree-leftovers-refresh"]')!);
      await settle();

      const rows = container.querySelectorAll('[data-testid="worktree-leftover-entry"]');
      assert.equal(rows.length, 2);
      assert.equal(rows[0].getAttribute('data-path'), entryW.path);
      assert.equal(rows[1].getAttribute('data-path'), entryX.path);
      assert.equal(Boolean(rows[0].querySelector('[data-testid="worktree-leftover-inspect-box"]')), false);
      assert.ok(rows[1].querySelector('[data-testid="worktree-leftover-inspect-box"]'));

      moveAndClickDelete(rows[1].querySelector('[data-testid="worktree-leftover-delete"]')!, { wait: true });
      await settle();
      assert.deepEqual(removeCalls, [{ path: entryX.path, seen: SEEN_A }]);
    },
  );
});

test('5C: X inspected -> seen1; inspect X again -> seen2; only seen2 can be sent, seen1 UI is gone', async () => {
  const entryX = makeEntry({ path: 'D:\\data\\worktrees\\s\\X', thread: 'X' });
  let inspectCount = 0;
  const removeCalls: Array<{ path: string; seen: string }> = [];

  await mountPanel(
    {
      list: async () => makeList([entryX]),
      inspect: async () => {
        inspectCount += 1;
        return {
          entry: entryX,
          report:
            inspectCount === 1
              ? makeReport({ lost: ['第一份内容'], seen: SEEN_A })
              : makeReport({ lost: ['第二份内容'], seen: SEEN_B }),
        };
      },
      remove: async (path, seen) => {
        removeCalls.push({ path, seen });
        return { ok: true, rest: null, entry: { ...entryX, state: 'removed', stillOver: false } };
      },
    },
    async ({ container }) => {
      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();
      assert.ok(container.querySelector('[data-testid="worktree-leftover-lost"]')?.textContent.includes('第一份内容'));

      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();
      assert.equal(inspectCount, 2);
      const boxes = container.querySelectorAll('[data-testid="worktree-leftover-inspect-box"]');
      assert.equal(boxes.length, 1);
      assert.ok(boxes[0].textContent.includes('第二份内容'));
      assert.equal(boxes[0].textContent.includes('第一份内容'), false);

      moveAndClickDelete(boxes[0].querySelector('[data-testid="worktree-leftover-delete"]')!, { wait: true });
      await settle();
      assert.deepEqual(removeCalls, [{ path: entryX.path, seen: SEEN_B }]);
    },
  );
});

test('5D: after 409 failure, without re-inspect, keyboard Enter/Space, repeated clicks, and waiting never call remove again', async () => {
  const entryX = makeEntry({ path: 'D:\\data\\worktrees\\s\\X', thread: 'X' });
  let removeCount = 0;

  await mountPanel(
    {
      list: async () => makeList([entryX]),
      inspect: async () => ({ entry: entryX, report: makeReport({ seen: SEEN_A }) }),
      remove: async () => {
        removeCount += 1;
        throw kernelHttpError(409, { error: '看过以后里面又变了', code: 'WORKTREE_LEFTOVER_NOT_REMOVED', entry: entryX }, '');
      },
    },
    async ({ container }) => {
      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();

      const delBtn = container.querySelector('[data-testid="worktree-leftover-delete"]')!;
      moveAndClickDelete(delBtn, { wait: true });
      await settle();
      assert.equal(removeCount, 1);
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-delete"]')), false);

      frame(5000);
      moveAndClickDelete(delBtn, { wait: true });
      delBtn.dispatchEvent(new PageEvent('keydown', { key: 'Enter' }));
      delBtn.dispatchEvent(new PageEvent('keydown', { key: ' ' }));
      container.dispatchEvent(new PageEvent('keydown', { key: 'Tab' }));
      container.dispatchEvent(new PageEvent('keydown', { key: 'Enter' }));
      container.dispatchEvent(new PageEvent('keydown', { key: ' ' }));
      await settle();

      assert.equal(removeCount, 1, 'remove must never be called again after 409 without re-inspect');
    },
  );
});

test('item 2: gone and removed (stillOver) entries use truthful registration-only wording; left still says 已删除', async () => {
  // Case 1: state === 'gone'
  const goneEntry = makeEntry({
    path: 'D:\\data\\worktrees\\s\\gone-reg',
    state: 'gone',
    stillRegistered: true,
    stillOver: true,
  });
  await mountPanel(
    {
      list: async () => makeList([goneEntry]),
      inspect: async () => ({
        entry: goneEntry,
        report: makeReport({ lost: [], stays: ['分支会留着'], unclear: [], seen: SEEN_A, nothing: true, files: 0, bytes: 0 }),
      }),
      remove: async () => ({
        ok: true,
        rest: '它在项目仓库里的登记还留着：示例原文',
        entry: { ...goneEntry, state: 'removed', stillRegistered: true, stillOver: true },
      }),
    },
    async ({ container }) => {
      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();

      const box = container.querySelector('[data-testid="worktree-leftover-inspect-box"]')!;
      assert.ok(box.textContent.includes('文件夹已经不在了'), `expected gone title, got: ${box.textContent}`);
      assert.equal(box.textContent.includes('将要删除的文件夹'), false);

      const delBtn = box.querySelector('[data-testid="worktree-leftover-delete"]')!;
      assert.ok(delBtn.textContent.includes('清掉这条登记'), `expected registration button, got: ${delBtn.textContent}`);
      assert.equal(delBtn.textContent.includes('删除这个文件夹'), false);

      const warnText = box.querySelector('[data-testid="worktree-leftover-irreversible"]')?.textContent ?? '';
      assert.equal(warnText.includes('回收站'), false, `gone warning must not mention 回收站: ${warnText}`);
      assert.ok(warnText.includes('登记'), `gone warning must mention 登记: ${warnText}`);

      // Rushed click -> whyNot uses registration button name
      moveAndClickDelete(delBtn, { wait: false });
      await settle();
      const alertText = box.querySelector('[data-testid="worktree-leftover-press-alert"]')?.textContent ?? '';
      assert.ok(alertText.includes('清掉这条登记'), `whyNot must use registration button name: ${alertText}`);
      assert.equal(alertText.includes('删除这个文件夹'), false);

      // Deliberate click -> success notice says 已清掉登记 and keeps rest verbatim
      moveAndClickDelete(delBtn, { wait: true });
      await settle();
      const notice = container.querySelector('[data-testid="worktree-leftover-removed-notice"]')!;
      assert.ok(notice.textContent.includes('已清掉登记'), `expected 已清掉登记, got: ${notice.textContent}`);
      assert.equal(notice.textContent.includes('已删除'), false);
      assert.ok(notice.textContent.includes('它在项目仓库里的登记还留着：示例原文'));
    },
  );

  // Case 2: state === 'removed' && stillOver === true
  const removedRegEntry = makeEntry({
    path: 'D:\\data\\worktrees\\s\\removed-reg',
    state: 'removed',
    stillRegistered: true,
    stillOver: true,
  });
  await mountPanel(
    {
      list: async () => makeList([removedRegEntry]),
      inspect: async () => ({
        entry: removedRegEntry,
        report: makeReport({ lost: [], stays: [], unclear: [], seen: SEEN_B, nothing: true, files: 0, bytes: 0 }),
      }),
      remove: async () => ({
        ok: true,
        rest: null,
        entry: { ...removedRegEntry, state: 'removed', stillRegistered: false, stillOver: false },
      }),
    },
    async ({ container }) => {
      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();
      const delBtn = container.querySelector('[data-testid="worktree-leftover-delete"]')!;
      assert.ok(delBtn.textContent.includes('清掉这条登记'));
      moveAndClickDelete(delBtn, { wait: true });
      await settle();
      const notice = container.querySelector('[data-testid="worktree-leftover-removed-notice"]')!;
      assert.ok(notice.textContent.includes('已清掉登记'));
      assert.equal(notice.textContent.includes('已删除'), false);
    },
  );
});

test('item 3: 404 on inspect and remove waits for load() result before saying 已重新读取残留清单 and omits it if load() fails', async () => {
  // Case 1: inspect 404 -> load() pending then succeeds
  const entry1 = makeEntry({ path: 'D:\\data\\worktrees\\s\\404-inspect' });
  let listCall1 = 0;
  const pendingList1 = deferred<WorktreeLeftovers>();

  await mountPanel(
    {
      list: async () => {
        listCall1 += 1;
        return listCall1 === 1 ? makeList([entry1]) : pendingList1.promise;
      },
      inspect: async () => {
        throw kernelHttpError(404, { error: '清单里没有这一条', code: 'WORKTREE_LEFTOVER_NOT_FOUND' }, '');
      },
      remove: async () => {
        throw new Error('unexpected remove');
      },
    },
    async ({ container }) => {
      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();

      // While load() is still pending, must NOT claim 已重新读取残留清单
      const errDuring = container.querySelector('[data-testid="worktree-leftover-not-found-error"]')!;
      assert.ok(errDuring.textContent.includes('正在重新读取残留清单'));
      assert.equal(errDuring.textContent.includes('已重新读取残留清单'), false);

      // Once load() succeeds, shows 已重新读取残留清单
      pendingList1.resolve(makeList([]));
      await settle();
      const errAfter = container.querySelector('[data-testid="worktree-leftover-not-found-error"]')!;
      assert.ok(errAfter.textContent.includes('已重新读取残留清单。'));
    },
  );

  // Case 2: remove 404 -> load() pending then fails
  const entry2 = makeEntry({ path: 'D:\\data\\worktrees\\s\\404-remove' });
  let listCall2 = 0;
  const pendingList2 = deferred<WorktreeLeftovers>();

  await mountPanel(
    {
      list: async () => {
        listCall2 += 1;
        return listCall2 === 1 ? makeList([entry2]) : pendingList2.promise;
      },
      inspect: async () => ({ entry: entry2, report: makeReport({ seen: SEEN_A }) }),
      remove: async () => {
        throw kernelHttpError(404, { error: '清单里没有这一条', code: 'WORKTREE_LEFTOVER_NOT_FOUND' }, '');
      },
    },
    async ({ container }) => {
      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();
      moveAndClickDelete(container.querySelector('[data-testid="worktree-leftover-delete"]')!, { wait: true });
      await settle();

      const errDuring = container.querySelector('[data-testid="worktree-leftover-not-found-error"]')!;
      assert.ok(errDuring.textContent.includes('正在重新读取残留清单'));
      assert.equal(errDuring.textContent.includes('已重新读取残留清单'), false);

      // load() fails -> must NOT say 已重新读取残留清单, panel shows refresh error
      pendingList2.reject(new Error('network down'));
      await settle();
      const errAfter = container.querySelector('[data-testid="worktree-leftover-not-found-error"]')!;
      assert.equal(errAfter.textContent.includes('已重新读取残留清单'), false);
      assert.equal(errAfter.textContent.includes('正在重新读取残留清单'), false);
      assert.ok(container.querySelector('[data-testid="worktree-leftovers-refresh-error"]'));
    },
  );
});

test('item 4: inspect response mismatched with list state shows honest alert; cancelled stale response stays silent', async () => {
  // Case 1: entry in list is 'left', inspect returns entry with state 'half' -> shows alert under row
  const entry = makeEntry({ path: 'D:\\data\\worktrees\\s\\mismatch', state: 'left' });
  await mountPanel(
    {
      list: async () => makeList([entry]),
      inspect: async () => ({
        entry: { ...entry, state: 'half' },
        report: makeReport({ seen: SEEN_A }),
      }),
      remove: async () => {
        throw new Error('unexpected remove');
      },
    },
    async ({ container }) => {
      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();

      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-inspect-box"]')), false);
      const alert = container.querySelector('[data-testid="worktree-leftover-action-error"]')!;
      assert.ok(alert, 'mismatched inspect result must show an alert instead of silently returning');
      assert.equal(alert.getAttribute('role'), 'alert');
      assert.ok(alert.textContent.includes('状态变了'));
      assert.ok(alert.querySelector('svg'), 'alert must include a shape icon');
    },
  );

  // Case 2: token-cancelled response (user collapsed / cancelled before resolve) stays silent
  const entry2 = makeEntry({ path: 'D:\\data\\worktrees\\s\\cancel-silent', state: 'left' });
  const pending = deferred<WorktreeLeftoverInspectResponse>();
  let listEntries = [entry2];
  await mountPanel(
    {
      list: async () => makeList(listEntries),
      inspect: async () => pending.promise,
      remove: async () => {
        throw new Error('unexpected remove');
      },
    },
    async ({ container }) => {
      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();

      // Refresh removes entry -> bumps token
      listEntries = [];
      clickButton(container.querySelector('[data-testid="worktree-leftovers-refresh"]')!);
      await settle();

      pending.resolve({ entry: entry2, report: makeReport({ seen: SEEN_A }) });
      await settle();
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-action-error"]')), false);
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-not-found-error"]')), false);
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-inspect-box"]')), false);
    },
  );
});

test('item 5: clicking inspect again while expanded immediately collapses old report and delete button while in flight', async () => {
  const entry = makeEntry({ path: 'D:\\data\\worktrees\\s\\reinspect' });
  const secondInspect = deferred<WorktreeLeftoverInspectResponse>();
  let call = 0;

  await mountPanel(
    {
      list: async () => makeList([entry]),
      inspect: async () => {
        call += 1;
        if (call === 1) return { entry, report: makeReport({ lost: ['旧内容'], seen: SEEN_A }) };
        return secondInspect.promise;
      },
      remove: async () => {
        throw new Error('unexpected remove');
      },
    },
    async ({ container }) => {
      const inspectBtn = container.querySelector('[data-testid="worktree-leftover-inspect"]')!;
      clickButton(inspectBtn);
      await settle();
      assert.ok(container.querySelector('[data-testid="worktree-leftover-inspect-box"]')?.textContent.includes('旧内容'));
      assert.ok(container.querySelector('[data-testid="worktree-leftover-delete"]'));

      // Start second inspect -> old report and delete button must disappear immediately before resolve
      clickButton(inspectBtn);
      await settle();
      assert.equal(call, 2);
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-inspect-box"]')), false, 'old inspect box must collapse immediately on re-inspect');
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-delete"]')), false, 'old delete button must disappear immediately on re-inspect');

      secondInspect.resolve({ entry, report: makeReport({ lost: ['新内容'], seen: SEEN_B }) });
      await settle();
      assert.ok(container.querySelector('[data-testid="worktree-leftover-inspect-box"]')?.textContent.includes('新内容'));
    },
  );
});

test('item 6: 409 _NOT_REMOVED verifies error entry path before patching; mismatched or malformed entry calls load() instead', async () => {
  const entryA = makeEntry({ path: 'D:\\data\\worktrees\\s\\A', thread: 'A', state: 'left' });
  const entryB = makeEntry({ path: 'D:\\data\\worktrees\\s\\B', thread: 'B', state: 'half' });
  let listCalls = 0;

  // Case 1: 409 returns entry with different path (entryB)
  await mountPanel(
    {
      list: async () => {
        listCalls += 1;
        return makeList([entryA, entryB]);
      },
      inspect: async () => ({ entry: entryA, report: makeReport({ seen: SEEN_A }) }),
      remove: async () => {
        throw kernelHttpError(409, { error: '没有删掉', code: 'WORKTREE_LEFTOVER_NOT_REMOVED', entry: entryB }, '');
      },
    },
    async ({ container }) => {
      const rows = container.querySelectorAll('[data-testid="worktree-leftover-entry"]');
      clickButton(rows[0].querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();

      const beforeList = listCalls;
      moveAndClickDelete(rows[0].querySelector('[data-testid="worktree-leftover-delete"]')!, { wait: true });
      await settle();

      assert.equal(listCalls, beforeList + 1, 'mismatched entry.path must trigger load() instead of patching');
      const rowsAfter = container.querySelectorAll('[data-testid="worktree-leftover-entry"]');
      assert.equal(rowsAfter[0].getAttribute('data-path'), entryA.path);
      assert.equal(rowsAfter[0].getAttribute('data-state'), 'left');
    },
  );

  // Case 2: 409 returns malformed entry (object without string path)
  let listCalls2 = 0;
  await mountPanel(
    {
      list: async () => {
        listCalls2 += 1;
        return makeList([entryA]);
      },
      inspect: async () => ({ entry: entryA, report: makeReport({ seen: SEEN_A }) }),
      remove: async () => {
        throw kernelHttpError(409, { error: '没有删掉', code: 'WORKTREE_LEFTOVER_NOT_REMOVED', entry: { notPath: 123 } }, '');
      },
    },
    async ({ container }) => {
      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();

      const beforeList = listCalls2;
      moveAndClickDelete(container.querySelector('[data-testid="worktree-leftover-delete"]')!, { wait: true });
      await settle();

      assert.equal(listCalls2, beforeList + 1, 'malformed entry must trigger load() instead of patching');
      assert.equal(container.querySelector('[data-testid="worktree-leftover-entry"]')?.getAttribute('data-path'), entryA.path);
    },
  );
});

test('WP1-UI-3b2: explainAny evaluates unsure accurately for TypeError, TimeoutError, and HTTP 500', () => {
  const netErr = new TypeError('Failed to fetch');
  const timeoutErr = Object.assign(new Error('The operation timed out.'), { name: 'TimeoutError' });
  const http500Err = kernelHttpError(500, { error: '删除遇到意外错误', code: 'INTERNAL_ERROR' }, '');

  const netExplained = explainAny(netErr);
  assert.equal(netExplained.unsure, true);
  assert.equal(netExplained.reason, '连不上本地服务');
  assert.equal(netExplained.known, true);

  const timeoutExplained = explainAny(timeoutErr);
  assert.equal(timeoutExplained.unsure, true);
  assert.equal(timeoutExplained.reason, '本地服务太久没有响应');
  assert.equal(timeoutExplained.known, true);

  const http500Explained = explainAny(http500Err);
  assert.equal(http500Explained.unsure, false);
  assert.equal(http500Explained.reason, '本地服务处理时出错了：删除遇到意外错误');
  assert.equal(http500Explained.known, true);
});

test('WP1-UI-3b2: remove unsure errors (TypeError & TimeoutError) avoid 失败, collapse confirm, reload list, and handle gone / still-there / reload-failed', async () => {
  // 1. TypeError (connection dropped) -> reload shows entry is gone
  const entry1 = makeEntry({ path: 'D:\\data\\worktrees\\s\\unsure-gone', state: 'left' });
  let listCalls1 = 0;
  const reload1 = deferred<WorktreeLeftovers>();
  await mountPanel(
    {
      list: async () => {
        listCalls1 += 1;
        return listCalls1 === 1 ? makeList([entry1]) : reload1.promise;
      },
      inspect: async () => ({ entry: entry1, report: makeReport({ seen: SEEN_A }) }),
      remove: async () => {
        throw new TypeError('Failed to fetch');
      },
    },
    async ({ container }) => {
      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();
      const before = listCalls1;
      moveAndClickDelete(container.querySelector('[data-testid="worktree-leftover-delete"]')!, { wait: true });
      await settle();

      assert.equal(listCalls1, before + 1, 'TypeError on remove must trigger one list reload');
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-inspect-box"]')), false, 'inspect box must collapse');
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-delete"]')), false, 'delete button must not remain');

      const during = container.querySelector('[data-testid="worktree-leftover-action-error"]')!;
      assert.ok(during, 'unsure notice must be shown');
      assert.ok(during.textContent.includes('删除没有等到结果：连不上本地服务'), `unexpected headline: ${during.textContent}`);
      assert.equal(during.textContent.includes('失败'), false, `must not say 失败: ${during.textContent}`);
      assert.ok(during.textContent.includes('可能已经做完了'), `must mention 可能已经做完了: ${during.textContent}`);

      reload1.resolve(makeList([]));
      await settle();

      assert.equal(Boolean(container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${entry1.path}"]`)), false);
      const afterGone = container.querySelector('[data-testid="worktree-leftover-action-error"]')!;
      assert.ok(afterGone, 'gone notice must remain visible after entry leaves list');
      assert.ok(afterGone.textContent.includes('删除没有等到结果：连不上本地服务'), `unexpected headline after reload: ${afterGone.textContent}`);
      assert.equal(afterGone.textContent.includes('失败'), false, `must not say 失败 after reload: ${afterGone.textContent}`);
      assert.ok(afterGone.textContent.includes('已重新读取残留清单：这一条已经不在了。'), `unexpected hint after gone: ${afterGone.textContent}`);
    },
  );

  // 2. TimeoutError -> reload shows entry is still there with updated state
  const entry2 = makeEntry({ path: 'D:\\data\\worktrees\\s\\unsure-stays', state: 'left' });
  const entry2Updated = { ...entry2, state: 'half' as const, note: '删到一半停下' };
  let listCalls2 = 0;
  await mountPanel(
    {
      list: async () => {
        listCalls2 += 1;
        return listCalls2 === 1 ? makeList([entry2]) : makeList([entry2Updated]);
      },
      inspect: async () => ({ entry: entry2, report: makeReport({ seen: SEEN_A }) }),
      remove: async () => {
        throw Object.assign(new Error('The operation timed out.'), { name: 'TimeoutError' });
      },
    },
    async ({ container }) => {
      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();
      const before = listCalls2;
      moveAndClickDelete(container.querySelector('[data-testid="worktree-leftover-delete"]')!, { wait: true });
      await settle();

      assert.equal(listCalls2, before + 1, 'TimeoutError on remove must trigger one list reload');
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-inspect-box"]')), false);
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-delete"]')), false);

      const row = container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${entry2.path}"]`)!;
      assert.ok(row);
      assert.equal(row.getAttribute('data-state'), 'half', 'row must be updated with re-read entry');
      assert.ok(row.textContent.includes('删到一半停下'));
      const errBox = row.querySelector('[data-testid="worktree-leftover-action-error"]')!;
      assert.ok(errBox);
      assert.ok(errBox.textContent.includes('删除没有等到结果：本地服务太久没有响应'), `unexpected headline: ${errBox.textContent}`);
      assert.equal(errBox.textContent.includes('失败'), false, `must not say 失败: ${errBox.textContent}`);
      assert.ok(
        errBox.textContent.includes('已重新读取残留清单：这一条还在，状态以清单为准。'),
        `unexpected hint when still present: ${errBox.textContent}`,
      );
    },
  );

  // 3. TimeoutError -> reload also fails
  const entry3 = makeEntry({ path: 'D:\\data\\worktrees\\s\\unsure-reload-fail', state: 'left' });
  let listCalls3 = 0;
  await mountPanel(
    {
      list: async () => {
        listCalls3 += 1;
        if (listCalls3 === 1) return makeList([entry3]);
        throw new TypeError('Failed to fetch');
      },
      inspect: async () => ({ entry: entry3, report: makeReport({ seen: SEEN_A }) }),
      remove: async () => {
        throw Object.assign(new Error('The operation timed out.'), { name: 'TimeoutError' });
      },
    },
    async ({ container }) => {
      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();
      const before = listCalls3;
      moveAndClickDelete(container.querySelector('[data-testid="worktree-leftover-delete"]')!, { wait: true });
      await settle();

      assert.equal(listCalls3, before + 1);
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-inspect-box"]')), false);
      assert.equal(Boolean(container.querySelector('[data-testid="worktree-leftover-delete"]')), false);

      const row = container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${entry3.path}"]`)!;
      const errBox = row.querySelector('[data-testid="worktree-leftover-action-error"]')!;
      assert.ok(errBox);
      assert.ok(errBox.textContent.includes('删除没有等到结果：本地服务太久没有响应'));
      assert.equal(errBox.textContent.includes('失败'), false);
      assert.ok(errBox.textContent.includes('可能已经做完了'));
      assert.ok(errBox.textContent.includes('清单现在也读不了，稍后点刷新再看。'));
    },
  );

  // 4. Control: HTTP 500 (unsure=false) still says 删除失败：… and does not auto-reload
  const entry500 = makeEntry({ path: 'D:\\data\\worktrees\\s\\remove-500', state: 'left' });
  let listCalls500 = 0;
  await mountPanel(
    {
      list: async () => {
        listCalls500 += 1;
        return makeList([entry500]);
      },
      inspect: async () => ({ entry: entry500, report: makeReport({ seen: SEEN_A }) }),
      remove: async () => {
        throw kernelHttpError(500, { error: '删除遇到意外错误', code: 'INTERNAL_ERROR' }, '');
      },
    },
    async ({ container }) => {
      clickButton(container.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();
      const before = listCalls500;
      moveAndClickDelete(container.querySelector('[data-testid="worktree-leftover-delete"]')!, { wait: true });
      await settle();

      assert.equal(listCalls500, before, 'HTTP 500 must not trigger unsure reload');
      const errBox = container.querySelector('[data-testid="worktree-leftover-action-error"]')!;
      assert.ok(errBox);
      assert.ok(errBox.textContent.includes('删除失败：'), `expected 删除失败：, got: ${errBox.textContent}`);
      assert.equal(errBox.textContent.includes('没有等到结果'), false);
    },
  );
});

test('WP1-UI-3b2: remove unsure result lands on original path even if list reorders while in flight', async () => {
  const entryA = makeEntry({ path: 'D:\\data\\worktrees\\s\\reorder-A', thread: 'A', state: 'left' });
  const entryB = makeEntry({ path: 'D:\\data\\worktrees\\s\\reorder-B', thread: 'B', state: 'left' });
  let entries = [entryA, entryB];
  const pendingRemove = deferred<WorktreeLeftoverRemoveResponse>();

  await mountPanel(
    {
      list: async () => makeList(entries),
      inspect: async () => ({ entry: entryA, report: makeReport({ seen: SEEN_A }) }),
      remove: async () => pendingRemove.promise,
    },
    async ({ container }) => {
      const rowA = container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${entryA.path}"]`)!;
      clickButton(rowA.querySelector('[data-testid="worktree-leftover-inspect"]')!);
      await settle();
      moveAndClickDelete(rowA.querySelector('[data-testid="worktree-leftover-delete"]')!, { wait: true });
      await settle();

      // Reorder [A, B] -> [B, A] while remove is in flight
      entries = [entryB, { ...entryA, state: 'half' }];
      clickButton(container.querySelector('[data-testid="worktree-leftovers-refresh"]')!);
      await settle();

      pendingRemove.reject(new TypeError('Failed to fetch'));
      await settle();

      const rowB = container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${entryB.path}"]`)!;
      const rowAAfter = container.querySelector(`[data-testid="worktree-leftover-entry"][data-path="${entryA.path}"]`)!;
      assert.equal(Boolean(rowB.querySelector('[data-testid="worktree-leftover-action-error"]')), false, 'error must not land on B');
      const errA = rowAAfter.querySelector('[data-testid="worktree-leftover-action-error"]')!;
      assert.ok(errA, 'error must land on original entry A');
      assert.ok(errA.textContent.includes('删除没有等到结果：'));
      assert.ok(errA.textContent.includes('已重新读取残留清单：这一条还在，状态以清单为准。'));
      assert.equal(rowAAfter.getAttribute('data-state'), 'half');
    },
  );
});
