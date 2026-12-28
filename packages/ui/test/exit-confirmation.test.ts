import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import type { ExecutionReceipt, ExitConfirmation, ThreadNode, ThreadStatus } from '@agent-office/shared';
import { flowThreadStatusLabel } from '../src/components/uiNames.ts';
import {
  applyThreadUpdated,
  computeExitConfirmRemainingSeconds,
  describeExitConfirmation,
  describeReceiptQuarantine,
} from '../src/utils/exitConfirmation.ts';
import {
  EXIT_CONFIRM_STRIP_HEIGHT,
  TASK_NODE_HEIGHT,
  computeFlow2DLayout,
  getTaskNodeHeight,
} from '../src/utils/flowLayout.ts';
import { SIGNAL_COLORS } from '../src/utils/format.ts';

function makeThread(overrides: Partial<ThreadNode> = {}): ThreadNode {
  return {
    id: 'thread-1',
    sessionId: 'session-1',
    agentId: 'codex',
    agentName: 'Codex CLI',
    title: '修登录逻辑',
    status: 'FAILED',
    progress: 80,
    executionSpec: 'spec',
    targetFiles: [],
    attachments: [],
    latestLine: '',
    logSnapshot: '',
    attempt: 1,
    maxAttempts: 3,
    createdAt: 1_000,
    updatedAt: 2_000,
    ...overrides,
  };
}

function makeConfirmation(overrides: Partial<ExitConfirmation> = {}): ExitConfirmation {
  return {
    state: 'unconfirmed',
    reason: '退出未确认',
    pids: [4120, 4125],
    since: 100_000,
    retryMs: 2_000,
    timeoutMs: 60_000,
    ...overrides,
  };
}

test('remaining seconds: start, midpoint, expiry, clock rollback, and missing fields', () => {
  const ec = makeConfirmation({ since: 100_000, timeoutMs: 60_000 });
  // 刚开始
  assert.equal(computeExitConfirmRemainingSeconds(ec, 100_000), 60);
  // 过半
  assert.equal(computeExitConfirmRemainingSeconds(ec, 130_000), 30);
  // 剩余不足 1 秒向上取整到 1 秒
  assert.equal(computeExitConfirmRemainingSeconds(ec, 159_500), 1);
  // 到期与超期：到 0 不出现负数
  assert.equal(computeExitConfirmRemainingSeconds(ec, 160_000), 0);
  assert.equal(computeExitConfirmRemainingSeconds(ec, 195_000), 0);
  // 时钟回拨（now < since）：不超过 timeoutMs 对应秒数
  assert.equal(computeExitConfirmRemainingSeconds(ec, 90_000), 60);
  // 缺字段或非法值
  assert.equal(computeExitConfirmRemainingSeconds(undefined, 100_000), null);
  assert.equal(computeExitConfirmRemainingSeconds({ since: Number.NaN, timeoutMs: 60_000 }, 100_000), null);
  assert.equal(computeExitConfirmRemainingSeconds({ since: 100_000 }, 100_000), null);
  assert.equal(computeExitConfirmRemainingSeconds({ since: 100_000, timeoutMs: -1 }, 100_000), null);
  assert.equal(computeExitConfirmRemainingSeconds(ec, Number.NaN), null);
});

test('unconfirmed announcement stays verbatim across clock ticks while only countdownText changes', () => {
  const ec = makeConfirmation({ since: 100_000, retryMs: 2_000, timeoutMs: 60_000 });
  const ticks: Array<[number, string]> = [
    [100_000, '还剩约 60 秒'],
    [115_000, '还剩约 45 秒'],
    [130_000, '还剩约 30 秒'],
    [159_500, '还剩约 1 秒'],
    [160_000, '即将隔离'],
    [190_000, '即将隔离'],
  ];

  const expectedAnnouncement =
    '进程尚未停干净，本地服务每 2 秒自动重试，约 1 分钟内会放弃并隔离工作区';
  for (const [nowMs, expectedCountdown] of ticks) {
    const view = describeExitConfirmation(ec, nowMs);
    assert.ok(view);
    assert.equal(view.announcement, expectedAnnouncement);
    assert.equal(view.countdownText, expectedCountdown);
  }
});

test('unconfirmed copy: warning tone, countdown, pids, with and without outsiders, no jargon', () => {
  const withoutOutsiders = describeExitConfirmation(makeConfirmation(), 130_000);
  assert.ok(withoutOutsiders);
  assert.equal(withoutOutsiders.state, 'unconfirmed');
  assert.equal(withoutOutsiders.tone, 'warning');
  assert.equal(withoutOutsiders.color, SIGNAL_COLORS.thinking);
  assert.equal(withoutOutsiders.shortLabel, '退出未确认');
  assert.equal(withoutOutsiders.remainingSeconds, 30);
  assert.equal(
    withoutOutsiders.announcement,
    '进程尚未停干净，本地服务每 2 秒自动重试，约 1 分钟内会放弃并隔离工作区',
  );
  assert.equal(withoutOutsiders.countdownText, '还剩约 30 秒');
  assert.equal(withoutOutsiders.pidsLine, '仍在运行的进程号：4120、4125');
  assert.equal(withoutOutsiders.outsidersLine, null);
  assert.equal(withoutOutsiders.quarantinedPath, null);
  assert.equal(withoutOutsiders.quarantineFailed, false);
  assert.equal(withoutOutsiders.liveRole, 'status');
  assert.equal(withoutOutsiders.ariaLive, 'polite');

  const withOutsiders = describeExitConfirmation(
    makeConfirmation({ outsiders: [9001, 9002], timeoutMs: 45_000 }),
    145_000,
  );
  assert.ok(withOutsiders);
  assert.equal(withOutsiders.remainingSeconds, 0);
  assert.equal(
    withOutsiders.announcement,
    '进程尚未停干净，本地服务每 2 秒自动重试，约 45 秒内会放弃并隔离工作区',
  );
  assert.equal(withOutsiders.countdownText, '即将隔离');
  assert.equal(
    withOutsiders.outsidersLine,
    '占用工作目录的外部程序进程号：9001、9002，这些是外部程序，不会被终止',
  );

  // 文案中不出现英文字段名和“内核”
  const joined = [
    withoutOutsiders.shortLabel,
    withoutOutsiders.announcement,
    withoutOutsiders.countdownText,
    withoutOutsiders.pidsLine,
    withOutsiders.announcement,
    withOutsiders.countdownText,
    withOutsiders.outsidersLine,
  ].join('\n');
  assert.doesNotMatch(joined, /exitConfirmation|unconfirmed|abandoned|quarantine|PID|内核/i);
});

test('abandoned copy: error tone, with and without quarantinedPath and outsiders', () => {
  const isolated = describeExitConfirmation(
    makeConfirmation({
      state: 'abandoned',
      pids: [5100],
      outsiders: [8801],
      quarantinedPath: 'D:\\Agent-Office\\quarantine\\wt-thread-1',
    }),
    170_000,
  );
  assert.ok(isolated);
  assert.equal(isolated.state, 'abandoned');
  assert.equal(isolated.tone, 'error');
  assert.equal(isolated.color, SIGNAL_COLORS.error);
  assert.equal(isolated.shortLabel, '工作区已隔离');
  assert.equal(isolated.announcement, '已放弃等待，工作区已隔离');
  assert.equal(isolated.countdownText, null);
  assert.equal(isolated.quarantinedPath, 'D:\\Agent-Office\\quarantine\\wt-thread-1');
  assert.equal(isolated.quarantineFailed, false);
  assert.equal(isolated.remainingSeconds, null);
  assert.equal(isolated.pidsLine, '仍未退出的进程号：5100');
  assert.equal(
    isolated.outsidersLine,
    '占用工作目录的外部程序进程号：8801，这些是外部程序，不会被终止',
  );
  assert.equal(isolated.liveRole, 'alert');
  assert.equal(isolated.ariaLive, 'assertive');

  const failed = describeExitConfirmation(
    makeConfirmation({
      state: 'abandoned',
      pids: [],
      quarantinedPath: undefined,
    }),
    170_000,
  );
  assert.ok(failed);
  assert.equal(failed.shortLabel, '隔离失败');
  assert.equal(failed.announcement, '已放弃等待，但工作区隔离没有成功');
  assert.equal(failed.countdownText, null);
  assert.equal(failed.quarantinedPath, null);
  assert.equal(failed.quarantineFailed, true);
  assert.equal(failed.pidsLine, null);
  assert.equal(failed.outsidersLine, null);

  // 空字符串路径也视为隔离失败，不显示空路径
  const blankPath = describeExitConfirmation(
    makeConfirmation({
      state: 'abandoned',
      quarantinedPath: '   ',
    }),
    170_000,
  );
  assert.ok(blankPath);
  assert.equal(blankPath.quarantinedPath, null);
  assert.equal(blankPath.quarantineFailed, true);
  assert.equal(blankPath.announcement, '已放弃等待，但工作区隔离没有成功');
});

test('overlay cleared: returns null so card restores original state with no leftover', () => {
  assert.equal(describeExitConfirmation(undefined, 130_000), null);
});

test('receipt quarantine copy: reason, path, pids, and absent quarantine', () => {
  assert.equal(describeReceiptQuarantine(undefined), null);
  const receiptQuarantine: NonNullable<ExecutionReceipt['quarantine']> = {
    path: '/tmp/agent-office/quarantine/run-42',
    reason: '停止超时，仍有子进程存活',
    pids: [3012, 3013],
  };
  const view = describeReceiptQuarantine(receiptQuarantine);
  assert.ok(view);
  assert.equal(view.title, '工作区已隔离');
  assert.equal(view.reason, '停止超时，仍有子进程存活');
  assert.equal(view.path, '/tmp/agent-office/quarantine/run-42');
  assert.equal(view.missingPathNotice, null);
  assert.equal(view.pidsLine, '相关进程号：3012、3013');

  const noPath = describeReceiptQuarantine({ path: ' ', reason: '', pids: [] });
  assert.ok(noPath);
  assert.equal(noPath.path, null);
  assert.equal(noPath.missingPathNotice, '隔离路径未记录');
  assert.equal(noPath.reason, '退出未确认到期，本地服务已放弃等待');
  assert.equal(noPath.pidsLine, null);
});

test('THREAD_UPDATED replacement: adds, transitions, and cleanly removes exitConfirmation', () => {
  const initial = [makeThread({ id: 't1', status: 'RUNNING' }), makeThread({ id: 't2', status: 'DONE' })];

  // 1. 带上 unconfirmed 叠加层
  const withUnconfirmed = applyThreadUpdated(
    initial,
    makeThread({ id: 't1', status: 'FAILED', exitConfirmation: makeConfirmation() }),
  );
  assert.equal(withUnconfirmed.length, 2);
  assert.equal(withUnconfirmed[0].exitConfirmation?.state, 'unconfirmed');
  assert.equal(withUnconfirmed[1].id, 't2');

  // 2. 切换为 abandoned
  const withAbandoned = applyThreadUpdated(
    withUnconfirmed,
    makeThread({
      id: 't1',
      status: 'FAILED',
      exitConfirmation: makeConfirmation({
        state: 'abandoned',
        quarantinedPath: 'D:\\quarantine\\t1',
      }),
    }),
  );
  assert.equal(withAbandoned[0].exitConfirmation?.state, 'abandoned');
  assert.equal(withAbandoned[0].exitConfirmation?.quarantinedPath, 'D:\\quarantine\\t1');

  // 3. 确认完成：新事件去掉 exitConfirmation，整体替换后不再残留该字段
  const cleared = applyThreadUpdated(
    withAbandoned,
    makeThread({ id: 't1', status: 'FAILED' }),
  );
  assert.equal(cleared[0].exitConfirmation, undefined);
  assert.equal('exitConfirmation' in cleared[0], false);
  assert.equal(describeExitConfirmation(cleared[0].exitConfirmation, 180_000), null);

  // 4. 新线程追加
  const appended = applyThreadUpdated(
    cleared,
    makeThread({ id: 't3', status: 'RUNNING', exitConfirmation: makeConfirmation() }),
  );
  assert.equal(appended.length, 3);
  assert.equal(appended[2].id, 't3');
  assert.equal(appended[2].exitConfirmation?.state, 'unconfirmed');
});

test('unconfirmed copy: handles missing timing fields without NaN or jargon', () => {
  const missingTimeout = describeExitConfirmation(
    {
      ...makeConfirmation(),
      retryMs: 0,
      timeoutMs: Number.NaN,
    },
    130_000,
  );
  assert.ok(missingTimeout);
  assert.equal(missingTimeout.remainingSeconds, null);
  assert.equal(
    missingTimeout.announcement,
    '进程尚未停干净，本地服务正在自动重试，到期后会放弃并隔离工作区',
  );
  assert.equal(missingTimeout.countdownText, null);
  assert.doesNotMatch(missingTimeout.announcement, /NaN|exitConfirmation|unconfirmed/i);
});

test('layout height: overlay adds EXIT_CONFIRM_STRIP_HEIGHT and restores when cleared', () => {
  const normal = makeThread({ id: 't1' });
  const withUnconfirmed = makeThread({ id: 't1', exitConfirmation: makeConfirmation() });
  const withAbandoned = makeThread({
    id: 't1',
    exitConfirmation: makeConfirmation({ state: 'abandoned', quarantinedPath: 'D:\\q\\t1' }),
  });

  assert.equal(getTaskNodeHeight(normal), TASK_NODE_HEIGHT);
  assert.equal(getTaskNodeHeight(withUnconfirmed), TASK_NODE_HEIGHT + EXIT_CONFIRM_STRIP_HEIGHT);
  assert.equal(getTaskNodeHeight(withAbandoned), TASK_NODE_HEIGHT + EXIT_CONFIRM_STRIP_HEIGHT);

  const restored = applyThreadUpdated([withAbandoned], makeThread({ id: 't1' }));
  assert.equal(getTaskNodeHeight(restored[0]), TASK_NODE_HEIGHT);
});

test('layout vertical spacing: stacked overlay nodes do not overlap', () => {
  const top = makeThread({
    id: 't-top',
    exitConfirmation: makeConfirmation({ state: 'unconfirmed' }),
  });
  const bottom = makeThread({
    id: 't-bottom',
    exitConfirmation: makeConfirmation({
      state: 'abandoned',
      quarantinedPath: 'D:\\Agent-Office\\quarantine\\wt-bottom',
    }),
  });

  const positions = computeFlow2DLayout(
    'supervisor-hub',
    [top, bottom],
    [
      { source: 'supervisor-hub', target: top.id },
      { source: 'supervisor-hub', target: bottom.id },
      { source: top.id, target: bottom.id },
    ],
  );

  const topPos = positions.get(top.id);
  const bottomPos = positions.get(bottom.id);
  assert.ok(topPos);
  assert.ok(bottomPos);

  const topHeight = getTaskNodeHeight(top);
  const bottomHeight = getTaskNodeHeight(bottom);
  assert.equal(topHeight, TASK_NODE_HEIGHT + EXIT_CONFIRM_STRIP_HEIGHT);
  assert.equal(bottomHeight, TASK_NODE_HEIGHT + EXIT_CONFIRM_STRIP_HEIGHT);

  // 上下相邻的两个带叠加层节点：纵向间距不小于上方节点高度（矩形不重叠）
  assert.ok(
    bottomPos.y - topPos.y >= topHeight,
    `expected vertical distance >= ${topHeight}, got ${bottomPos.y - topPos.y}`,
  );
  assert.ok(
    topPos.y + topHeight <= bottomPos.y,
    `top node bottom (${topPos.y + topHeight}) overlaps bottom node top (${bottomPos.y})`,
  );
});

test('wiring: live region excludes countdownText, card is compact, and layout shares height constants', () => {
  const srcRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../src');
  const storeText = readFileSync(path.join(srcRoot, 'store/useOfficeStore.ts'), 'utf8');
  assert.match(storeText, /applyThreadUpdated\(state\.threads,\s*incoming\)/);

  const cardText = readFileSync(path.join(srcRoot, 'components/AgentTaskNode.tsx'), 'utf8');
  const inspectorText = readFileSync(path.join(srcRoot, 'components/InspectorPane.tsx'), 'utf8');
  const flowText = readFileSync(path.join(srcRoot, 'components/Flow2DView.tsx'), 'utf8');

  for (const text of [cardText, inspectorText]) {
    assert.match(text, /useSharedSecondClock/);
    assert.doesNotMatch(text, /\bsetInterval\s*\(/);
    // live region 仅包裹不随时间变化的 announcement，不包裹 countdownText
    assert.match(
      text,
      /role=\{exitView\.liveRole\}[\s\S]{0,80}aria-live=\{exitView\.ariaLive\}[^>]*>\s*\{exitView\.announcement\}\s*<\/span>/,
    );
  }

  // 卡片只放紧凑一条：不放进程号、外部程序说明、隔离路径、复制按钮
  assert.doesNotMatch(cardText, /exitView\.pidsLine|exitView\.outsidersLine|exitView\.quarantinedPath|复制隔离路径/);
  // 卡片与 2D 布局共用同一套高度常量出处
  assert.match(cardText, /from '\.\.\/utils\/flowLayout'/);
  assert.match(cardText, /EXIT_CONFIRM_STRIP_HEIGHT/);
  assert.match(cardText, /getTaskNodeHeight/);
  assert.match(flowText, /from '\.\.\/utils\/flowLayout'/);
  assert.match(flowText, /computeFlow2DLayout/);
});

test('header status label never duplicates exit confirmation strip shortLabel', () => {
  const allStatuses: readonly ThreadStatus[] = [
    'PENDING',
    'DISPATCHING',
    'RUNNING',
    'REVIEWING',
    'REWORKING',
    'DONE',
    'FAILED',
  ];
  const exitCases: readonly ExitConfirmation[] = [
    makeConfirmation({ state: 'unconfirmed' }),
    makeConfirmation({ state: 'abandoned', quarantinedPath: 'D:\\Agent-Office\\quarantine\\wt-1' }),
    makeConfirmation({ state: 'abandoned', quarantinedPath: undefined }),
  ];

  for (const status of allStatuses) {
    const headerLabel = flowThreadStatusLabel(status);
    assert.equal([...headerLabel].length, 2, `header status label "${headerLabel}" must stay 2 chars`);
    for (const ec of exitCases) {
      const exitView = describeExitConfirmation(ec, 130_000);
      assert.ok(exitView);
      assert.notEqual(
        headerLabel,
        exitView.shortLabel,
        `header label "${headerLabel}" must not duplicate strip label "${exitView.shortLabel}"`,
      );
    }
  }

  // 接线核对：AgentTaskNode 头部只显示原有状态短标签，不重复 exitView.shortLabel，同时保留边框/进度条警告错误色调
  const srcRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../src');
  const cardText = readFileSync(path.join(srcRoot, 'components/AgentTaskNode.tsx'), 'utf8');
  assert.match(cardText, /const statusShortLabel = asOf \+ \(why === 'receipt' \? TONE_NAMES\.waiting : flowThreadStatusLabel\(shown\)\);/);
  assert.doesNotMatch(cardText, /statusShortLabel\s*=\s*exitView\s*\?/);
  assert.match(
    cardText,
    /data-testid=\{`node-status-\$\{thread\.id\}`\}[\s\S]{0,360}\{statusShortLabel\}/,
  );
  // 退出确认的警告/错误色调仍作用在边框与进度条上
  assert.match(cardText, /progressBarColor\s*=\s*exitView\s*\?\s*exitView\.color/);
  assert.match(cardText, /exitView\.tone === 'warning'\s*\?\s*'rgba\(245, 158, 11, 0\.65\)'/);
});
