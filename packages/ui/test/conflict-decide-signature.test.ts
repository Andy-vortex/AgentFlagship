import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { after, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import type React from 'react';
import type { RecoveryPreview } from '@agent-office/shared';
import {
  applySubmitRejection,
  conflictConfirmSignature,
  createConflictDecideState,
  positionNoticeSignature,
  recoveryConfirmSignature,
  type PositionNoticeEntry,
} from '../src/localFolder/conflictDecisions.ts';

type Notice = PositionNoticeEntry;

const NOTICE_A: Notice = {
  taskId: 't1',
  files: ['src/a.ts', 'src/b.ts'],
  reason: '成员「Codex」现在的职位只允许修改 docs/**，不能改这些文件',
};

const BASE_CONFLICT_ARGS = {
  runId: 'run_1',
  revision: 3,
  summaryLine: '将把 1 个文件换成成员的版本，保留 1 个你的版本。',
  decisionsKey: JSON.stringify([
    ['A.txt', 'useMember', 'a'.repeat(64)],
    ['B.txt', 'keepMine', null],
  ]),
  shown: 'shown-v1',
  positionNotice: [NOTICE_A] as readonly Notice[],
  unfinishedNote: undefined as string | undefined,
};

test('ConflictDecide 签名：职位提示从无到有、从有到无时 shows 与 guardName 都变化', () => {
  const withoutNotice = conflictConfirmSignature({ ...BASE_CONFLICT_ARGS, positionNotice: undefined });
  const emptyNotice = conflictConfirmSignature({ ...BASE_CONFLICT_ARGS, positionNotice: [] });
  const withNotice = conflictConfirmSignature(BASE_CONFLICT_ARGS);

  assert.equal(withoutNotice.shows, emptyNotice.shows);
  assert.equal(withoutNotice.guardName, emptyNotice.guardName);

  assert.notEqual(withoutNotice.shows, withNotice.shows, '提示从无到有时 shows 必须变化');
  assert.notEqual(withoutNotice.guardName, withNotice.guardName, '提示从无到有时 guardName 必须变化');

  const backToNone = conflictConfirmSignature({ ...BASE_CONFLICT_ARGS, positionNotice: undefined });
  assert.notEqual(withNotice.shows, backToNone.shows, '提示从有到无时 shows 必须变化');
  assert.notEqual(withNotice.guardName, backToNone.guardName, '提示从有到无时 guardName 必须变化');
});

test('ConflictDecide 签名：职位提示的文件名单、原因或成员任务变了，shows 与 guardName 都变化', () => {
  const base = conflictConfirmSignature(BASE_CONFLICT_ARGS);

  const filesChanged = conflictConfirmSignature({
    ...BASE_CONFLICT_ARGS,
    positionNotice: [{ ...NOTICE_A, files: ['src/a.ts', 'src/b.ts', 'src/c.ts'] }],
  });
  assert.notEqual(base.shows, filesChanged.shows, '文件名单变了时 shows 必须变化');
  assert.notEqual(base.guardName, filesChanged.guardName, '文件名单变了时 guardName 必须变化');

  const reasonChanged = conflictConfirmSignature({
    ...BASE_CONFLICT_ARGS,
    positionNotice: [{ ...NOTICE_A, reason: '成员「Codex」现在的职位已无写权限' }],
  });
  assert.notEqual(base.shows, reasonChanged.shows, '原因变了时 shows 必须变化');
  assert.notEqual(base.guardName, reasonChanged.guardName, '原因变了时 guardName 必须变化');

  const taskChanged = conflictConfirmSignature({
    ...BASE_CONFLICT_ARGS,
    positionNotice: [{ ...NOTICE_A, taskId: 't2' }],
  });
  assert.notEqual(base.shows, taskChanged.shows, '任务/成员归属变了时 shows 必须变化');
  assert.notEqual(base.guardName, taskChanged.guardName, '任务/成员归属变了时 guardName 必须变化');
});

test('ConflictDecide 签名：preview.shown 变了时 shows 与 guardName 都变化', () => {
  const base = conflictConfirmSignature(BASE_CONFLICT_ARGS);
  const next = conflictConfirmSignature({ ...BASE_CONFLICT_ARGS, shown: 'shown-v2' });
  const missing = conflictConfirmSignature({ ...BASE_CONFLICT_ARGS, shown: undefined });

  assert.notEqual(base.shows, next.shows, 'shown 变了时 shows 必须变化');
  assert.notEqual(base.guardName, next.guardName, 'shown 变了时 guardName 必须变化');
  assert.notEqual(base.shows, missing.shows, 'shown 消失时 shows 必须变化');
  assert.notEqual(base.guardName, missing.guardName, 'shown 消失时 guardName 必须变化');
});

test('ConflictDecide 签名：轮询返回内容相同的新对象或不同顺序时，不触发重置', () => {
  const first = conflictConfirmSignature({
    ...BASE_CONFLICT_ARGS,
    positionNotice: [
      { taskId: 't1', files: ['src/b.ts', 'src/a.ts'], reason: NOTICE_A.reason },
      { taskId: 't2', files: ['README.md'], reason: '另一条提示' },
    ],
  });
  const polledCloneReordered = conflictConfirmSignature({
    ...BASE_CONFLICT_ARGS,
    positionNotice: [
      { taskId: 't2', files: ['README.md'], reason: '另一条提示' },
      { taskId: 't1', files: ['src/a.ts', 'src/b.ts'], reason: NOTICE_A.reason },
    ],
  });

  assert.equal(first.shows, polledCloneReordered.shows, '内容相同的新对象/不同顺序不得重置 shows');
  assert.equal(first.guardName, polledCloneReordered.guardName, '内容相同的新对象/不同顺序不得重置 guardName');
  assert.equal(
    positionNoticeSignature([NOTICE_A]),
    positionNoticeSignature([{ taskId: NOTICE_A.taskId, reason: NOTICE_A.reason, files: [...NOTICE_A.files].reverse() }]),
  );
});

test('ConflictDecide 签名：决定变了仍照旧重置 shows 与 guardName', () => {
  const base = conflictConfirmSignature(BASE_CONFLICT_ARGS);
  const changedDecision = conflictConfirmSignature({
    ...BASE_CONFLICT_ARGS,
    decisionsKey: JSON.stringify([
      ['A.txt', 'keepMine', null],
      ['B.txt', 'keepMine', null],
    ]),
    summaryLine: '将保留 2 个你的版本。',
  });

  assert.notEqual(base.shows, changedDecision.shows);
  assert.notEqual(base.guardName, changedDecision.guardName);
});

test('RecoveryConfirmation 签名：publish 的职位提示与 shown 变化时 shows 与 guardName 都变化，相同内容新对象不变', () => {
  const base = recoveryConfirmSignature({
    action: 'publish',
    runId: 'run_1',
    revision: 2,
    expectedSha: 'a'.repeat(40),
    shown: 'pub-shown-1',
    positionNotice: [NOTICE_A],
    unfinishedNote: undefined,
  });
  const sameContentClone = recoveryConfirmSignature({
    action: 'publish',
    runId: 'run_1',
    revision: 2,
    expectedSha: 'a'.repeat(40),
    shown: 'pub-shown-1',
    positionNotice: [{ taskId: NOTICE_A.taskId, reason: NOTICE_A.reason, files: [...NOTICE_A.files].reverse() }],
    unfinishedNote: undefined,
  });
  const noticeChanged = recoveryConfirmSignature({
    action: 'publish',
    runId: 'run_1',
    revision: 2,
    expectedSha: 'a'.repeat(40),
    shown: 'pub-shown-1',
    positionNotice: [{ ...NOTICE_A, files: ['src/a.ts'] }],
    unfinishedNote: undefined,
  });
  const shownChanged = recoveryConfirmSignature({
    action: 'publish',
    runId: 'run_1',
    revision: 2,
    expectedSha: 'a'.repeat(40),
    shown: 'pub-shown-2',
    positionNotice: [NOTICE_A],
    unfinishedNote: undefined,
  });

  assert.equal(base.shows, sameContentClone.shows);
  assert.equal(base.guardName, sameContentClone.guardName);
  assert.notEqual(base.shows, noticeChanged.shows);
  assert.notEqual(base.guardName, noticeChanged.guardName);
  assert.notEqual(base.shows, shownChanged.shows);
  assert.notEqual(base.guardName, shownChanged.guardName);
});

test('SHOWN_CHANGED 与 SHOWN_MISSING 拒回在 applySubmitRejection 中产出 warning 横幅', () => {
  const initial = createConflictDecideState('run_1', 1, [{ path: 'A.txt', text: '你也改了它', canUseMember: true }]);
  const changed = applySubmitRejection(initial, 'SHOWN_CHANGED', '内容变了，请重新确认：职位限制已更新', false);
  assert.equal(changed.banner?.kind, 'warning');
  assert.match(changed.banner?.text ?? '', /内容变了，请重新确认/);

  const missing = applySubmitRejection(initial, 'SHOWN_MISSING', '没有核对到你看到的内容，什么都没有做', false);
  assert.equal(missing.banner?.kind, 'warning');
  assert.match(missing.banner?.text ?? '', /没有核对到你看到的内容/);
});

test('接线守卫：ConflictDecide.tsx 同时把 positionNotice 与 shown 接入 shows/guardName，不拿职位提示冒充没看过，重置时带图标告知用户', () => {
  const src = readFileSync(
    fileURLToPath(new URL('../src/components/ConflictDecide.tsx', import.meta.url)),
    'utf8',
  );
  assert.match(src, /conflictConfirmSignature\(/, 'ConflictDecide 必须使用 conflictConfirmSignature');
  assert.match(src, /shown:\s*preview\.shown\b/, 'ConflictDecide 签名必须纳入 preview.shown');
  assert.match(src, /positionNotice:\s*preview\.positionNotice\b/, 'ConflictDecide 签名必须纳入 preview.positionNotice');
  assert.match(src, /second\.press\(shows,\s*shows,\s*false,\s*waited\)/, 'ConflictDecide 的 second.press 第三参数必须为 false，不许拿 hasPositionNotice 冒充没看过');
  assert.doesNotMatch(src, /second\.press\([^)]*hasPositionNotice/, 'ConflictDecide 不得把 hasPositionNotice 传给 second.press');
  assert.match(src, /useSecondPress\(\[shows\],\s*onSecondChanged\)/, 'useSecondPress 必须监听 shows 并在变化时触发 onSecondChanged');
  assert.match(src, /setNotTaken\(['"]changed['"]\)/, '签名变化重置时必须通过 setNotTaken("changed") 告诉用户');
  assert.match(src, /useGuardCooling\([^)]*\bguardName\b/, 'useGuardCooling 必须使用包含职位提示与 shown 的 guardName');
  assert.match(src, /agreesTo\(\s*guardName\b/, 'agreesTo 必须使用同一 guardName');
  assert.match(
    src,
    /data-testid="conflict-not-meant"[^>]*>[\s\S]*?<TriangleAlert\b/,
    'conflict-not-meant 说明必须带图标，不能只靠颜色区分',
  );
});

test('接线守卫：RecoveryPanel.tsx 的合入/写回确认按钮具备冷却、完整签名、诚实的 third arg、SHOWN_CHANGED 留窗更新与带图标提示', () => {
  const src = readFileSync(
    fileURLToPath(new URL('../src/components/RecoveryPanel.tsx', import.meta.url)),
    'utf8',
  );
  assert.match(src, /recoveryConfirmSignature\(/, 'RecoveryConfirmation 必须使用 recoveryConfirmSignature');
  assert.match(src, /positionNotice:\s*preview\.positionNotice\b/, 'RecoveryConfirmation 签名必须纳入 preview.positionNotice');
  assert.match(src, /shownFor\(preview,\s*action,\s*agentId\)/, 'RecoveryConfirmation 签名必须纳入提交时携带的 shown');
  assert.match(src, /second\.press\(shows,\s*shows,\s*false,\s*waited\)/, 'RecoveryConfirmation 的 second.press 第三参数必须为 false，不许拿 hasPositionNotice 冒充没看过');
  assert.doesNotMatch(src, /second\.press\([^)]*hasPositionNotice/, 'RecoveryConfirmation 不得把 hasPositionNotice 传给 second.press');
  assert.match(src, /useGuardCooling\(/, 'RecoveryConfirmation 必须接入 useGuardCooling');
  assert.match(src, /useSecondPress\(/, 'RecoveryConfirmation 必须接入 useSecondPress');
  assert.match(src, /agreesTo\(/, 'RecoveryConfirmation 必须接入 agreesTo');
  assert.match(src, /setNotTaken\(['"]changed['"]\)/, 'RecoveryConfirmation 签名变化重置时必须告知用户');
  assert.match(src, /whyNot\(notTaken,/, 'RecoveryConfirmation 必须渲染 whyNot 说明');
  assert.match(
    src,
    /data-testid="recovery-not-meant"[^>]*>[\s\S]*?<TriangleAlert\b/,
    'recovery-not-meant 说明必须带图标，不能只靠颜色区分',
  );
  assert.match(
    src,
    /keepPublishOpen\s*\?\s*\(\s*<RecoveryConfirmation\s+preview=\{preview\}\s+action="publish"/,
    'RecoveryCard 在 keepPublishOpen 时必须传入最新 preview，避免 SHOWN_CHANGED 拒回后停在旧提示',
  );
  assert.match(
    src,
    /outcome\.code === 'SHOWN_CHANGED' \|\| outcome\.code === 'SHOWN_MISSING'/,
    'RecoveryConfirmation 在 SHOWN_CHANGED/SHOWN_MISSING 拒回时必须保持确认区打开并提示内容变了',
  );
});

test('RecoveryConfirmation 渲染：无职位提示时 DOM 与基底 b3ac3d04 逐项相同；有职位提示时启用防误按与固定占位槽', async () => {
  const root = fileURLToPath(new URL('../', import.meta.url));
  const uiReq = createRequire(`${root}package.json`);
  const { createElement } = uiReq('react') as typeof import('react');
  const { renderToStaticMarkup } = uiReq('react-dom/server') as typeof import('react-dom/server');
  const { createServer } = (await import(
    new URL('../node_modules/vite/dist/node/index.js', import.meta.url).href
  )) as typeof import('vite');
  const vite = await createServer({
    root,
    configFile: false,
    esbuild: { jsx: 'automatic' },
    server: { middlewareMode: true, hmr: false, watch: null },
    optimizeDeps: { noDiscovery: true, include: [] },
  });
  after(() => vite.close());

  const { RecoveryConfirmation } = (await vite.ssrLoadModule('/src/components/RecoveryPanel.tsx')) as {
    RecoveryConfirmation: (props: {
      preview: RecoveryPreview;
      action: 'publish';
      onCancel: () => void;
      disabled: boolean;
    }) => React.ReactElement | null;
  };

  const basePreview: RecoveryPreview = {
    sessionId: 's1',
    workspace: '/work/demo',
    runId: 'run_base',
    goal: '写回测试',
    phase: 'REVIEWED',
    revision: 1,
    expectedSha: 'a'.repeat(40),
    reason: '已验收',
    tasks: [],
    actions: ['publish', 'end'],
    targetKind: 'localFolder',
    shown: 'shown-1',
  };

  // 1) Without positionNotice: exact baseline DOM (no guard, no data-agrees-to, no data-seen-count, no data-room).
  const plainHtml = renderToStaticMarkup(
    createElement(RecoveryConfirmation, {
      preview: basePreview,
      action: 'publish',
      onCancel: () => {},
      disabled: false,
    }) as React.ReactElement,
  );
  const expectedBaselineHtml =
    '<section aria-label="确认写回" class="rounded-lg bg-ao-subtle p-3 space-y-2">' +
    '<strong class="text-ao-primary">写回文件夹 · 写回测试</strong>' +
    '<div>工作区 <code>/work/demo</code></div>' +
    `<div>核对基线 · <code>${'a'.repeat(40)}</code></div>` +
    '<p>把成员改好的内容写进你的文件夹。你也改过的文件不会被覆盖，遇到就停下来告诉你；写回以后可以撤销。</p>' +
    '<div class="flex flex-wrap gap-2 justify-end">' +
    '<button type="button" class="ao-btn min-h-6 px-2 rounded-md text-ao-primary disabled:opacity-50 disabled:cursor-not-allowed">取消</button>' +
    '<button type="button" class="ao-btn-primary min-h-6 px-3 rounded-md disabled:opacity-50 disabled:cursor-not-allowed">确认写回</button>' +
    '</div></section>';
  assert.equal(plainHtml, expectedBaselineHtml, '无职位提示时 RecoveryConfirmation 渲染结果必须与基底 b3ac3d04 逐字节一致');
  assert.doesNotMatch(plainHtml, /data-agrees-to|data-seen-count|data-room|data-focus-place/);

  // 2) With positionNotice: guarded button, cooling cue, focus-place, fixed data-room, and PositionNotice rendered.
  const guardedHtml = renderToStaticMarkup(
    createElement(RecoveryConfirmation, {
      preview: { ...basePreview, positionNotice: [NOTICE_A] },
      action: 'publish',
      onCancel: () => {},
      disabled: false,
    }) as React.ReactElement,
  );
  assert.match(guardedHtml, /data-testid="position-notice"/, '有职位提示时必须渲染 PositionNotice');
  assert.match(guardedHtml, /data-focus-place=""/, '有职位提示时确认区必须带 data-focus-place');
  assert.match(guardedHtml, /data-agrees-to="recovery-confirm publish run_base 1/, '有职位提示时确认按钮必须带 agreesTo 签名');
  assert.match(guardedHtml, /aria-disabled="true"/, '有职位提示时冷却期内按钮必须带 aria-disabled="true"');
  assert.match(guardedHtml, /data-seen-count=""/, '有职位提示时必须渲染冷却提示槽');
  assert.match(guardedHtml, /data-room="[^"]*没有写回/, '有职位提示时必须预留固定占位槽防止说明文字挤动按钮');
});

test('接线守卫：PlanCards.tsx 的 ApproveButton guardName 也包含 folder.shown', () => {
  const src = readFileSync(
    fileURLToPath(new URL('../src/components/PlanCards.tsx', import.meta.url)),
    'utf8',
  );
  assert.match(
    src,
    /guardName=\{`plan-approve [^`]*\$\{folder\.shown \?\? folder\.state\}`\}/,
    'PlanCards 的 ApproveButton guardName 必须包含 folder.shown ?? folder.state',
  );
});

// Keep RecoveryPreview type import checked at compile time.
export type _CheckPreview = RecoveryPreview;
