import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import * as bootFailure from '../src/boot-failure.ts';
import {
  ALREADY_RUNNING_DIALOG_MESSAGE,
  ALREADY_RUNNING_DIALOG_TITLE,
  BOOT_FAILURE_DIALOG_MESSAGE,
  BOOT_FAILURE_DIALOG_TITLE,
  BOOT_FAILURE_OPEN_LOGS_LABEL,
  BOOT_FAILURE_QUIT_LABEL,
  BOOT_FAILURE_RETRY_LABEL,
  KernelBootRunner,
  buildKernelRecoveryDialog,
  formatErrorReason,
  resolveKernelRecoveryAction,
} from '../src/boot-failure.ts';
import { KERNEL_EXIT_ALREADY_RUNNING, KernelStartError } from '../src/kernel-launch.ts';

const LOG_DIR = '/mock/agenthub/logs';

function createHarness({
  setupSteps,
  starts = [],
  onStartedPlans = [],
  loadMainWindowPlans,
  responses = [],
  openLogDir,
  platform = 'win32',
  windowCloseTracker =
    typeof bootFailure.BootWindowCloseTracker === 'function'
      ? new bootFailure.BootWindowCloseTracker()
      : undefined,
} = {}) {
  let startCalls = 0;
  let onStartedCalls = 0;
  let loadMainWindowCalls = 0;
  let quitCalls = 0;
  let quitting = false;
  let activeKernel = null;
  const started = [];
  const loaded = [];
  const stopped = [];
  const beforeQuitStopped = [];
  const dialogs = [];
  const openedDirs = [];
  const logs = [];
  let dialogIndex = 0;

  let runner;
  function triggerBeforeQuit() {
    if (quitting) return;
    quitting = true;
    runner.cancel();
    if (activeKernel) {
      beforeQuitStopped.push(activeKernel);
    }
  }

  function triggerQuit() {
    quitCalls += 1;
    triggerBeforeQuit();
  }

  /**
   * 模拟 Electron 在最后一扇窗口被销毁/关闭时发出的 window-all-closed 事件，
   * 按 main.ts 的接法决定是否调用 app.quit()（进而触发 before-quit）。
   */
  function emitWindowAllClosed() {
    const shouldQuit =
      typeof bootFailure.shouldQuitOnWindowAllClosed === 'function'
        ? bootFailure.shouldQuitOnWindowAllClosed({ platform, bootRunning: runner.isRunning })
        : platform !== 'darwin';
    if (shouldQuit) {
      triggerQuit();
    }
    return shouldQuit;
  }

  runner = new KernelBootRunner({
    platform,
    ...(windowCloseTracker ? { windowCloseTracker } : {}),
    ...(setupSteps ? { setupSteps } : {}),
    startKernel: async () => {
      const idx = startCalls++;
      const plan = idx < starts.length ? starts[idx] : { baseUrl: `http://127.0.0.1:${3001 + idx}` };
      const res = typeof plan === 'function' ? await plan(idx) : plan instanceof Error ? (() => { throw plan; })() : plan;
      activeKernel = res;
      return res;
    },
    onStarted: async (kernel) => {
      const idx = onStartedCalls++;
      const plan = idx < onStartedPlans.length ? onStartedPlans[idx] : undefined;
      if (typeof plan === 'function') {
        await plan(kernel, idx);
      } else if (plan instanceof Error) {
        throw plan;
      }
      started.push(kernel);
    },
    ...(loadMainWindowPlans
      ? {
          loadMainWindow: async (kernel) => {
            const idx = loadMainWindowCalls++;
            const plan = idx < loadMainWindowPlans.length ? loadMainWindowPlans[idx] : undefined;
            if (typeof plan === 'function') {
              await plan(kernel, idx);
            } else if (plan instanceof Error) {
              throw plan;
            }
            loaded.push(kernel);
          },
        }
      : {}),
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
      triggerQuit();
    },
    isQuitting: () => quitting,
    log: (level, scope, message, detail) => {
      logs.push({ level, scope, message, detail });
    },
  });

  return {
    runner,
    windowCloseTracker,
    started,
    loaded,
    stopped,
    beforeQuitStopped,
    dialogs,
    openedDirs,
    logs,
    emitWindowAllClosed,
    get startCalls() { return startCalls; },
    get onStartedCalls() { return onStartedCalls; },
    get loadMainWindowCalls() { return loadMainWindowCalls; },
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

test('10. 建主窗口抛错 → 出框 → 选重试只再建窗口不重起内核 → 再失败再出框 → 选退出停内核', async () => {
  const kernel = { baseUrl: 'http://127.0.0.1:3021', managed: true };
  const h = createHarness({
    starts: [kernel],
    onStartedPlans: [
      new Error('窗口图形上下文创建失败'),
      new Error('主窗口 preload 加载异常'),
    ],
    responses: [0, 1, 2],
  });

  const result = await h.runner.start();
  assert.equal(result, null);
  assert.equal(h.startCalls, 1, '重试建主窗口时不得重新启动内核');
  assert.equal(h.onStartedCalls, 2, '重试一次后建主窗口共尝试两次');
  assert.equal(h.dialogs.length, 3, '第一次失败出框 + 第二次失败出框 + 打开日志目录后重出框');

  const firstDlg = h.dialogs[0];
  assert.equal(firstDlg.title, BOOT_FAILURE_DIALOG_TITLE);
  assert.equal(firstDlg.message, '无法打开主窗口');
  assert.deepEqual(firstDlg.buttons, [BOOT_FAILURE_RETRY_LABEL, BOOT_FAILURE_OPEN_LOGS_LABEL, BOOT_FAILURE_QUIT_LABEL]);
  assert.equal(firstDlg.defaultId, 0);
  assert.equal(firstDlg.cancelId, 2);
  assert.equal(firstDlg.noLink, true);
  assert.match(firstDlg.detail, /打开主窗口/);
  assert.match(firstDlg.detail, /窗口图形上下文创建失败/);
  assert.ok(firstDlg.detail.includes(LOG_DIR), '框正文应包含日志目录路径');

  const secondDlg = h.dialogs[1];
  assert.match(secondDlg.detail, /主窗口 preload 加载异常/);
  assert.doesNotMatch(secondDlg.detail, /窗口图形上下文创建失败/);

  assert.deepEqual(h.openedDirs, [LOG_DIR]);
  assert.equal(h.quitCalls, 1, '用户选退出后应退出一次');
  assert.deepEqual(h.stopped, [kernel], '内核已起、窗口没起，退出时必须停掉内核');

  // 建主窗口失败后重试成功：内核只起一次，不退出也不停内核
  const hRetryOk = createHarness({
    starts: [kernel],
    onStartedPlans: [new Error('首次建窗失败'), undefined],
    responses: [0],
  });
  const okResult = await hRetryOk.runner.start();
  assert.deepEqual(okResult, kernel);
  assert.equal(hRetryOk.startCalls, 1, '建窗重试成功时内核仍只启动一次');
  assert.equal(hRetryOk.onStartedCalls, 2);
  assert.equal(hRetryOk.started.length, 1);
  assert.equal(hRetryOk.stopped.length, 0);
  assert.equal(hRetryOk.quitCalls, 0);
});

test('11. 主窗口加载页面失败 → 出框 → 重试只重加载不重起内核；选退出停内核', async () => {
  const kernel = { baseUrl: 'http://127.0.0.1:3022', managed: true };
  const hRetryOk = createHarness({
    starts: [kernel],
    loadMainWindowPlans: [new Error('ERR_CONNECTION_REFUSED (-102)'), undefined],
    responses: [0],
  });
  const okResult = await hRetryOk.runner.start();
  assert.deepEqual(okResult, kernel);
  assert.equal(hRetryOk.startCalls, 1, '重加载页面不得重起内核');
  assert.equal(hRetryOk.onStartedCalls, 1, '重加载页面不得重复建窗口');
  assert.equal(hRetryOk.loadMainWindowCalls, 2);
  assert.equal(hRetryOk.dialogs.length, 1);
  assert.equal(hRetryOk.dialogs[0].title, BOOT_FAILURE_DIALOG_TITLE);
  assert.equal(hRetryOk.dialogs[0].message, '无法加载主页面');
  assert.deepEqual(hRetryOk.dialogs[0].buttons, [BOOT_FAILURE_RETRY_LABEL, BOOT_FAILURE_OPEN_LOGS_LABEL, BOOT_FAILURE_QUIT_LABEL]);
  assert.match(hRetryOk.dialogs[0].detail, /加载主页面/);
  assert.match(hRetryOk.dialogs[0].detail, /ERR_CONNECTION_REFUSED/);
  assert.equal(hRetryOk.stopped.length, 0);
  assert.equal(hRetryOk.quitCalls, 0);

  const hQuit = createHarness({
    starts: [kernel],
    loadMainWindowPlans: [new Error('ERR_FAILED (-2)')],
    responses: [(options) => ({ response: options.cancelId })],
  });
  const quitResult = await hQuit.runner.start();
  assert.equal(quitResult, null);
  assert.deepEqual(hQuit.stopped, [kernel], '页面加载失败后关闭框退出时必须停掉内核');
  assert.equal(hQuit.quitCalls, 1);
});

test('12. 一次性注册抛错与 app.whenReady 失败 → 出框无“重试”按钮、退出不留内核', async () => {
  const h = createHarness({
    setupSteps: [
      {
        id: 'permissions',
        stepLabel: '初始化权限保护',
        message: '无法初始化权限保护',
        summary: '桌面端未能完成权限保护设置，暂时无法继续启动。',
        allowRetry: false,
        run: () => {},
      },
      {
        id: 'ipc',
        stepLabel: '注册桌面通信通道',
        message: '无法注册桌面通信通道',
        summary: '桌面端未能完成内部通信通道注册，暂时无法继续启动。',
        allowRetry: false,
        run: () => {
          throw new Error('Attempted to register a second handler for desktop:kernel-session');
        },
      },
      {
        id: 'menu',
        stepLabel: '创建应用菜单',
        message: '无法创建应用菜单',
        summary: '桌面端未能创建应用菜单，暂时无法继续启动。',
        allowRetry: false,
        run: () => {},
      },
    ],
    responses: [0, 1],
  });

  const result = await h.runner.start();
  assert.equal(result, null);
  assert.equal(h.startCalls, 0, '前置一次性注册失败后不得启动内核');
  assert.equal(h.dialogs.length, 2, '点打开日志目录后框应继续保留，直到点退出');

  const dlg = h.dialogs[0];
  assert.equal(dlg.title, BOOT_FAILURE_DIALOG_TITLE);
  assert.equal(dlg.message, '无法注册桌面通信通道');
  assert.deepEqual(dlg.buttons, [BOOT_FAILURE_OPEN_LOGS_LABEL, BOOT_FAILURE_QUIT_LABEL]);
  assert.ok(!dlg.buttons.includes(BOOT_FAILURE_RETRY_LABEL), '一次性注册失败不得提供重试按钮');
  assert.equal(dlg.defaultId, 0);
  assert.equal(dlg.cancelId, 1);
  assert.equal(dlg.noLink, true);
  assert.match(dlg.detail, /注册桌面通信通道/);
  assert.match(dlg.detail, /Attempted to register a second handler/);
  assert.ok(dlg.detail.includes(LOG_DIR));
  assert.deepEqual(h.openedDirs, [LOG_DIR]);
  assert.equal(h.stopped.length, 0);
  assert.equal(h.quitCalls, 1);

  // app.whenReady() 本身失败走 handleFatalFailure，同样只给打开日志目录 + 退出
  const hFatal = createHarness({
    responses: [(options) => ({ response: options.cancelId })],
  });
  await hFatal.runner.handleFatalFailure(new Error('Electron ready handshake failed'));
  assert.equal(hFatal.dialogs.length, 1);
  assert.deepEqual(hFatal.dialogs[0].buttons, [BOOT_FAILURE_OPEN_LOGS_LABEL, BOOT_FAILURE_QUIT_LABEL]);
  assert.match(hFatal.dialogs[0].detail, /初始化桌面环境/);
  assert.match(hFatal.dialogs[0].detail, /Electron ready handshake failed/);
  assert.equal(hFatal.quitCalls, 1);
});

test('13. 正在退出时任何一步失败 → 不出框，内核已起则停内核', async () => {
  const kernel = { baseUrl: 'http://127.0.0.1:3023', managed: true };

  // 一次性注册步骤执行期间进入退出态
  const hSetup = createHarness({
    setupSteps: [
      {
        id: 'ipc',
        stepLabel: '注册桌面通信通道',
        message: '无法注册桌面通信通道',
        summary: '桌面端未能完成内部通信通道注册，暂时无法继续启动。',
        allowRetry: false,
        run: () => {
          hSetup.setQuitting(true);
          throw new Error('退出中的注册报错');
        },
      },
    ],
  });
  assert.equal(await hSetup.runner.start(), null);
  assert.equal(hSetup.dialogs.length, 0, '正在退出时一次性注册失败不得弹框');
  assert.equal(hSetup.quitCalls, 0);

  // 建主窗口失败时正在退出：不出框，且必须停掉已启动的内核
  const hWin = createHarness({
    starts: [kernel],
    onStartedPlans: [
      () => {
        hWin.setQuitting(true);
        throw new Error('退出中的建窗报错');
      },
    ],
  });
  assert.equal(await hWin.runner.start(), null);
  assert.equal(hWin.dialogs.length, 0, '正在退出时建主窗口失败不得弹框');
  assert.deepEqual(hWin.stopped, [kernel], '正在退出时建主窗口失败也必须停掉已起内核');
  assert.equal(hWin.quitCalls, 0);

  // 加载主页面失败时正在退出：不出框，且必须停掉已启动的内核
  const hLoad = createHarness({
    starts: [kernel],
    loadMainWindowPlans: [
      () => {
        hLoad.setQuitting(true);
        throw new Error('退出中的加载报错');
      },
    ],
  });
  assert.equal(await hLoad.runner.start(), null);
  assert.equal(hLoad.dialogs.length, 0, '正在退出时加载页面失败不得弹框');
  assert.deepEqual(hLoad.stopped, [kernel], '正在退出时加载页面失败也必须停掉已起内核');
  assert.equal(hLoad.quitCalls, 0);

  // handleFatalFailure 在正在退出时也不出框
  const hFatal = createHarness();
  hFatal.setQuitting(true);
  await hFatal.runner.handleFatalFailure(new Error('退出中的致命异常'));
  assert.equal(hFatal.dialogs.length, 0, '正在退出时致命异常不得弹框');
  assert.equal(hFatal.quitCalls, 0);
});

test('14. 失败原因原文过长时截断到合理长度，保留日志目录', async () => {
  const longReason = 'E'.repeat(1200);
  const formatted = formatErrorReason(new Error(longReason));
  assert.ok(formatted.length <= 400, `失败原因应截断到合理长度，实际为 ${formatted.length}`);
  assert.ok(formatted.endsWith('…'), '截断后的原因应以省略号结尾');

  const h = createHarness({
    starts: [{ baseUrl: 'http://127.0.0.1:3024', managed: true }],
    onStartedPlans: [new Error(longReason)],
    responses: [2],
  });
  await h.runner.start();
  assert.equal(h.dialogs.length, 1);
  assert.ok(h.dialogs[0].detail.length < 700, '弹框正文不得被超长错误原文撑爆');
  assert.ok(h.dialogs[0].detail.includes(LOG_DIR));
});

test('15. 源码守卫：main.ts 的 whenReady 链不许 catch 后直接 app.quit()/app.exit()，启动步骤全部走 bootRunner', () => {
  const srcDir = fileURLToPath(new URL('../src', import.meta.url));
  const mainSource = readFileSync(path.join(srcDir, 'main.ts'), 'utf8');

  const startIdx = mainSource.indexOf('app.whenReady()');
  assert.ok(startIdx >= 0, 'main.ts 应包含 app.whenReady()');

  // 按括号配平提取整个 app.whenReady() 语句链直到分号
  let depthParen = 0;
  let depthBrace = 0;
  let endIdx = -1;
  for (let i = startIdx; i < mainSource.length; i++) {
    const ch = mainSource[i];
    if (ch === '(') depthParen += 1;
    else if (ch === ')') depthParen -= 1;
    else if (ch === '{') depthBrace += 1;
    else if (ch === '}') depthBrace -= 1;
    else if (ch === ';' && depthParen === 0 && depthBrace === 0) {
      endIdx = i + 1;
      break;
    }
  }
  assert.ok(endIdx > startIdx, '应能提取完整的 app.whenReady() 语句');
  const whenReadyChain = mainSource.slice(startIdx, endIdx);

  assert.match(whenReadyChain, /\bbootRunner\.start\s*\(/, 'whenReady 链必须经 bootRunner.start() 启动');
  assert.match(whenReadyChain, /\.catch\s*\(/, 'whenReady 链必须捕获异常并交给恢复流程');
  assert.doesNotMatch(
    whenReadyChain,
    /\bapp\.(?:quit|exit)\s*\(/,
    'whenReady 链上不许在 catch 里直接 app.quit()/app.exit() 绕过恢复弹框流程',
  );
  assert.doesNotMatch(
    whenReadyChain,
    /\b(?:guardPermissions|registerIpcHandlers|buildApplicationMenu)\s*\(/,
    '权限守卫、IPC 注册和菜单创建应经由 bootRunner 编排，不得裸写在 whenReady 回调里绕过失败恢复',
  );
});

test('16. 建主窗口抛错前销毁唯一窗口触发 window-all-closed → 不退出，框照样出来，重试只再建窗口，选退出才退并停内核', async () => {
  const kernel = { baseUrl: 'http://127.0.0.1:3031', managed: true };
  let h;
  h = createHarness({
    platform: 'win32',
    starts: [kernel],
    onStartedPlans: [
      () => {
        // 模拟 createMainWindow 中途抛错前 win.destroy() 销毁唯一窗口，触发 window-all-closed
        h.emitWindowAllClosed();
        throw new Error('preload 脚本绑定失败');
      },
      () => {
        h.emitWindowAllClosed();
        throw new Error('第二次建窗仍失败');
      },
    ],
    responses: [0, 2],
  });

  const result = await h.runner.start();
  assert.equal(result, null);
  assert.equal(h.dialogs.length, 2, '销毁唯一窗口触发 window-all-closed 不得吃掉启动失败框');
  assert.equal(h.dialogs[0].title, BOOT_FAILURE_DIALOG_TITLE);
  assert.equal(h.dialogs[0].message, '无法打开主窗口');
  assert.deepEqual(h.dialogs[0].buttons, [
    BOOT_FAILURE_RETRY_LABEL,
    BOOT_FAILURE_OPEN_LOGS_LABEL,
    BOOT_FAILURE_QUIT_LABEL,
  ]);
  assert.equal(h.dialogs[0].defaultId, 0);
  assert.equal(h.dialogs[0].cancelId, 2);
  assert.match(h.dialogs[0].detail, /preload 脚本绑定失败/);
  assert.match(h.dialogs[1].detail, /第二次建窗仍失败/);
  assert.equal(h.startCalls, 1, '选“再试一次”只再建窗口，不重起内核');
  assert.equal(h.onStartedCalls, 2);
  assert.equal(h.quitCalls, 1, '只有用户选“退出”时才退出');
  assert.deepEqual(h.stopped, [kernel], '选退出时必须停掉已启动的内核');
});

test('17. 加载主页面失败、框开着时隐藏窗口没了 → 不退出，框还在，重试重建窗口能走通', async () => {
  const kernel = { baseUrl: 'http://127.0.0.1:3032', managed: true };
  let winAlive = false;
  let createCount = 0;
  let loadAttempts = 0;
  let h;
  h = createHarness({
    platform: 'linux',
    starts: [kernel],
    onStartedPlans: [
      () => {
        createCount += 1;
        winAlive = true;
      },
    ],
    loadMainWindowPlans: [
      () => {
        loadAttempts += 1;
        throw new Error('ERR_CONNECTION_REFUSED (-102)');
      },
      () => {
        loadAttempts += 1;
        // 模拟 main.ts 里 loadMainWindow 的做法：窗口已销毁则先重建
        if (!winAlive) {
          createCount += 1;
          winAlive = true;
        }
      },
    ],
    responses: [
      async (options) => {
        // 失败框开着等用户选时，隐藏窗口被销毁并触发 window-all-closed
        winAlive = false;
        const decidedQuit = h.emitWindowAllClosed();
        assert.equal(decidedQuit, false, '失败框开着时窗口没了不许决定退出');
        assert.equal(options.signal.aborted, false, '失败框不得被 cancel() 关掉');
        return { response: 0 }; // 点“再试一次”
      },
    ],
  });

  const result = await h.runner.start();
  assert.deepEqual(result, kernel);
  assert.equal(h.startCalls, 1, '加载失败重试不得重起内核');
  assert.equal(createCount, 2, '隐藏窗口销毁后重试应重建主窗口');
  assert.equal(loadAttempts, 2);
  assert.equal(h.dialogs.length, 1);
  assert.equal(h.quitCalls, 0, '重试成功全程不得退出');
  assert.equal(h.stopped.length, 0);
  assert.equal(winAlive, true);
});

test('18. 启动流程正常结束后窗口都没了 → 非 macOS 退出、macOS 不退（纯函数四格 + 端到端 isRunning）', async () => {
  assert.equal(
    typeof bootFailure.shouldQuitOnWindowAllClosed,
    'function',
    'boot-failure.ts 应导出纯函数 shouldQuitOnWindowAllClosed',
  );
  // 纯函数四格全覆盖
  assert.equal(bootFailure.shouldQuitOnWindowAllClosed({ platform: 'win32', bootRunning: true }), false);
  assert.equal(bootFailure.shouldQuitOnWindowAllClosed({ platform: 'darwin', bootRunning: true }), false);
  assert.equal(bootFailure.shouldQuitOnWindowAllClosed({ platform: 'win32', bootRunning: false }), true);
  assert.equal(bootFailure.shouldQuitOnWindowAllClosed({ platform: 'darwin', bootRunning: false }), false);
  assert.equal(bootFailure.shouldQuitOnWindowAllClosed({ platform: 'linux', bootRunning: false }), true);

  // 端到端：正常启动结束后 isRunning 必须已为 false，非 macOS 关最后窗口照旧退出
  const hWin = createHarness({
    platform: 'win32',
    starts: [{ baseUrl: 'http://127.0.0.1:3033', managed: true }],
  });
  await hWin.runner.start();
  assert.equal(hWin.runner.isRunning, false, 'start() 落定后 isRunning 必须已经是 false');
  assert.equal(hWin.emitWindowAllClosed(), true, '正常启动结束后非 macOS 关掉唯一窗口应退出');
  assert.equal(hWin.quitCalls, 1);

  // 端到端：正常启动结束后 macOS 关最后窗口不退出
  const hMac = createHarness({
    platform: 'darwin',
    starts: [{ baseUrl: 'http://127.0.0.1:3034', managed: true }],
  });
  await hMac.runner.start();
  assert.equal(hMac.runner.isRunning, false, 'start() 落定后 isRunning 必须已经是 false');
  assert.equal(hMac.emitWindowAllClosed(), false, '正常启动结束后 macOS 关掉唯一窗口不退出');
  assert.equal(hMac.quitCalls, 0);
});

test('19. 源码守卫：main.ts 的 window-all-closed 必须经 shouldQuitOnWindowAllClosed 判断，不许直接 app.quit()', () => {
  const srcDir = fileURLToPath(new URL('../src', import.meta.url));
  const mainSource = readFileSync(path.join(srcDir, 'main.ts'), 'utf8');

  const startIdx = mainSource.indexOf("app.on('window-all-closed'");
  assert.ok(startIdx >= 0, "main.ts 应包含 app.on('window-all-closed', ...)");

  let depthParen = 0;
  let depthBrace = 0;
  let endIdx = -1;
  for (let i = startIdx; i < mainSource.length; i++) {
    const ch = mainSource[i];
    if (ch === '(') depthParen += 1;
    else if (ch === ')') depthParen -= 1;
    else if (ch === '{') depthBrace += 1;
    else if (ch === '}') depthBrace -= 1;
    else if (ch === ';' && depthParen === 0 && depthBrace === 0) {
      endIdx = i + 1;
      break;
    }
  }
  assert.ok(endIdx > startIdx, "应能提取完整的 app.on('window-all-closed') 语句");
  const handlerBlock = mainSource.slice(startIdx, endIdx);

  assert.match(
    handlerBlock,
    /\bshouldQuitOnWindowAllClosed\s*\(/,
    'window-all-closed 必须调用纯函数 shouldQuitOnWindowAllClosed',
  );
  assert.match(
    handlerBlock,
    /\bbootRunner\.isRunning\b/,
    'window-all-closed 必须把 bootRunner.isRunning 传给纯函数',
  );
  assert.doesNotMatch(
    handlerBlock,
    /process\.platform\s*!==?\s*['"]darwin['"]/,
    'window-all-closed 不许绕过纯函数直接手写 platform 判断',
  );
  assert.match(
    handlerBlock,
    /if\s*\(\s*shouldQuitOnWindowAllClosed\s*\([\s\S]*?\)\s*\)\s*\{\s*app\.quit\(\);\s*\}/,
    'window-all-closed 里只允许在 shouldQuitOnWindowAllClosed(...) 为真时调用 app.quit()',
  );
});

test('20. 非退出态下弹框被意外中止时，不许留下无窗口无框的活进程', async () => {
  const kernel = { baseUrl: 'http://127.0.0.1:3035', managed: true };
  let resolveDlg;
  const h = createHarness({
    starts: [kernel],
    onStartedPlans: [new Error('建窗异常')],
    responses: [
      () => new Promise((resolve) => { resolveDlg = resolve; }),
    ],
  });

  const p = h.runner.start();
  for (let i = 0; i < 5; i++) await Promise.resolve();
  assert.equal(h.dialogs.length, 1);

  // 模拟 isQuitting 仍为 false 时 runner.cancel() 被意外触发
  h.runner.cancel();
  resolveDlg({ response: 0 });
  const result = await p;
  assert.equal(result, null);
  assert.deepEqual(h.stopped, [kernel], '必须停掉已启动的内核');
  assert.equal(h.quitCalls, 1, '非退出态下流程以 null 结束时必须调用 quit，不许留下无窗口无框的活进程');
});

test('21. 纯判断与记账：只有已显示窗口收到 close 才算用户关窗，隐藏窗口或 destroy() 都不算', () => {
  assert.equal(
    typeof bootFailure.isUserInitiatedWindowClose,
    'function',
    'boot-failure.ts 应导出纯函数 isUserInitiatedWindowClose',
  );
  assert.equal(
    typeof bootFailure.BootWindowCloseTracker,
    'function',
    'boot-failure.ts 应导出 BootWindowCloseTracker',
  );

  // 纯函数四格全覆盖
  assert.equal(bootFailure.isUserInitiatedWindowClose({ shown: false, fromCloseEvent: false }), false);
  assert.equal(bootFailure.isUserInitiatedWindowClose({ shown: false, fromCloseEvent: true }), false);
  assert.equal(bootFailure.isUserInitiatedWindowClose({ shown: true, fromCloseEvent: false }), false);
  assert.equal(bootFailure.isUserInitiatedWindowClose({ shown: true, fromCloseEvent: true }), true);

  const tracker = new bootFailure.BootWindowCloseTracker();
  let notified = 0;
  tracker.subscribeUserClose(() => {
    notified += 1;
  });

  // 隐藏窗口即使收到 close 也不算用户关窗
  const hiddenWin = { id: 'hidden' };
  tracker.trackWindow(hiddenWin);
  assert.equal(tracker.onClose(hiddenWin), false);
  assert.equal(tracker.isUserClosed, false);
  assert.equal(notified, 0);

  // 已显示窗口走 destroy()（只发 closed 不发 close）也不算用户关窗
  const destroyedWin = { id: 'destroyed' };
  tracker.trackWindow(destroyedWin);
  tracker.markShown(destroyedWin);
  tracker.onClosed(destroyedWin);
  assert.equal(tracker.isUserClosed, false);
  assert.equal(notified, 0);

  // 已显示窗口收到 close 才算用户关窗
  const userWin = { id: 'user' };
  tracker.trackWindow(userWin);
  tracker.markShown(userWin);
  assert.equal(tracker.onClose(userWin), true);
  assert.equal(tracker.isUserClosed, true);
  assert.equal(notified, 1);
});

test('22. 加载中用户关窗、loadURL 之后拒绝：非 macOS 不出框并退出停内核；macOS 不出框不退出、start() 落定且 isRunning 为 false', async () => {
  // 非 macOS（Windows）
  {
    const kernel = { baseUrl: 'http://127.0.0.1:3041', managed: true };
    const win = { id: 'win-load-reject' };
    let rejectLoad;
    const h = createHarness({
      platform: 'win32',
      starts: [kernel],
      onStartedPlans: [
        () => {
          h.windowCloseTracker?.trackWindow(win);
        },
      ],
      loadMainWindowPlans: [
        () => new Promise((_resolve, reject) => {
          rejectLoad = reject;
        }),
      ],
    });

    const runPromise = h.runner.start();
    for (let i = 0; i < 10; i++) await Promise.resolve();
    assert.equal(h.runner.isRunning, true);

    // ready-to-show 显示窗口后，用户点关闭，随后窗口销毁并触发 loadURL 拒绝
    h.windowCloseTracker?.markShown(win);
    h.windowCloseTracker?.onClose(win);
    h.windowCloseTracker?.onClosed(win);
    h.emitWindowAllClosed();
    rejectLoad(new Error('ERR_ABORTED (-3): BrowserWindow destroyed'));

    const result = await runPromise;
    assert.equal(result, null);
    assert.equal(h.runner.isRunning, false);
    assert.equal(h.dialogs.length, 0, '加载中用户自己关窗不得弹出“无法加载主页面”失败框');
    assert.equal(h.quitCalls, 1, '非 macOS 加载中用户关窗应退出应用');
    assert.deepEqual(h.beforeQuitStopped, [kernel], '非 macOS 退出时内核须经 before-quit 停掉');
    assert.deepEqual(h.stopped, [kernel], '非 macOS 退出时内核必须停掉');
  }

  // macOS
  {
    const kernel = { baseUrl: 'http://127.0.0.1:3042', managed: true };
    const win = { id: 'mac-load-reject' };
    let rejectLoad;
    const h = createHarness({
      platform: 'darwin',
      starts: [kernel],
      onStartedPlans: [
        () => {
          h.windowCloseTracker?.trackWindow(win);
        },
      ],
      loadMainWindowPlans: [
        () => new Promise((_resolve, reject) => {
          rejectLoad = reject;
        }),
      ],
    });

    const runPromise = h.runner.start();
    for (let i = 0; i < 10; i++) await Promise.resolve();

    h.windowCloseTracker?.markShown(win);
    h.windowCloseTracker?.onClose(win);
    h.windowCloseTracker?.onClosed(win);
    h.emitWindowAllClosed();
    rejectLoad(new Error('ERR_ABORTED (-3): BrowserWindow destroyed'));

    const result = await runPromise;
    assert.deepEqual(result, kernel, 'macOS 加载中用户关窗后启动流程应以成功结束');
    assert.equal(h.runner.isRunning, false, 'macOS 关窗后 start() 落定且 isRunning 必须为 false');
    assert.equal(h.dialogs.length, 0, 'macOS 加载中用户关窗不得弹失败框');
    assert.equal(h.quitCalls, 0, 'macOS 加载中用户关窗不得退出');
    assert.equal(h.beforeQuitStopped.length, 0, 'macOS 加载中用户关窗内核应继续运行');
    assert.equal(h.stopped.length, 0, 'macOS 加载中用户关窗不得停掉内核');
    assert.deepEqual(h.started, [kernel], 'targetUrl / onStarted 已执行，后续 activate 可按现有逻辑重建窗口');
  }
});

test('23. 加载中用户关窗、loadURL 永不落定：非 macOS 立刻退出停内核；macOS 立刻以成功结束且不退出', async () => {
  // 非 macOS（Linux）
  {
    const kernel = { baseUrl: 'http://127.0.0.1:3043', managed: true };
    const win = { id: 'linux-never-settle' };
    const h = createHarness({
      platform: 'linux',
      starts: [kernel],
      onStartedPlans: [
        () => {
          h.windowCloseTracker?.trackWindow(win);
        },
      ],
      loadMainWindowPlans: [
        () => new Promise(() => {
          // 故意永不落定
        }),
      ],
    });

    let settled = false;
    const runPromise = h.runner.start().then((value) => {
      settled = true;
      return value;
    });
    for (let i = 0; i < 10; i++) await Promise.resolve();
    assert.equal(settled, false);

    h.windowCloseTracker?.markShown(win);
    h.windowCloseTracker?.onClose(win);
    h.windowCloseTracker?.onClosed(win);
    h.emitWindowAllClosed();

    for (let i = 0; i < 20; i++) await Promise.resolve();
    assert.equal(settled, true, 'loadURL 永不落定时，用户关窗也必须立刻结束第 4 阶段等待');
    const result = await runPromise;
    assert.equal(result, null);
    assert.equal(h.runner.isRunning, false);
    assert.equal(h.dialogs.length, 0);
    assert.equal(h.quitCalls, 1);
    assert.deepEqual(h.beforeQuitStopped, [kernel]);
    assert.deepEqual(h.stopped, [kernel]);
  }

  // macOS
  {
    const kernel = { baseUrl: 'http://127.0.0.1:3044', managed: true };
    const win = { id: 'mac-never-settle' };
    const h = createHarness({
      platform: 'darwin',
      starts: [kernel],
      onStartedPlans: [
        () => {
          h.windowCloseTracker?.trackWindow(win);
        },
      ],
      loadMainWindowPlans: [
        () => new Promise(() => {
          // 故意永不落定
        }),
      ],
    });

    let settled = false;
    const runPromise = h.runner.start().then((value) => {
      settled = true;
      return value;
    });
    for (let i = 0; i < 10; i++) await Promise.resolve();
    assert.equal(settled, false);

    h.windowCloseTracker?.markShown(win);
    h.windowCloseTracker?.onClose(win);
    h.windowCloseTracker?.onClosed(win);
    h.emitWindowAllClosed();

    for (let i = 0; i < 20; i++) await Promise.resolve();
    assert.equal(settled, true, 'macOS 下 loadURL 永不落定时，用户关窗也必须立刻结束第 4 阶段等待');
    const result = await runPromise;
    assert.deepEqual(result, kernel);
    assert.equal(h.runner.isRunning, false);
    assert.equal(h.dialogs.length, 0);
    assert.equal(h.quitCalls, 0);
    assert.equal(h.beforeQuitStopped.length, 0);
    assert.equal(h.stopped.length, 0);
  }
});

test('24. 加载真的失败（已显示窗口被 destroy() 而非用户关窗）→ 失败框照旧，不误判为用户关窗', async () => {
  const kernel = { baseUrl: 'http://127.0.0.1:3045', managed: true };
  const win = { id: 'win-destroyed-not-user' };
  let rejectLoad;
  const h = createHarness({
    platform: 'win32',
    starts: [kernel],
    onStartedPlans: [
      () => {
        h.windowCloseTracker?.trackWindow(win);
      },
    ],
    loadMainWindowPlans: [
      () => new Promise((_resolve, reject) => {
        rejectLoad = reject;
      }),
    ],
    responses: [2],
  });

  const runPromise = h.runner.start();
  for (let i = 0; i < 10; i++) await Promise.resolve();

  // 窗口已显示，但它是被 destroy() 销毁的（不发 close，只发 closed）
  h.windowCloseTracker?.markShown(win);
  h.windowCloseTracker?.onClosed(win);
  h.emitWindowAllClosed();
  rejectLoad(new Error('ERR_FAILED (-2): renderer gone'));

  const result = await runPromise;
  assert.equal(result, null);
  assert.equal(h.dialogs.length, 1, '非用户关窗的 destroy() 不得当成用户关窗，必须正常弹出失败框');
  assert.equal(h.dialogs[0].message, '无法加载主页面');
  assert.deepEqual(h.stopped, [kernel]);
  assert.equal(h.quitCalls, 1);
});

test('25. 失败框开着、窗口已显示、用户关窗 → 框被关、退出并停内核（非 macOS 与 macOS 均不留无主窗口的失败框）', async () => {
  for (const platform of ['win32', 'darwin']) {
    const kernel = { baseUrl: `http://127.0.0.1:${platform === 'darwin' ? 3047 : 3046}`, managed: true };
    const win = { id: `shown-fail-${platform}` };
    let capturedSignal;
    const h = createHarness({
      platform,
      starts: [kernel],
      onStartedPlans: [
        () => {
          h.windowCloseTracker?.trackWindow(win);
        },
      ],
      loadMainWindowPlans: [
        () => {
          // 窗口先 ready-to-show 显示，随后主页面加载失败
          h.windowCloseTracker?.markShown(win);
          throw new Error('ERR_CONNECTION_RESET (-101)');
        },
      ],
      responses: [
        (options) => new Promise(() => {
          capturedSignal = options.signal;
        }),
      ],
    });

    let settled = false;
    const runPromise = h.runner.start().then((value) => {
      settled = true;
      return value;
    });
    for (let i = 0; i < 10; i++) await Promise.resolve();

    assert.equal(h.dialogs.length, 1, `${platform}: 真的加载失败应先弹出失败框`);
    assert.equal(capturedSignal.aborted, false);
    assert.equal(settled, false);

    // 框开着、窗口也开着：用户去关那扇窗
    h.windowCloseTracker?.onClose(win);
    h.windowCloseTracker?.onClosed(win);
    h.emitWindowAllClosed();

    for (let i = 0; i < 20; i++) await Promise.resolve();
    assert.equal(capturedSignal.aborted, true, `${platform}: 用户关掉已显示主窗口时必须关闭失败框`);
    assert.equal(settled, true, `${platform}: 关框后启动流程必须立刻结束`);
    const result = await runPromise;
    assert.equal(result, null);
    assert.equal(h.runner.isRunning, false);
    assert.deepEqual(h.stopped, [kernel], `${platform}: 用户关窗退出时必须停掉内核`);
    assert.equal(h.quitCalls, 1, `${platform}: 失败框开着时用户关掉主窗口按退出处理，不留孤立失败框`);
  }
});

test('26. 源码守卫：main.ts 给主窗口挂了 close 记账、ready-to-show 记显示、bootRunner 接线且第 4 阶段等待用到了它', () => {
  const srcDir = fileURLToPath(new URL('../src', import.meta.url));
  const mainSource = readFileSync(path.join(srcDir, 'main.ts'), 'utf8');
  const bootFailureSource = readFileSync(path.join(srcDir, 'boot-failure.ts'), 'utf8');

  assert.match(mainSource, /\bBootWindowCloseTracker\b/, 'main.ts 必须引入并使用 BootWindowCloseTracker');
  assert.match(mainSource, /new\s+BootWindowCloseTracker\s*\(/, 'main.ts 必须实例化 BootWindowCloseTracker');
  assert.match(
    mainSource,
    /win\.once\(\s*['"]ready-to-show['"][\s\S]*?\.markShown\(\s*win\s*\)/,
    'main.ts 必须在 ready-to-show 显示主窗口时调用 markShown(win)',
  );
  assert.match(
    mainSource,
    /win\.on\(\s*['"]close['"][\s\S]*?\.onClose\(\s*win\s*\)/,
    'main.ts 必须给主窗口挂 close 事件并调用 tracker.onClose(win)',
  );
  assert.match(
    mainSource,
    /win\.on\(\s*['"]closed['"][\s\S]*?\.onClosed\(\s*win\s*\)/,
    'main.ts 必须在 closed 事件里调用 tracker.onClosed(win)',
  );
  assert.doesNotMatch(
    mainSource,
    /win\.on\(\s*['"]closed['"][\s\S]*?\.onClose\(\s*win\s*\)/,
    'main.ts 不许在 closed 事件里误调 onClose(win)（destroy() 只发 closed）',
  );
  assert.match(
    mainSource,
    /new\s+KernelBootRunner[\s\S]*?windowCloseTracker\s*:/,
    'main.ts 必须把 windowCloseTracker 接进 KernelBootRunner',
  );
  assert.match(
    mainSource,
    /new\s+KernelBootRunner[\s\S]*?platform\s*:\s*process\.platform/,
    'main.ts 必须把 process.platform 传给 KernelBootRunner',
  );
  assert.match(
    bootFailureSource,
    /subscribeUserClose\s*\(/,
    'boot-failure.ts 必须订阅 windowCloseTracker 的用户关窗通知',
  );
  assert.match(
    bootFailureSource,
    /Promise\.race\s*\(/,
    'boot-failure.ts 第 4 阶段等待必须用 Promise.race 将 loadMainWindow 与用户关窗并行等待',
  );
});

test('27. 首次启动遇到退出码 20：不自动重试、话属实且带内核原话、点重试可进入、点退出不留内核', async () => {
  const kernelLine = '这个数据目录已经有一个 AgentFlagship 内核在运行（数据目录：D:\\data\\.agenthub，进程号：43210，端口：3001），这一个没有启动';
  const err20 = new KernelStartError(`这个数据目录已经有一个 AgentFlagship 内核在运行，所以这次没有启动。\n${kernelLine}`, {
    alreadyRunning: true,
    bindFailed: false,
    exitCode: KERNEL_EXIT_ALREADY_RUNNING,
    kernelMessage: kernelLine,
  });

  // 27a: 首次遇到 20 -> 框话属实且带内核原话 -> 点“再试一次”成功进入主窗口
  const hRetry = createHarness({
    starts: [err20, { baseUrl: 'http://127.0.0.1:3001', managed: true }],
    responses: [0],
  });
  const okResult = await hRetry.runner.start();
  assert.deepEqual(okResult, { baseUrl: 'http://127.0.0.1:3001', managed: true });
  assert.equal(hRetry.startCalls, 2, '首次遇到 20 不自动重试，用户点再试一次后再起一次');
  assert.equal(hRetry.dialogs.length, 1);
  assert.equal(hRetry.started.length, 1);
  assert.equal(hRetry.quitCalls, 0);

  const dlg = hRetry.dialogs[0];
  assert.equal(dlg.title, ALREADY_RUNNING_DIALOG_TITLE);
  assert.equal(dlg.message, ALREADY_RUNNING_DIALOG_MESSAGE);
  assert.deepEqual(dlg.buttons, [BOOT_FAILURE_RETRY_LABEL, BOOT_FAILURE_OPEN_LOGS_LABEL, BOOT_FAILURE_QUIT_LABEL]);
  assert.equal(dlg.defaultId, 0);
  assert.equal(dlg.cancelId, 2);
  assert.match(dlg.detail, /这个数据目录已经有一个 AgentFlagship 内核在运行，所以这次没有启动/);
  assert.ok(dlg.detail.includes(kernelLine), '应转述内核给的数据目录、进程号与端口');
  assert.match(dlg.detail, /关掉另一个 AgentFlagship/);
  assert.doesNotMatch(dlg.detail, /内核崩溃|端口被占|启动失败：未知原因|已恢复|已重启/);
  assert.ok(dlg.detail.includes(LOG_DIR));

  // 27b: 内核没给 stderr 原话时，不编造进程号或端口，不出现“未知错误”
  const err20NoDetail = new KernelStartError('这个数据目录已经有一个 AgentFlagship 内核在运行，所以这次没有启动。', {
    alreadyRunning: true,
    bindFailed: false,
    exitCode: KERNEL_EXIT_ALREADY_RUNNING,
    kernelMessage: null,
  });
  const hQuit = createHarness({
    starts: [err20NoDetail],
    responses: [2],
  });
  const quitResult = await hQuit.runner.start();
  assert.equal(quitResult, null);
  assert.equal(hQuit.startCalls, 1, '点退出不再试');
  assert.equal(hQuit.dialogs.length, 1);
  assert.equal(hQuit.started.length, 0);
  assert.equal(hQuit.stopped.length, 0);
  assert.equal(hQuit.quitCalls, 1);
  assert.match(hQuit.dialogs[0].detail, /这个数据目录已经有一个 AgentFlagship 内核在运行，所以这次没有启动/);
  assert.doesNotMatch(hQuit.dialogs[0].detail, /进程号|端口|未知错误|内核崩溃|端口被占|启动失败：未知原因|已恢复|已重启/);
});

test('28. 源码守卫：桌面端处理退出码 20 绝不结束别人的进程、不删锁文件、不提供强制接管', () => {
  const srcDir = fileURLToPath(new URL('../src', import.meta.url));
  const tsFiles = collectTsFiles(srcDir);
  assert.ok(tsFiles.length > 0);

  const forbiddenGlobal = [
    /kernel\.lock(?:\.json)?/,
    /强制接管/,
    /\btaskkill\b/i,
    /\bprocess\.kill\b/,
  ];
  const violations = [];
  for (const file of tsFiles) {
    const content = readFileSync(file, 'utf8');
    for (const pattern of forbiddenGlobal) {
      if (pattern.test(content)) {
        violations.push(`${path.relative(srcDir, file)} matched ${pattern}`);
      }
    }
  }
  assert.deepEqual(violations, [], `桌面端源码不允许碰锁文件或结束外部进程：${violations.join('; ')}`);

  // 专门检查处理 KERNEL_EXIT_ALREADY_RUNNING / alreadyRunning 的文件里，处理 20 的分支内没有 kill / rmSync / unlink
  const launchSrc = readFileSync(path.join(srcDir, 'kernel-launch.ts'), 'utf8');
  const idx20 = launchSrc.indexOf('earlyExitCode === KERNEL_EXIT_ALREADY_RUNNING');
  assert.ok(idx20 >= 0, 'kernel-launch.ts 必须按退出码常量 KERNEL_EXIT_ALREADY_RUNNING 判断');
  const branch20 = launchSrc.slice(idx20, idx20 + 600);
  assert.doesNotMatch(branch20, /\.kill\s*\(|rmSync|unlink|rmdir/, '处理退出码 20 的分支里不得 kill 进程或删文件');
});

test('29. 首次启动遇 20 且自己上一个内核未确认退出：提示“上一次的后台服务还没有完全退出”，不提“另一个 AgentFlagship”，无前缀行不出“内核说明”', async () => {
  const errOwn = new KernelStartError('上一次的后台服务还没有完全退出，所以这次没有启动。', {
    alreadyRunning: true,
    ownPreviousStillExiting: true,
    bindFailed: false,
    exitCode: KERNEL_EXIT_ALREADY_RUNNING,
    kernelMessage: null,
  });

  const h = createHarness({
    starts: [errOwn, { baseUrl: 'http://127.0.0.1:3001', managed: true }],
    responses: [0],
  });
  const ok = await h.runner.start();
  assert.deepEqual(ok, { baseUrl: 'http://127.0.0.1:3001', managed: true });
  assert.equal(h.dialogs.length, 1);
  const dlg = h.dialogs[0];
  assert.equal(dlg.title, ALREADY_RUNNING_DIALOG_TITLE);
  assert.equal(dlg.message, bootFailure.OWN_PREVIOUS_EXITING_DIALOG_MESSAGE);
  assert.match(dlg.detail, /上一次的后台服务还没有完全退出，所以这次没有启动/);
  assert.match(dlg.detail, /请稍等片刻后点“再试一次”，或者点“退出”/);
  assert.doesNotMatch(dlg.detail, /另一个 AgentFlagship/);
  assert.doesNotMatch(dlg.detail, /内核说明/);
});

test('30. KX20S：各阶段失败框开着时关窗 → 未在退出时 quit() 恰好 1 次；已在退出时收到 user-closed → quit() 0 次新增', async () => {
  const kernel = { baseUrl: 'http://127.0.0.1:3051', managed: true };
  const err20 = new KernelStartError('这个数据目录已经有一个 AgentFlagship 内核在运行，所以这次没有启动。', {
    alreadyRunning: true,
    bindFailed: false,
    exitCode: KERNEL_EXIT_ALREADY_RUNNING,
    kernelMessage: null,
  });

  const stages = [
    {
      name: 'handleFatalFailure（whenReady 致命失败）',
      setup: (dialogWaiter) => {
        const h = createHarness({ responses: [dialogWaiter] });
        return { h, run: () => h.runner.handleFatalFailure(new Error('whenReady failed')) };
      },
    },
    {
      name: '阶段 1：setupSteps（初始化步骤失败）',
      setup: (dialogWaiter) => {
        const h = createHarness({
          setupSteps: [
            {
              id: 'ipc',
              stepLabel: '注册桌面通信通道',
              message: '无法注册桌面通信通道',
              summary: '桌面端未能完成内部通信通道注册，暂时无法继续启动。',
              allowRetry: false,
              run: () => { throw new Error('ipc init failed'); },
            },
          ],
          responses: [dialogWaiter],
        });
        return { h, run: () => h.runner.start() };
      },
    },
    {
      name: '阶段 2a：startKernel 退出码 20（alreadyRunning）',
      setup: (dialogWaiter) => {
        const h = createHarness({ starts: [err20], responses: [dialogWaiter] });
        return { h, run: () => h.runner.start() };
      },
    },
    {
      name: '阶段 2b：startKernel 普通启动失败',
      setup: (dialogWaiter) => {
        const h = createHarness({ starts: [new Error('spawn failed')], responses: [dialogWaiter] });
        return { h, run: () => h.runner.start() };
      },
    },
    {
      name: '阶段 3：onStarted（打开主窗口失败）',
      setup: (dialogWaiter) => {
        const h = createHarness({
          starts: [kernel],
          onStartedPlans: [new Error('create window failed')],
          responses: [dialogWaiter],
        });
        return { h, run: () => h.runner.start() };
      },
    },
    {
      name: '阶段 4：loadMainWindow（加载主页面失败）',
      setup: (dialogWaiter) => {
        const h = createHarness({
          starts: [kernel],
          loadMainWindowPlans: [new Error('load page failed')],
          responses: [dialogWaiter],
        });
        return { h, run: () => h.runner.start() };
      },
    },
  ];

  for (const stage of stages) {
    // 子情形 A：未在退出时，失败框开着、用户关窗 → quit() 恰好 1 次
    {
      const { h, run } = stage.setup(() => new Promise(() => {}));
      const p = run();
      for (let i = 0; i < 10; i++) await Promise.resolve();
      assert.equal(h.dialogs.length, 1, `${stage.name}（未退出）应先弹出失败框`);

      h.runner.notifyUserClosedWindow();
      await p;
      assert.equal(h.quitCalls, 1, `${stage.name}（未退出）失败框开着时关窗应调用 quit() 恰好 1 次`);
    }

    // 子情形 B：已经在退出时，失败框开着、收到 user-closed → quit() 0 次新增
    {
      const { h, run } = stage.setup(() => new Promise(() => {}));
      const p = run();
      for (let i = 0; i < 10; i++) await Promise.resolve();
      assert.equal(h.dialogs.length, 1, `${stage.name}（已在退出）应先弹出失败框`);

      h.setQuitting(true);
      h.runner.notifyUserClosedWindow();
      await p;
      assert.equal(h.quitCalls, 0, `${stage.name}（已在退出）收到 user-closed 不得再调 quit()`);
    }
  }
});

test('31. KX20S 源码守卫：main.ts 的 before-quit 第二次进入时同样阻止默认退出，继续等待同一个内核停止过程', () => {
  const srcDir = fileURLToPath(new URL('../src', import.meta.url));
  const mainSource = readFileSync(path.join(srcDir, 'main.ts'), 'utf8');
  const startIdx = mainSource.indexOf("app.on('before-quit'");
  assert.ok(startIdx >= 0, "main.ts 应包含 app.on('before-quit', ...)");
  const block = mainSource.slice(startIdx);
  assert.match(
    block,
    /if\s*\(\s*isQuitting\s*\)\s*\{\s*(?:\/\/[^\n]*\n\s*)*e\.preventDefault\(\);\s*return;\s*\}/,
    'before-quit 第二次进入时必须调用 e.preventDefault()，继续等同一个 kernelManager.stop() 结束再由 app.exit(0) 退出',
  );
});
