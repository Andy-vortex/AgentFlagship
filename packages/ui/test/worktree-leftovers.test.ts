// WP1-UI-1: read-only member work-tree leftovers panel and Settings tab reminder.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { WorktreeLeftover, WorktreeLeftovers } from '@agent-office/shared';
import { openMiniPage, settle } from './fixtures/miniPage.ts';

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
Object.assign(globalThis, { MutationObserver: class { observe() {} disconnect() {} } });
const { createRoot } = await import('react-dom/client');
const {
  WorktreeLeftoversPanel,
  WORKTREE_LEFTOVERS_INTRO,
  STILL_REGISTERED_RECOVERY,
  BROKEN_LIST_HINT,
  worktreeLeftoversReminder,
  stateMeta,
} = await vite.ssrLoadModule('/src/components/WorktreeLeftoversPanel.tsx');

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

async function renderPanel(
  loader: WorktreeLeftovers | (() => Promise<WorktreeLeftovers>),
  run: (at: Element) => Promise<void>,
) {
  const container = document.createElement('div');
  document.body.appendChild(container);
  const app = createRoot(container as unknown as Element);
  const api = {
    list: typeof loader === 'function' ? loader : async () => loader,
    inspect: async () => {
      throw new Error('unexpected inspect call in read-only test');
    },
    remove: async () => {
      throw new Error('unexpected remove call in read-only test');
    },
  };
  app.render(React.createElement(WorktreeLeftoversPanel, { api }));
  await settle();
  try {
    await run(container as unknown as Element);
  } finally {
    app.unmount();
    await settle();
    document.body.removeChild(container);
  }
}

test('three list states: only done + nothing shows "没有发现残留"', async () => {
  // 1. not-yet: must NOT claim no leftovers
  await renderPanel(
    emptyDone({ checked: 'not-yet', checkedAt: null, nothing: false }),
    async (at) => {
      const text = at.textContent ?? '';
      assert.ok(at.querySelector('[data-testid="worktree-leftovers-not-yet"]'));
      assert.ok(text.includes('这次启动还没有查完'));
      assert.equal(Boolean(at.querySelector('[data-testid="worktree-leftovers-clean"]')), false, 'clean message must not be rendered');
      assert.doesNotMatch(text, /没有发现残留|没有残留/);
    },
  );

  // 2. not-updated: shows reason and must NOT claim no leftovers
  await renderPanel(
    emptyDone({ checked: 'not-updated', checkedAt: null, why: '候选目录所在盘读不了', nothing: false }),
    async (at) => {
      const text = at.textContent ?? '';
      assert.ok(at.querySelector('[data-testid="worktree-leftovers-not-updated"]'));
      assert.ok(text.includes('这次没能更新完整清单'));
      assert.ok(text.includes('候选目录所在盘读不了'));
      assert.equal(Boolean(at.querySelector('[data-testid="worktree-leftovers-clean"]')), false, 'clean message must not be rendered');
      assert.doesNotMatch(text, /没有发现残留|没有残留/);
    },
  );

  // 3. done + nothing: true + empty -> shows "没有发现残留"
  await renderPanel(emptyDone(), async (at) => {
    const text = at.textContent ?? '';
    assert.ok(at.querySelector('[data-testid="worktree-leftovers-clean"]'));
    assert.ok(text.includes('没有发现残留'));
    assert.ok(text.includes(WORKTREE_LEFTOVERS_INTRO));
    assert.doesNotMatch(WORKTREE_LEFTOVERS_INTRO, /点删除|内核/);
  });

  // 4. done + nothing: false (even if entries empty) -> must NOT claim no leftovers
  await renderPanel(emptyDone({ nothing: false }), async (at) => {
    const text = at.textContent ?? '';
    assert.equal(Boolean(at.querySelector('[data-testid="worktree-leftovers-clean"]')), false, 'clean message must not be rendered');
    assert.doesNotMatch(text, /没有发现残留|没有残留/);
  });
});

test('broken list files show warning hint, file paths and copy buttons, never clean message', async () => {
  const brokenPath = 'D:\\data\\worktree-leftovers.broken-1700000000000.json';
  await renderPanel(
    emptyDone({
      checked: 'not-updated',
      checkedAt: null,
      why: '以前的清单坏了',
      nothing: false,
      brokenFiles: [brokenPath],
    }),
    async (at) => {
      const box = at.querySelector('[data-testid="worktree-leftovers-broken"]');
      assert.ok(box, 'broken list alert must be rendered');
      const text = box!.textContent ?? '';
      assert.ok(text.includes(BROKEN_LIST_HINT));
      assert.ok(text.includes(brokenPath));
      assert.ok(box!.querySelector('svg'), 'broken alert has icon');
      assert.ok(box!.querySelector('[data-testid="worktree-leftovers-broken-copy-path"]'));
      assert.equal(Boolean(at.querySelector('[data-testid="worktree-leftovers-clean"]')), false, 'clean message must not be rendered');
      assert.doesNotMatch(at.textContent ?? '', /没有发现残留|没有残留/);
    },
  );
});

test('stillRegistered entry shows verbatim recovery instruction and never claims no leftovers', async () => {
  const entry = baseEntry({
    state: 'gone',
    stillRegistered: true,
    note: '它在项目仓库里的登记可能还留着',
  });
  await renderPanel(
    emptyDone({ checked: 'done', nothing: false, entries: [entry] }),
    async (at) => {
      const text = at.textContent ?? '';
      assert.ok(at.querySelector('[data-testid="worktree-leftover-recovery"]'));
      assert.ok(text.includes(STILL_REGISTERED_RECOVERY));
      assert.equal(Boolean(at.querySelector('[data-testid="worktree-leftovers-clean"]')), false, 'clean message must not be rendered');
      assert.doesNotMatch(text, /没有发现残留|没有残留/);
    },
  );
});

test('all six entry states have distinct icon names and labels without relying on color', async () => {
  const samples: WorktreeLeftover[] = [
    baseEntry({ path: 'D:\\data\\worktrees\\s\\t1', place: 'D:\\data\\worktrees\\s\\t1', state: 'left' }),
    baseEntry({ path: 'D:\\data\\worktrees\\s\\t2', place: 'D:\\data\\worktrees\\s\\t2', state: 'half' }),
    baseEntry({ path: 'D:\\data\\worktrees\\s\\t3', place: 'D:\\data\\worktrees\\s\\t3', state: 'removing', underWay: true }),
    baseEntry({ path: 'D:\\data\\worktrees\\s\\t4', place: 'D:\\data\\worktrees\\s\\t4', state: 'gone', stillRegistered: true }),
    baseEntry({ path: 'D:\\data\\worktrees\\s\\t5', place: 'D:\\data\\worktrees\\s\\t5', state: 'removed', stillRegistered: false, stillOver: false }),
    baseEntry({ path: 'D:\\data\\worktrees\\s\\t6', place: 'D:\\data\\worktrees\\s\\t6', state: 'used', stillOver: false }),
  ];

  // Check stateMeta directly for all 6 states
  const metas = samples.map((s) => stateMeta(s));
  const icons = metas.map((m) => m.iconName);
  const labels = metas.map((m) => m.label);
  assert.equal(new Set(icons).size, 6, `all 6 states must have distinct icons: ${icons.join(', ')}`);
  assert.equal(new Set(labels).size, 6, `all 6 states must have distinct labels: ${labels.join(', ')}`);

  // Also verify rendered DOM has svg + data-icon + label for each state, and handled entries are folded
  await renderPanel(
    emptyDone({ checked: 'done', nothing: false, entries: samples }),
    async (at) => {
      const renderedStates = [...at.querySelectorAll('[data-testid="worktree-leftover-state"]')];
      assert.equal(renderedStates.length, 6);
      const domIcons = renderedStates.map((el) => el.getAttribute('data-icon'));
      const domLabels = renderedStates.map((el) => el.textContent?.trim());
      assert.equal(new Set(domIcons).size, 6);
      assert.equal(new Set(domLabels).size, 6);
      for (const el of renderedStates) {
        assert.ok(el.querySelector('svg'), 'state row must render an icon');
      }

      // Active list has 4 (left, half, removing, gone); handled details has 2 (removed without stillRegistered, used) and is collapsed by default
      const activeList = at.querySelector('[data-testid="worktree-leftovers-active-list"]');
      assert.equal(activeList?.querySelectorAll('[data-testid="worktree-leftover-entry"]').length, 4);
      const handled = at.querySelector('[data-testid="worktree-leftovers-handled"]');
      assert.ok(handled);
      assert.equal(handled!.hasAttribute('open'), false, 'handled records must be collapsed by default');
      assert.equal(handled!.querySelectorAll('[data-testid="worktree-leftover-entry"]').length, 2);
    },
  );
});

test('panel contains no direct delete button and no strike-out button on left entries', async () => {
  const entries: WorktreeLeftover[] = [
    baseEntry({ path: 'D:\\data\\worktrees\\s\\t1', place: 'D:\\data\\worktrees\\s\\t1', state: 'left', quarantined: true }),
    baseEntry({ path: 'D:\\data\\worktrees\\s\\t2', place: 'D:\\data\\worktrees\\s\\t2', state: 'gone', stillRegistered: true }),
    baseEntry({ path: 'D:\\data\\worktrees\\s\\t3', place: 'D:\\data\\worktrees\\s\\t3', state: 'removed', stillRegistered: false, stillOver: false }),
  ];
  await renderPanel(
    emptyDone({
      checked: 'not-updated',
      checkedAt: null,
      why: '有坏清单',
      nothing: false,
      brokenFiles: ['D:\\data\\worktree-leftovers.broken-1.json'],
      entries,
    }),
    async (at) => {
      const buttons = [...at.querySelectorAll('button')];
      assert.ok(buttons.length >= 2, 'expected refresh and copy-path buttons');
      for (const btn of buttons) {
        const label = btn.textContent ?? '';
        assert.doesNotMatch(label, /删除/, `unexpected direct delete button before inspect: ${label}`);
      }
      const leftRow = at.querySelector('[data-testid="worktree-leftover-entry"][data-state="left"]');
      assert.ok(leftRow);
      for (const btn of [...leftRow!.querySelectorAll('button')]) {
        assert.doesNotMatch(btn.textContent ?? '', /划掉/, 'left entry must not have strike-out button');
      }
    },
  );
});

test('tab reminder shows when nothing is false or broken list exists, hidden when clean', () => {
  assert.equal(worktreeLeftoversReminder(null), null);
  assert.equal(worktreeLeftoversReminder(emptyDone()), null);

  const withLeftover = worktreeLeftoversReminder(
    emptyDone({ nothing: false, entries: [baseEntry({ state: 'left' })] }),
  );
  assert.ok(withLeftover);
  assert.equal(withLeftover!.icon, 'alert');
  assert.ok(withLeftover!.label.includes('残留 1'));

  const withBroken = worktreeLeftoversReminder(
    emptyDone({
      checked: 'not-updated',
      checkedAt: null,
      nothing: false,
      brokenFiles: ['D:\\data\\worktree-leftovers.broken-1.json'],
    }),
  );
  assert.ok(withBroken);
  assert.equal(withBroken!.icon, 'alert');
  assert.ok(withBroken!.label.includes('清单没更新'));

  const withBrokenEvenIfNothingTrue = worktreeLeftoversReminder(
    emptyDone({
      nothing: true,
      brokenFiles: ['D:\\data\\worktree-leftovers.broken-1.json'],
    }),
  );
  assert.ok(withBrokenEvenIfNothingTrue);
  assert.equal(withBrokenEvenIfNothingTrue!.icon, 'alert');

  const notYet = worktreeLeftoversReminder(
    emptyDone({ checked: 'not-yet', checkedAt: null, nothing: false }),
  );
  assert.ok(notYet);
  assert.equal(notYet!.icon, 'loader');
});

test('read failure renders FormFailure and retry button', async () => {
  await renderPanel(
    async () => {
      throw new Error('连不上本地服务');
    },
    async (at) => {
      assert.ok(at.querySelector('[data-testid="worktree-leftovers-unread"]'));
      assert.ok(at.querySelector('[data-testid="worktree-leftovers-retry"]'));
      assert.doesNotMatch(at.textContent ?? '', /没有发现残留|没有残留/);
    },
  );
});

test('reminder count and folding follow stillOver (gone without registration is folded and not counted)', async () => {
  const active = baseEntry({
    path: 'D:\\data\\worktrees\\s\\active',
    place: 'D:\\data\\worktrees\\s\\active',
    state: 'left',
    stillRegistered: false,
    stillOver: true,
    kind: 'stray',
  });
  const goneUnregistered = baseEntry({
    path: 'D:\\data\\worktrees\\s\\gone',
    place: 'D:\\data\\worktrees\\s\\gone',
    state: 'gone',
    stillRegistered: false,
    stillOver: false,
  });
  const data = emptyDone({
    checked: 'done',
    nothing: false,
    entries: [active, goneUnregistered],
  });

  const reminder = worktreeLeftoversReminder(data);
  assert.ok(reminder);
  assert.equal(reminder!.icon, 'alert');
  assert.equal(reminder!.label, '残留 1');

  await renderPanel(data, async (at) => {
    const activeList = at.querySelector('[data-testid="worktree-leftovers-active-list"]');
    assert.equal(activeList?.querySelectorAll('[data-testid="worktree-leftover-entry"]').length, 1);
    assert.ok((activeList?.textContent ?? '').includes('类型：其他（不在成员工作目录或候选目录的位置上）'));
    assert.doesNotMatch(activeList?.textContent ?? '', /非程序创建/);

    const handled = at.querySelector('[data-testid="worktree-leftovers-handled"]');
    assert.ok(handled);
    assert.equal(handled!.hasAttribute('open'), false);
    assert.ok((handled!.querySelector('summary')?.textContent ?? '').includes('不用再处理的记录（1）'));
    const foldedEntries = handled!.querySelectorAll('[data-testid="worktree-leftover-entry"]');
    assert.equal(foldedEntries.length, 1);
    assert.equal(foldedEntries[0].getAttribute('data-state'), 'gone');
  });
});
