// ACCCDSIG independent adversarial unit tests (read-only product code; tests attack signatures, whitespace, contrast, and wiring).
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join, relative } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { RecoveryPreview } from '@agent-office/shared';
import {
  CONTENT_CHANGED_NOTE,
  applyContentLoaded,
  chooseForRow,
  conflictConfirmSignature,
  createConflictDecideState,
  normalizePositionNotices,
  positionNoticeSignature,
  recoveryConfirmSignature,
  syncConflictScope,
  type PositionNoticeEntry,
} from '../src/localFolder/conflictDecisions.ts';
import { whyNot } from '../src/components/pressOrigin.ts';
import { contrastRatio, hexToRgb } from '../src/office3d/logic/contrast.ts';
import { PageEvent, installGuardClock, openMiniPage, settle } from './fixtures/miniPage.ts';

const uiRoot = fileURLToPath(new URL('../', import.meta.url));
if (!('localStorage' in globalThis)) {
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true,
    writable: true,
    value: { getItem: () => null, setItem() {}, removeItem() {}, clear() {} },
  });
}
const { createServer } = await import(pathToFileURL(join(uiRoot, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root: uiRoot,
  configFile: false,
  logLevel: 'error',
  esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null },
  optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
const { useOfficeStore } = await vite.ssrLoadModule('/src/store/useOfficeStore.ts');
const { document } = openMiniPage();
const guard = installGuardClock(document);
const { createRoot } = await import('react-dom/client');
const { RecoveryCard, RecoveryConfirmation } = await vite.ssrLoadModule('/src/components/RecoveryPanel.tsx');
const { PositionNotice } = await vite.ssrLoadModule('/src/components/PositionNotice.tsx');
const { renderToStaticMarkup } = await import('react-dom/server');

const NOTICE_1: PositionNoticeEntry = {
  taskId: 't1',
  files: ['src/b.ts', 'src/a.ts'],
  reason: '成员「Codex」现在的职位只允许修改 docs/**，不能改这些文件',
};

test('Q1: recoveryConfirmSignature 覆盖屏幕全字段——expectedSha/targetKind/goal/workspace/candidateBranch/unfinishedNote 均同时进 shows 与 guardName', () => {
  const base = {
    action: 'publish' as const,
    runId: 'run_1',
    revision: 1,
    expectedSha: 'a'.repeat(40),
    targetKind: 'localFolder' as RecoveryPreview['targetKind'],
    goal: '写回目标 A',
    workspace: '/work/a',
    candidateBranch: 'agentoffice/branch-a',
    shown: 'shown-1',
    positionNotice: [NOTICE_1],
    unfinishedNote: '未完成说明 A',
  };
  const sigA = recoveryConfirmSignature(base);
  const cases: Array<[string, Partial<typeof base>]> = [
    ['expectedSha', { expectedSha: 'b'.repeat(40) }],
    ['targetKind', { targetKind: undefined }],
    ['goal', { goal: '写回目标 B' }],
    ['workspace', { workspace: '/work/b' }],
    ['candidateBranch', { candidateBranch: 'agentoffice/branch-b' }],
    ['unfinishedNote', { unfinishedNote: '未完成说明 B' }],
  ];
  for (const [field, patch] of cases) {
    const next = recoveryConfirmSignature({ ...base, ...patch });
    assert.notEqual(sigA.shows, next.shows, `${field} 变化时 shows 必须变化`);
    assert.notEqual(sigA.guardName, next.guardName, `${field} 变化时 guardName 必须变化`);
  }

  // Leading/trailing whitespace on text fields does not trigger spurious reset; internal whitespace does.
  const padded = recoveryConfirmSignature({
    ...base,
    goal: '  写回目标 A  ',
    workspace: ' /work/a ',
    candidateBranch: ' agentoffice/branch-a ',
    unfinishedNote: ' 未完成说明 A ',
  });
  assert.deepEqual(sigA, padded, '首尾空白不得触发签名变化');
  const innerSpace = recoveryConfirmSignature({ ...base, goal: '写回 目标 A' });
  assert.notEqual(sigA.shows, innerSpace.shows, '中间空白变化必须改变 shows');
  assert.notEqual(sigA.guardName, innerSpace.guardName, '中间空白变化必须改变 guardName');
});

test('Q2: positionNoticeSignature 与 PositionNotice 渲染共用同一顺序与首尾空白归一（中间空白保留）', () => {
  const noticesA: PositionNoticeEntry[] = [
    { taskId: 't1', files: ['b.txt', 'a.txt'], reason: '原因一' },
    { taskId: 't2', files: ['c.txt'], reason: '原因二' },
  ];
  const noticesB: PositionNoticeEntry[] = [
    { taskId: 't2', files: ['c.txt'], reason: '  原因二  ' },
    { taskId: 't1', files: ['a.txt', 'b.txt'], reason: ' 原因一 ' },
  ];
  assert.equal(positionNoticeSignature(noticesA), positionNoticeSignature(noticesB), '乱序与首尾空白必须同签名');
  assert.equal(positionNoticeSignature(undefined), positionNoticeSignature([]), 'undefined 与空数组必须同签名');

  // PositionNotice renders in the exact same canonical order & trimmed reason as normalizePositionNotices
  const htmlA = renderToStaticMarkup(React.createElement(PositionNotice, { notices: noticesA }));
  const htmlB = renderToStaticMarkup(React.createElement(PositionNotice, { notices: noticesB }));
  assert.equal(htmlA, htmlB, 'PositionNotice 对乱序与首尾空白必须产出逐字节一致的 DOM');
  assert.ok(htmlA.indexOf('a.txt') < htmlA.indexOf('b.txt'), 'PositionNotice 必须按签名同一顺序渲染 files');
  assert.ok(htmlA.indexOf('原因一') < htmlA.indexOf('原因二'), 'PositionNotice 必须按签名同一顺序渲染多条提示');
  assert.deepEqual(
    normalizePositionNotices(noticesB).map((n) => [n.taskId, n.reason, n.files]),
    [
      ['t1', '原因一', ['a.txt', 'b.txt']],
      ['t2', '原因二', ['c.txt']],
    ],
  );

  // Internal whitespace change MUST change signature
  const innerA = positionNoticeSignature([{ taskId: 't1', files: ['a.txt'], reason: '原因 一' }]);
  const innerB = positionNoticeSignature([{ taskId: 't1', files: ['a.txt'], reason: '原因  一' }]);
  assert.notEqual(innerA, innerB, 'reason 中间空白变化必须改变签名');

  // ConflictDecide signature also stable across object clones, reordering & leading/trailing whitespace
  const c1 = conflictConfirmSignature({
    runId: 'r1', revision: 1, summaryLine: 'sum', decisionsKey: '[]',
    shown: 's1', positionNotice: [{ taskId: 't1', files: ['b.txt', 'a.txt'], reason: 'r' }],
    unfinishedNote: 'u1',
  });
  const c2 = conflictConfirmSignature({
    runId: 'r1', revision: 1, summaryLine: ' sum ', decisionsKey: '[]',
    shown: 's1', positionNotice: [{ taskId: 't1', files: ['a.txt', 'b.txt'], reason: ' r ' }],
    unfinishedNote: ' u1 ',
  });
  assert.deepEqual(c1, c2);
});

test('CDSIG3 冲突面板未直接进签名的两项（row.text、展开内容摘要）各自由独立机制清空表态', () => {
  // 1) row.text changes -> conflictScopeKey changes -> syncConflictScope resets all choices to undecided
  let st = createConflictDecideState('run_1', 1, [{ path: 'A.txt', text: '你也改了它', canUseMember: true }]);
  st = chooseForRow(st, 'A.txt', 'keepMine');
  assert.equal(st.rows[0].choice, 'keepMine');
  const afterReasonChange = syncConflictScope(st, 'run_1', 1, [{ path: 'A.txt', text: '文件被外部删了', canUseMember: true }]);
  assert.equal(afterReasonChange.rows[0].choice, 'undecided', 'row.text 变化必须经 syncConflictScope 清空表态');
  assert.equal(afterReasonChange.banner?.kind, 'warning');

  // 2) Expanded conflict content changes on reload (seen changes) -> applyContentLoaded resets useMember choice
  let st2 = createConflictDecideState('run_1', 1, [{ path: 'A.txt', text: '你也改了它', canUseMember: true }]);
  st2 = applyContentLoaded(st2, 'A.txt', {
    path: 'A.txt',
    conflictReason: '你也改了它',
    canUseMember: true,
    seen: 'seen-1',
    seenUnavailableReason: null,
    user: { status: 'present', size: 1, content: 'u1', truncated: false, reason: null },
    member: { status: 'present', size: 1, content: 'm1', truncated: false, reason: null },
  });
  st2 = chooseForRow(st2, 'A.txt', 'useMember');
  assert.equal(st2.rows[0].choice, 'useMember');
  st2 = applyContentLoaded(st2, 'A.txt', {
    path: 'A.txt',
    conflictReason: '你也改了它',
    canUseMember: true,
    seen: 'seen-2',
    seenUnavailableReason: null,
    user: { status: 'present', size: 1, content: 'u2', truncated: false, reason: null },
    member: { status: 'present', size: 1, content: 'm1', truncated: false, reason: null },
  });
  assert.equal(st2.rows[0].choice, 'undecided', '展开内容重读变化（seen 变化）必须经 applyContentLoaded 重置表态');
  assert.equal(st2.rows[0].notice, CONTENT_CHANGED_NOTE);
});

test('CDSIG3 文案：无「内容的内容」叠词，RecoveryPanel 用「要确认的内容」，全仓 whyNot 调用均通顺', () => {
  const msg = whyNot('changed', '没有写回', '要确认的内容', '确认写回', 'overwrite');
  assert.match(msg, /要确认的内容变了/);
  assert.doesNotMatch(msg, /内容的内容/);

  const rpSrc = readFileSync(new URL('../src/components/RecoveryPanel.tsx', import.meta.url), 'utf8');
  assert.match(rpSrc, /whyNot\(notTaken,\s*notDone,\s*'要确认的内容'/, 'RecoveryPanel 必须使用「要确认的内容」');
  assert.doesNotMatch(rpSrc, /'确认内容'/, 'RecoveryPanel 不得回退为「确认内容」');

  const srcRoot = fileURLToPath(new URL('../src/', import.meta.url));
  const allFiles = readdirSync(srcRoot, { recursive: true, encoding: 'utf8' }).filter((f) => f.endsWith('.tsx'));
  for (const f of allFiles) {
    const text = readFileSync(join(srcRoot, f), 'utf8');
    for (const m of text.matchAll(/\b(?:whyNot|longestWhyNot)\([^;]*?,\s*'([^']+)'\s*,/g)) {
      const what = m[1];
      const changedMsg = whyNot('changed', '没有提交', what, '确认', 'allow');
      assert.doesNotMatch(changedMsg, /内容的内容/, `${f}: what=${what} 拼出叠词「内容的内容」: ${changedMsg}`);
      const unreadMsg = whyNot('unread', '没有提交', what, '确认', 'overwrite');
      assert.doesNotMatch(unreadMsg, /要[^，。]*的要/, `${f}: what=${what} 拼出叠词「要…的要」: ${unreadMsg}`);
    }
  }
});

test('CDSIG3 非阻断 1 幽灵重开：publish 从 actions 消失后清掉 decision，同 revision 下回来绝不自动重开（有提示 / 无提示两种）', async () => {
  useOfficeStore.setState({
    wsStatus: 'connected',
    recoveryLoading: false,
    recoveryPending: null,
  });
  const container = document.createElement('div');
  document.body.appendChild(container);
  const app = createRoot(container as unknown as Element);
  try {
    for (const withNotice of [true, false]) {
      const previewWithPublish: RecoveryPreview = {
        sessionId: 's1',
        workspace: '/w',
        runId: withNotice ? 'run_ghost_notice' : 'run_ghost_plain',
        goal: '幽灵重开测试',
        phase: 'REVIEWED',
        revision: 1,
        expectedSha: 'a'.repeat(40),
        reason: '已验收',
        tasks: [],
        actions: ['publish', 'end'],
        targetKind: 'localFolder',
        shown: 'shown-g1',
        positionNotice: withNotice ? [NOTICE_1] : undefined,
      };
      const previewNoPublish: RecoveryPreview = { ...previewWithPublish, actions: ['end'] };
      app.render(React.createElement(RecoveryCard, { preview: previewWithPublish }));
      await settle();
      const openBtn = document.documentElement.querySelectorAll('button').find((b) => b.textContent.trim() === '写回文件夹');
      assert.ok(openBtn, '应渲染写回文件夹按钮');
      openBtn.dispatchEvent(new PageEvent('click', { detail: 1, button: 0 }));
      await settle();
      assert.ok(document.querySelector('section[aria-label="确认写回"]'), '点击后应打开确认区');

      // 1) publish disappears from actions -> confirmation closes
      app.render(React.createElement(RecoveryCard, { preview: previewNoPublish }));
      await settle();
      assert.equal(Boolean(document.querySelector('section[aria-label="确认写回"]')), false, 'publish 消失后确认区必须关闭');

      // 2) publish returns on SAME revision (even with same object reference!) -> must NOT ghost-reopen
      app.render(React.createElement(RecoveryCard, { preview: previewWithPublish }));
      await settle();
      assert.equal(
        Boolean(document.querySelector('section[aria-label="确认写回"]')),
        false,
        `withNotice=${withNotice}: publish 回到 actions 后不得在用户未点击时幽灵重开`,
      );

      // 3) User explicitly clicks 写回文件夹 again -> opens cleanly
      const openBtn2 = document.documentElement.querySelectorAll('button').find((b) => b.textContent.trim() === '写回文件夹');
      assert.ok(openBtn2);
      openBtn2.dispatchEvent(new PageEvent('click', { detail: 1, button: 0 }));
      await settle();
      assert.ok(document.querySelector('section[aria-label="确认写回"]'), '用户再次点击后应正常打开确认区');

      // Close before next loop iteration
      const cancelBtn = document.documentElement.querySelectorAll('button').find((b) => b.textContent.trim() === '取消');
      cancelBtn?.dispatchEvent(new PageEvent('click', { detail: 1, button: 0 }));
      await settle();
    }
  } finally {
    app.unmount();
    await settle();
    document.body.removeChild(container);
  }
});

test('CDSIG3 幽灵重开的另外两条路 + 丁：无提示时被新预览关上后来了提示不重开；overwrite 消失再回来不重开；resume 被关上后焦点照旧不动', async () => {
  useOfficeStore.setState({ wsStatus: 'connected', recoveryLoading: false, recoveryPending: null });
  const container = document.createElement('div');
  document.body.appendChild(container);
  const app = createRoot(container as unknown as Element);
  const show = async (preview: RecoveryPreview) => {
    app.render(React.createElement(RecoveryCard, { preview }));
    await settle();
  };
  const click = async (label: string) => {
    const b = document.documentElement.querySelectorAll('button').find((x) => x.textContent.trim() === label);
    assert.ok(b, `应有按钮「${label}」`);
    b.dispatchEvent(new PageEvent('click', { detail: 1, button: 0 }));
    await settle();
  };
  const plain: RecoveryPreview = {
    sessionId: 's1', workspace: '/w', runId: 'run_ghost_2', goal: '幽灵重开测试二', phase: 'REVIEWED', revision: 1,
    expectedSha: 'a'.repeat(40), reason: '已验收', tasks: [], actions: ['publish', 'end'], targetKind: 'localFolder', shown: 'g2',
  };
  try {
    // A new preview without a notice closes the plain confirmation, as on the base. A notice after that must not bring it back.
    await show(plain);
    await click('写回文件夹');
    assert.ok(document.querySelector('section[aria-label="确认写回"]'));
    await show({ ...plain, reason: '已验收，又核对过' });
    assert.equal(Boolean(document.querySelector('section[aria-label="确认写回"]')), false, '无提示时新预览照基底关上确认区');
    await show({ ...plain, positionNotice: [NOTICE_1] });
    assert.equal(Boolean(document.querySelector('section[aria-label="确认写回"]')), false, '关上以后才来的提示不得让确认区自己重开');

    // overwrite: gone and back.
    const over: RecoveryPreview = { ...plain, runId: 'run_ghost_3', actions: ['overwrite', 'end'] };
    await show(over);
    await click('处理冲突的文件');
    assert.ok(document.querySelector('[data-testid="conflict-cancel-btn"]'), '点击后应打开冲突面板');
    await show({ ...over, actions: ['end'] });
    assert.equal(Boolean(document.querySelector('[data-testid="conflict-cancel-btn"]')), false);
    await show({ ...over });
    assert.equal(Boolean(document.querySelector('[data-testid="conflict-cancel-btn"]')), false, 'overwrite 回来后不得自己重开');

    // resume: closed by a new preview. The base leaves the focus where the browser puts it, and so does this.
    const again: RecoveryPreview = { ...plain, runId: 'run_ghost_4', actions: ['resume', 'end'] };
    await show(again);
    await click('继续剩余任务');
    assert.ok(document.querySelector('section[aria-label="确认继续"]'));
    (document.activeElement as unknown as { blur?: () => void } | null)?.blur?.();
    await show({ ...again, reason: '已验收，又核对过' });
    assert.equal(Boolean(document.querySelector('section[aria-label="确认继续"]')), false);
    const open = document.documentElement.querySelectorAll('button').find((x) => x.textContent.trim() === '继续剩余任务');
    assert.ok(open);
    assert.ok(document.activeElement !== open, '丁：resume 被新预览关上时，焦点不得被移到按钮上（基底不移）');
  } finally {
    app.unmount();
    await settle();
    document.body.removeChild(container);
  }
});

test('CDSIG3 不变量己：受保护的确认区里，goal / workspace / candidateBranch / unfinished / 原因只多了首尾空白、名单只换了顺序时，画出来的字一个不差', async () => {
  const a: RecoveryPreview = {
    sessionId: 's1', workspace: '/w', runId: 'run_draw', goal: '目标', phase: 'REVIEWED', revision: 1, expectedSha: 'a'.repeat(40),
    reason: '已验收', tasks: [], actions: ['publish'], targetKind: 'localFolder', shown: 'd1', candidateBranch: 'b/a',
    unfinished: '还差一点', positionNotice: [NOTICE_1],
  };
  const b: RecoveryPreview = {
    ...a, workspace: ' /w ', goal: ' 目标 ', candidateBranch: ' b/a ', unfinished: '\n还差一点 ',
    positionNotice: [{ ...NOTICE_1, reason: ` ${NOTICE_1.reason} `, files: [...NOTICE_1.files].reverse() }],
  };
  const draw = (preview: RecoveryPreview, action: 'publish' | 'overwrite') =>
    renderToStaticMarkup(React.createElement(RecoveryConfirmation, { preview, action, onCancel: () => {}, disabled: false }));
  assert.equal(draw(a, 'publish'), draw(b, 'publish'));
  assert.equal(draw(a, 'overwrite'), draw(b, 'overwrite'));

  // The conflict panel, open while the padded answer comes in: nothing changed, so it does not say so.
  const container = document.createElement('div');
  document.body.appendChild(container);
  const app = createRoot(container as unknown as Element);
  try {
    for (const [preview, says] of [[a, false], [b, false], [{ ...b, unfinished: '还差两点' }, true]] as const) {
      app.render(React.createElement(RecoveryConfirmation, { preview, action: 'overwrite', onCancel: () => {}, disabled: false }));
      await settle();
      assert.equal(Boolean(document.querySelector('[data-testid="conflict-not-meant"]')), says);
    }
  } finally {
    app.unmount();
    await settle();
    document.body.removeChild(container);
  }
});

test('Q7: 排查全仓库 GuardLabel 仍在使用 text-ao-muted 的面板并计算对比度', () => {
  const srcRoot = fileURLToPath(new URL('../src/', import.meta.url));
  const css = readFileSync(new URL('../src/index.css', import.meta.url), 'utf8');
  const lightBlock = css.slice(css.indexOf(':root'), css.indexOf("[data-theme='dark']"));
  const darkBlock = css.slice(css.indexOf("[data-theme='dark']"));
  const tok = (block: string, name: string) => {
    const m = block.match(new RegExp(`--${name}:\\s*([^;]+);`));
    assert.ok(m, `missing --${name}`);
    return m[1].trim();
  };

  // Compute exact WCAG contrast for --ao-text-muted vs --ao-text-secondary on --ao-bg-subtle and --ao-bg-surface
  const lightMutedOnSubtle = contrastRatio(hexToRgb(tok(lightBlock, 'ao-text-muted')), hexToRgb(tok(lightBlock, 'ao-bg-subtle')));
  const lightMutedOnSurface = contrastRatio(hexToRgb(tok(lightBlock, 'ao-text-muted')), hexToRgb(tok(lightBlock, 'ao-bg-surface')));
  const lightSecOnSubtle = contrastRatio(hexToRgb(tok(lightBlock, 'ao-text-secondary')), hexToRgb(tok(lightBlock, 'ao-bg-subtle')));
  const darkMutedOnSubtle = contrastRatio(hexToRgb(tok(darkBlock, 'ao-text-muted')), hexToRgb(tok(darkBlock, 'ao-bg-subtle')));
  const darkMutedOnSurface = contrastRatio(hexToRgb(tok(darkBlock, 'ao-text-muted')), hexToRgb(tok(darkBlock, 'ao-bg-surface')));
  const darkSecOnSubtle = contrastRatio(hexToRgb(tok(darkBlock, 'ao-text-secondary')), hexToRgb(tok(darkBlock, 'ao-bg-subtle')));

  // Documented findings:
  assert.ok(lightMutedOnSubtle < 4.5, `expected light muted on subtle < 4.5, got ${lightMutedOnSubtle.toFixed(2)}`);
  assert.ok(lightMutedOnSurface >= 4.5, `expected light muted on surface >= 4.5, got ${lightMutedOnSurface.toFixed(2)}`);
  assert.ok(lightSecOnSubtle >= 4.5, `expected light secondary on subtle >= 4.5, got ${lightSecOnSubtle.toFixed(2)}`);
  assert.ok(darkMutedOnSubtle >= 4.5 && darkMutedOnSurface >= 4.5 && darkSecOnSubtle >= 4.5);

  // Scan all components using GuardLabel with text-ao-muted on the wrapper
  const allFiles = readdirSync(srcRoot, { recursive: true, encoding: 'utf8' }).filter((f) => f.endsWith('.tsx'));
  const mutedGuardUsers: string[] = [];
  for (const f of allFiles) {
    const text = readFileSync(join(srcRoot, f), 'utf8');
    if (!text.includes('<GuardLabel')) continue;
    if (/text-ao-muted[\s\S]{0,160}<GuardLabel/.test(text)) {
      mutedGuardUsers.push(relative(srcRoot, join(srcRoot, f)).replaceAll('\\', '/'));
    }
  }
  assert.deepEqual(mutedGuardUsers.sort(), [
    'components/LocalFolderDialog.tsx',
    'components/WorkspaceCommandsPanel.tsx',
  ]);
});

test('M4/M5/M6 行为钉住：guardedEver 锁存、seenShows 变化提示、提交期间禁用确认按钮防连发', async () => {
  const basePreview: RecoveryPreview = {
    sessionId: 's1',
    workspace: '/w',
    runId: 'run_m',
    goal: '行为测试',
    phase: 'REVIEWED',
    revision: 1,
    expectedSha: 'a'.repeat(40),
    reason: '已验收',
    tasks: [],
    actions: ['publish'],
    targetKind: 'localFolder',
    shown: 'shown-v1',
    positionNotice: [NOTICE_1],
  };

  let calls = 0;
  let resolveConfirm: () => void = () => {};
  useOfficeStore.setState({
    confirmRecovery: () => {
      calls += 1;
      return new Promise((resolve) => {
        resolveConfirm = () => resolve({ ok: true });
      });
    },
  });

  const container = document.createElement('div');
  document.body.appendChild(container);
  const app = createRoot(container as unknown as Element);
  try {
    // 1. Mount with positionNotice -> guarded
    app.render(React.createElement(RecoveryConfirmation, { preview: basePreview, action: 'publish', onCancel: () => {}, disabled: false }));
    await settle();
    assert.ok(document.querySelector('[data-testid="recovery-confirm-submit"]'), '初始有提示时应为受保护按钮');

    // 2. Update preview to remove positionNotice (has -> none): guardedEver must latch AND seenShows must announce changed!
    const noNotice: RecoveryPreview = { ...basePreview, positionNotice: undefined, shown: 'shown-v0' };
    app.render(React.createElement(RecoveryConfirmation, { preview: noNotice, action: 'publish', onCancel: () => {}, disabled: false }));
    await settle();
    const submitBtn = document.querySelector('[data-testid="recovery-confirm-submit"]');
    assert.ok(submitBtn, 'M4: 提示消失后 guardedEver 必须保持受保护按钮');
    const notMeant = document.querySelector('[data-testid="recovery-not-meant"]');
    assert.ok(notMeant && /内容变了/.test(notMeant.textContent ?? ''), 'M5: seenShows 变化时必须显示「内容变了」说明');

    // 3. Deliberate click starts submitting -> confirm button must become disabled and second click must not fire
    await guard.click(submitBtn);
    await settle();
    assert.equal(calls, 1, '首次确认应发出 1 次请求');
    assert.equal(submitBtn.hasAttribute('disabled'), true, 'M6: 提交期间确认按钮必须 disabled');
    submitBtn.dispatchEvent(new PageEvent('click', { detail: 1, button: 0 }));
    await settle();
    assert.equal(calls, 1, 'M6: 提交期间再次点击不得连发第 2 次请求');
    resolveConfirm();
    await settle();
  } finally {
    app.unmount();
    await settle();
    document.body.removeChild(container);
  }
});
