import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import {
  BOOT_FAILURE_DIALOG_MESSAGE,
  BOOT_FAILURE_DIALOG_TITLE,
  BOOT_FAILURE_OPEN_LOGS_LABEL,
  BOOT_FAILURE_QUIT_LABEL,
  BOOT_FAILURE_RETRY_LABEL,
  KernelBootRunner,
  buildKernelRecoveryDialog,
  resolveKernelRecoveryAction,
} from '../src/boot-failure.ts';

const LOG_DIR = '/mock/agenthub/logs';

function createHarness({
  starts = [],
  responses = [],
  openLogDir,
} = {}) {
  let startCalls = 0;
  let quitCalls = 0;
  let quitting = false;
  const started = [];
  const stopped = [];
  const dialogs = [];
  const openedDirs = [];
  const logs = [];
  let dialogIndex = 0;

  const runner = new KernelBootRunner({
    startKernel: async () => {
      const idx = startCalls++;
      const plan = idx < starts.length ? starts[idx] : { baseUrl: `http://127.0.0.1:${3001 + idx}` };
      if (typeof plan === 'function') return await plan(idx);
      if (plan instanceof Error) throw plan;
      return plan;
    },
    onStarted: (kernel) => {
      started.push(kernel);
    },
    stopStarted: (kernel) => {
      stopped.push(kernel);
    },
    showDialog: async (options) => {
      dialogs.push(options);
      const next = responses[dialogIndex++];
      if (typeof next === 'function') return await next(options);
      return { response: next ?? options.cancelId };
    },
    getLogDir: () => LOG_DIR,
    openLogDir: async (dir) => {
      openedDirs.push(dir);
      if (openLogDir) return await openLogDir(dir);
      return '';
    },
    quit: () => {
      quitCalls += 1;
      quitting = true;
    },
    isQuitting: () => quitting,
    log: (level, scope, message, detail) => {
      logs.push({ level, scope, message, detail });
    },
  });

  return {
    runner,
    started,
    stopped,
    dialogs,
    openedDirs,
    logs,
    get startCalls() { return startCalls; },
    get quitCalls() { return quitCalls; },
    setQuitting(value) { quitting = value; },
  };
}

function collectTsFiles(dir) {
  const results = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      results.push(...collectTsFiles(full));
    } else if (entry.isFile() && entry.name.endsWith('.ts')) {
      results.push(full);
    }
  }
  return results;
}

test('1. 第一次就成：不弹框，开一次主窗口', async () => {
  const h = createHarness({
    starts: [{ baseUrl: 'http://127.0.0.1:3001', managed: true }],
  });
  const result = await h.runner.start();
  assert.deepEqual(result, { baseUrl: 'http://127.0.0.1:3001', managed: true });
  assert.equal(h.startCalls, 1);
  assert.equal(h.dialogs.length, 0);
  assert.equal(h.started.length, 1);
  assert.equal(h.quitCalls, 0);
});

test('2. 失败 → 点“再试一次” → 成：弹一次框，开一次主窗口，没有退出', async () => {
  const h = createHarness({
    starts: [
      new Error('端口 3001 不可用'),
      { baseUrl: 'http://127.0.0.1:3002', managed: true },
    ],
    responses: [0],
  });
  const result = await h.runner.start();
  assert.deepEqual(result, { baseUrl: 'http://127.0.0.1:3002', managed: true });
  assert.equal(h.startCalls, 2);
  assert.equal(h.dialogs.length, 1);
  assert.equal(h.started.length, 1);
  assert.deepEqual(h.started[0], { baseUrl: 'http://127.0.0.1:3002', managed: true });
  assert.equal(h.quitCalls, 0);

  const dlg = h.dialogs[0];
  assert.equal(dlg.title, BOOT_FAILURE_DIALOG_TITLE);
  assert.equal(dlg.message, BOOT_FAILURE_DIALOG_MESSAGE);
  assert.deepEqual(dlg.buttons, [BOOT_FAILURE_RETRY_LABEL, BOOT_FAILURE_OPEN_LOGS_LABEL, BOOT_FAILURE_QUIT_LABEL]);
  assert.equal(dlg.defaultId, 0);
  assert.equal(dlg.cancelId, 2);
  assert.equal(dlg.noLink, true);
  assert.match(dlg.detail, /端口 3001 不可用/);
  assert.ok(dlg.detail.includes(LOG_DIR), '框正文应写出日志目录路径');
});

test('3. 失败 → 再试 → 又失败（原因不同）：第二个框里是第二次的原因', async () => {
  const h = createHarness({
    starts: [
      new Error('第一次原因：找不到内核二进制'),
      new Error('第二次原因：配置文件权限不足'),
    ],
    responses: [0, 2],
  });
  const result = await h.runner.start();
  assert.equal(result, null);
  assert.equal(h.startCalls, 2);
  assert.equal(h.dialogs.length, 2);
  assert.match(h.dialogs[0].detail, /第一次原因：找不到内核二进制/);
  assert.match(h.dialogs[1].detail, /第二次原因：配置文件权限不足/);
  assert.doesNotMatch(h.dialogs[1].detail, /第一次原因：找不到内核二进制/);
  assert.equal(h.started.length, 0);
  assert.equal(h.quitCalls, 1);
});

test('4. 失败 → 点“打开日志目录”：打开的就是日志目录；之后框还在等用户；再点“退出”才退出', async () => {
  const h = createHarness({
    starts: [new Error('内核握手超时')],
    responses: [1, 2],
  });
  const result = await h.runner.start();
  assert.equal(result, null);
  assert.deepEqual(h.openedDirs, [LOG_DIR]);
  assert.equal(h.dialogs.length, 2, '打开日志目录后框应重新出现继续等用户');
  assert.equal(h.startCalls, 1, '打开日志目录不应触发重启内核');
  assert.equal(h.quitCalls, 1, '直到用户点退出才退出');
});

test('5. 打开日志目录失败：用户看得到这件事（返回错误串与抛错两种情况）', async () => {
  const h1 = createHarness({
    starts: [new Error('启动超时')],
    responses: [1, 2],
    openLogDir: async () => '系统无法打开该目录：Access is denied',
  });
  await h1.runner.start();
  assert.equal(h1.dialogs.length, 2);
  assert.match(h1.dialogs[1].detail, /打开日志目录失败/);
  assert.match(h1.dialogs[1].detail, /Access is denied/);
  assert.equal(h1.quitCalls, 1);

  const h2 = createHarness({
    starts: [new Error('启动超时')],
    responses: [1, 2],
    openLogDir: async () => { throw new Error('EACCES: mkdir failed'); },
  });
  await h2.runner.start();
  assert.equal(h2.dialogs.length, 2);
  assert.match(h2.dialogs[1].detail, /打开日志目录失败/);
  assert.match(h2.dialogs[1].detail, /EACCES: mkdir failed/);
  assert.equal(h2.quitCalls, 1);
});

test('6. 失败 → 退出 / Esc（cancelId）：退出一次，不重试', async () => {
  const h = createHarness({
    starts: [new Error('内核启动异常')],
    responses: [(options) => ({ response: options.cancelId })],
  });
  const result = await h.runner.start();
  assert.equal(result, null);
  assert.equal(h.startCalls, 1);
  assert.equal(h.dialogs.length, 1);
  assert.equal(h.dialogs[0].cancelId, 2);
  assert.equal(h.started.length, 0);
  assert.equal(h.quitCalls, 1);
});

test('7. 框开着时应用开始退出：不再弹第二个、不再重试', async () => {
  let resolveDialog;
  let capturedSignal;
  const h = createHarness({
    starts: [new Error('首次启动失败'), { baseUrl: 'http://127.0.0.1:3009' }],
    responses: [
      (options) => new Promise((resolve) => {
        capturedSignal = options.signal;
        resolveDialog = resolve;
      }),
    ],
  });

  const runPromise = h.runner.start();
  for (let i = 0; i < 5; i++) await Promise.resolve();
  assert.equal(h.dialogs.length, 1, '此时弹框正开着');
  assert.equal(capturedSignal.aborted, false);

  h.setQuitting(true);
  h.runner.cancel();
  assert.equal(capturedSignal.aborted, true, 'cancel 应中止弹框的 AbortSignal');

  // 即使系统对话框返回了“再试一次”，因为正在退出，绝不能再重试或弹第二个框
  resolveDialog({ response: 0 });
  const result = await runPromise;
  assert.equal(result, null);
  assert.equal(h.startCalls, 1, '正在退出时不得再次启动内核');
  assert.equal(h.dialogs.length, 1, '不得弹出第二个框');
  assert.equal(h.started.length, 0);
  assert.equal(h.quitCalls, 0, '应用已在退出，不重复调用 quit');
});

test('8. 连点两下“再试一次”或流程被并发调用两次：内核只被启动一次，框只有一个', async () => {
  let resolveFirstStart;
  const h = createHarness({
    starts: [
      () => new Promise((resolve) => { resolveFirstStart = resolve; }),
    ],
  });

  const p1 = h.runner.start();
  const p2 = h.runner.start();
  assert.strictEqual(p1, p2, '并发调用应复用同一个进行中的启动流程');
  assert.equal(h.startCalls, 1, '内核只被启动一次');

  resolveFirstStart({ baseUrl: 'http://127.0.0.1:3010' });
  const [r1, r2] = await Promise.all([p1, p2]);
  assert.deepEqual(r1, { baseUrl: 'http://127.0.0.1:3010' });
  assert.deepEqual(r2, { baseUrl: 'http://127.0.0.1:3010' });
  assert.equal(h.startCalls, 1);
  assert.equal(h.started.length, 1);

  // 失败后框开着时再次并发调用 start()，框仍只有一个，且点击重试后内核只再启动一次
  let resolveDlg;
  const h2 = createHarness({
    starts: [
      new Error('首次失败'),
      { baseUrl: 'http://127.0.0.1:3011' },
    ],
    responses: [
      () => new Promise((resolve) => { resolveDlg = resolve; }),
    ],
  });
  const f1 = h2.runner.start();
  for (let i = 0; i < 5; i++) await Promise.resolve();
  const f2 = h2.runner.start();
  assert.strictEqual(f1, f2);
  assert.equal(h2.dialogs.length, 1, '同一时间只会有一个框');
  resolveDlg({ response: 0 });
  const [fr1, fr2] = await Promise.all([f1, f2]);
  assert.deepEqual(fr1, { baseUrl: 'http://127.0.0.1:3011' });
  assert.deepEqual(fr2, { baseUrl: 'http://127.0.0.1:3011' });
  assert.equal(h2.startCalls, 2);
  assert.equal(h2.dialogs.length, 1);
  assert.equal(h2.started.length, 1);
});

test('共用对话框构造：启动失败（3 按钮）与后台放弃重启（4 按钮）一致且可解析', () => {
  const boot = buildKernelRecoveryDialog({
    title: BOOT_FAILURE_DIALOG_TITLE,
    message: BOOT_FAILURE_DIALOG_MESSAGE,
    detail: 'detail',
    allowLater: false,
  });
  assert.deepEqual(boot.options.buttons, ['再试一次', '打开日志目录', '退出']);
  assert.equal(boot.options.defaultId, 0);
  assert.equal(boot.options.cancelId, 2);
  assert.equal(boot.options.noLink, true);
  assert.equal(resolveKernelRecoveryAction(0, boot.actions, boot.options.cancelId), 'retry');
  assert.equal(resolveKernelRecoveryAction(1, boot.actions, boot.options.cancelId), 'open-logs');
  assert.equal(resolveKernelRecoveryAction(2, boot.actions, boot.options.cancelId), 'quit');
  assert.equal(resolveKernelRecoveryAction(-1, boot.actions, boot.options.cancelId), 'quit');

  const giveUp = buildKernelRecoveryDialog({
    title: 'AgentFlagship 后台服务已停止',
    message: '后台服务多次意外停止',
    detail: 'detail',
    retryLabel: '重试',
    quitLabel: '退出 AgentFlagship',
    allowLater: true,
  });
  assert.deepEqual(giveUp.options.buttons, ['重试', '打开日志目录', '退出 AgentFlagship', '稍后']);
  assert.equal(giveUp.options.defaultId, 0);
  assert.equal(giveUp.options.cancelId, 3);
  assert.equal(giveUp.options.noLink, true);
  assert.equal(resolveKernelRecoveryAction(3, giveUp.actions, giveUp.options.cancelId), 'later');
});

test('9. 源码守卫：packages/desktop/src/**/*.ts 同步对话框调用为零，boot-failure.ts 不 import electron', () => {
  const srcDir = fileURLToPath(new URL('../src', import.meta.url));
  const tsFiles = collectTsFiles(srcDir);
  assert.ok(tsFiles.length > 0, '应扫描到 packages/desktop/src 下的 TypeScript 源码');

  // 禁止所有 Electron 同步对话框 API（不仅限于某一个函数名）
  const syncDialogPattern = /\b(?:showErrorBox|showMessageBoxSync|showOpenDialogSync|showSaveDialogSync|show[A-Z][A-Za-z]*Sync)\b/g;
  const violations = [];
  for (const file of tsFiles) {
    const content = readFileSync(file, 'utf8');
    const hits = content.match(syncDialogPattern);
    if (hits && hits.length > 0) {
      violations.push(`${path.relative(srcDir, file)}: ${hits.join(', ')}`);
    }
  }
  assert.deepEqual(violations, [], `发现同步系统对话框调用：${violations.join('; ')}`);

  const bootFailureSource = readFileSync(path.join(srcDir, 'boot-failure.ts'), 'utf8');
  assert.doesNotMatch(
    bootFailureSource,
    /(?:from\s+['"]electron['"]|require\(\s*['"]electron['"]\s*\)|import\(\s*['"]electron['"]\s*\))/,
    'boot-failure.ts 不得依赖 electron',
  );
});
