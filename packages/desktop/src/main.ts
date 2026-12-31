import fs from 'node:fs';
import path from 'node:path';
import {
  app,
  BrowserWindow,
  dialog,
  ipcMain,
  Menu,
  nativeTheme,
  session,
  shell,
  type MenuItemConstructorOptions,
} from 'electron';
import { KernelProcessManager, type KernelStartResult } from './kernel-manager';
import {
  BootWindowCloseTracker,
  KernelBootRunner,
  buildKernelRecoveryDialog,
  resolveKernelRecoveryAction,
  shouldQuitOnWindowAllClosed,
} from './boot-failure';
import { KernelRestarter, MANUAL_RETRY_REASON, type KernelRestartStatus } from './kernel-restart';
import { isExternalWebUrl, isMainWindowSender, mainWindowIpc } from './ipc-sender';
import { appendDesktopLog, getDesktopLogDir, type DesktopLogLevel } from './logger';
import { guardNavigation, guardPermissions } from './web-guards';
import type { DesktopMenuAction } from './preload';

function logMain(level: DesktopLogLevel, scope: string, message: string, detail?: unknown): void {
  appendDesktopLog('desktop-main.log', level, scope, message, detail);
}

process.on('uncaughtException', (err) => {
  logMain('ERROR', 'PROCESS', '主进程未捕获异常 uncaughtException', err);
});

process.on('unhandledRejection', (reason) => {
  logMain('ERROR', 'PROCESS', '主进程未处理 Promise 拒绝 unhandledRejection', reason);
});

const kernelManager = new KernelProcessManager();
const mainWindowCloseTracker = new BootWindowCloseTracker();
let mainWindow: BrowserWindow | null = null;
let targetUrl = '';
let isQuitting = false;
// 重启成功后窗口会重新加载；这条提示留给新页面启动时读取一次。
let pendingKernelNotice: KernelUserNotice | null = null;

interface KernelUserNotice {
  state: KernelRestartStatus['state'];
  message: string;
}

function kernelNoticeText(status: KernelRestartStatus): string {
  if (status.state === 'restarting') {
    if (status.reason === MANUAL_RETRY_REASON) return '正在重新启动后台服务，请稍候，暂时无法操作。';
    return `后台服务意外停止，正在自动重新启动（第 ${status.attempt} 次，最多 ${status.maxAttempts} 次）。请稍候，暂时无法操作。`;
  }
  if (status.state === 'restarted') {
    // 不保证“任务已中断”：内核被强杀或原生崩溃时，执行进程及其子进程可能还活着、还在改工作区。
    return '后台服务已重新启动，界面已重新连接。之前正在执行的任务可能没有正常结束，个别执行进程也可能仍在后台运行；请先检查相关会话和工作区，再决定是否继续。停止前已自动保存的输入还在，之后输入的内容可能没有保存。';
  }
  return `后台服务多次意外停止，已暂停自动重启。${RETRY_HINT}也可以打开日志目录，把 kernel.log 和 desktop-kernel.log 发给维护者；或退出后重新打开 AgentFlagship。`;
}

// 放弃后能再试的入口：状态条和弹框上的“重试”按钮、菜单“视图 → 重新启动后台服务”。
const RESTART_MENU_LABEL = '重新启动后台服务';
const RETRY_HINT = `可以点“重试”，或在菜单“视图 → ${RESTART_MENU_LABEL}”中再启动一次；`;
const SESSION_END_NOTICE = `系统正在注销或关机，后台服务已停止，不会自动重新启动。如果系统并没有注销或关机，${RETRY_HINT.replace(/；$/, '。')}`;

// Windows 注销或关机时，系统会先后发出 query-session-end 和 session-end，并可能在应用退出前
// 先结束内核进程。收到前者后的这段时间内内核退出，不当成意外崩溃去重启；如果注销被取消，
// 用户仍可用上面的入口手动重试。
const SESSION_END_GRACE_MS = 60_000;
let sessionEndingAt = 0;
let giveUpDialog: AbortController | null = null;

const kernelRestarter = new KernelRestarter<KernelStartResult>({
  start: () => kernelManager.start({ preferredPort: kernelManager.getPort() }),
  stopStarted: () => kernelManager.stop(),
  onStatus: (status, result) => handleKernelStatus(status, result),
});
kernelManager.onUnexpectedExit = (reason) => {
  if (sessionEndingAt && Date.now() - sessionEndingAt < SESSION_END_GRACE_MS) {
    logMain('WARN', 'KERNEL', `内核在系统结束会话期间退出（${reason}），不自动重启`);
    if (kernelRestarter.suspend()) {
      sendKernelNotice({ state: 'gave-up', message: SESSION_END_NOTICE });
      updateRestartMenuItem();
    }
    return;
  }
  logMain('ERROR', 'KERNEL', `内核意外退出（${reason}），准备自动重启`);
  kernelRestarter.handleUnexpectedExit(reason);
};

function sendKernelNotice(notice: KernelUserNotice): void {
  if (mainWindow && !mainWindow.isDestroyed()) mainWindow.webContents.send('desktop:kernel-status', notice);
}

/** 菜单里的“重新启动后台服务”只在已放弃自动重启、内核不在运行时可用。 */
function updateRestartMenuItem(): void {
  const item = Menu.getApplicationMenu()?.getMenuItemById('restart-kernel');
  if (item) item.enabled = kernelRestarter.canRetry;
}

/** 用户从菜单、状态条或弹框要求再启动一次后台服务。返回是否真的开始了。 */
function requestKernelRetry(source: string): boolean {
  const started = kernelRestarter.retry();
  logMain('INFO', 'KERNEL', started ? `用户手动重试启动后台服务（${source}）` : `忽略手动重试（${source}）：后台服务正在运行或正在重启`);
  if (started) {
    // 另一个入口已经开始重试时，关掉还开着的放弃弹框（等同于点了“稍后”）。
    giveUpDialog?.abort();
    giveUpDialog = null;
  }
  updateRestartMenuItem();
  return started;
}

function handleKernelStatus(status: KernelRestartStatus, result?: KernelStartResult): void {
  logMain(status.state === 'restarted' ? 'INFO' : 'WARN', 'KERNEL', `内核重启状态: ${status.state}`, status);
  updateRestartMenuItem();
  const notice: KernelUserNotice = { state: status.state, message: kernelNoticeText(status) };
  if (status.state === 'restarted' && result) {
    // 新内核有新的会话凭据（端口尽量沿用原来的），重新加载页面让界面从 preload 取到新凭据。
    targetUrl = result.baseUrl;
    pendingKernelNotice = notice;
    if (mainWindow && !mainWindow.isDestroyed()) void mainWindow.loadURL(targetUrl);
    return;
  }
  sendKernelNotice(notice);
  if (status.state === 'gave-up') void askAfterGivingUp(notice.message);
}

async function askAfterGivingUp(message: string): Promise<void> {
  const controller = new AbortController();
  giveUpDialog = controller;
  try {
    await showGiveUpDialog(message, controller.signal);
  } finally {
    if (giveUpDialog === controller) giveUpDialog = null;
  }
}

async function openDesktopLogDir(dir: string = getDesktopLogDir()): Promise<string> {
  fs.mkdirSync(dir, { recursive: true });
  return await shell.openPath(dir);
}

const bootRunner = new KernelBootRunner<KernelStartResult>({
  platform: process.platform,
  windowCloseTracker: mainWindowCloseTracker,
  setupSteps: [
    {
      id: 'permissions',
      stepLabel: '初始化权限保护',
      message: '无法初始化权限保护',
      summary: '桌面端未能完成权限保护设置，暂时无法继续启动。',
      allowRetry: false,
      // Camera, microphone, notifications, location and the rest are refused unless web-guards.ts lists them.
      run: () => guardPermissions(session.defaultSession, () => targetUrl),
    },
    {
      id: 'ipc',
      stepLabel: '注册桌面通信通道',
      message: '无法注册桌面通信通道',
      summary: '桌面端未能完成内部通信通道注册，暂时无法继续启动。',
      allowRetry: false,
      run: () => registerIpcHandlers(),
    },
    {
      id: 'menu',
      stepLabel: '创建应用菜单',
      message: '无法创建应用菜单',
      summary: '桌面端未能创建应用菜单，暂时无法继续启动。',
      allowRetry: false,
      run: () => buildApplicationMenu(),
    },
  ],
  startKernel: () => kernelManager.start({ preferredPort: 3001 }),
  stopStarted: () => kernelManager.stop(),
  onStarted: (kernel) => {
    targetUrl = kernel.baseUrl;
    logMain('INFO', 'BOOT', `AgentFlagship 主窗口加载地址: ${targetUrl}`, {
      packaged: app.isPackaged,
      managedKernel: kernel.managed,
    });
    mainWindow = createMainWindow(targetUrl, { autoLoad: false });
  },
  loadMainWindow: async (kernel) => {
    if (!mainWindow || mainWindow.isDestroyed()) {
      mainWindow = createMainWindow(kernel.baseUrl, { autoLoad: false });
    }
    await mainWindow.loadURL(kernel.baseUrl);
  },
  showDialog: (options) => dialog.showMessageBox(options),
  getLogDir: () => getDesktopLogDir(),
  openLogDir: (dir) => openDesktopLogDir(dir),
  quit: () => app.quit(),
  isQuitting: () => isQuitting,
  log: logMain,
});

async function showGiveUpDialog(message: string, signal: AbortSignal): Promise<void> {
  for (;;) {
    if (signal.aborted) return;
    const { options, actions } = buildKernelRecoveryDialog({
      title: 'AgentFlagship 后台服务已停止',
      message: '后台服务多次意外停止',
      detail: message,
      retryLabel: '重试',
      quitLabel: '退出 AgentFlagship',
      allowLater: true,
      signal,
    });
    const owner = mainWindow && !mainWindow.isDestroyed() ? mainWindow : undefined;
    const { response } = owner ? await dialog.showMessageBox(owner, options) : await dialog.showMessageBox(options);
    if (isQuitting || signal.aborted) return;
    const action = resolveKernelRecoveryAction(response, actions, options.cancelId);
    if (action === 'retry') {
      requestKernelRetry('弹框');
      return;
    }
    if (action === 'quit') {
      app.quit();
      return;
    }
    if (action !== 'open-logs') return;
    await openDesktopLogDir();
  }
}

function dispatchMenuAction(action: DesktopMenuAction): void {
  if (!mainWindow || mainWindow.isDestroyed()) return;
  mainWindow.webContents.send('desktop:menu-action', action);
}

function buildApplicationMenu(): void {
  const isMac = process.platform === 'darwin';

  const template: MenuItemConstructorOptions[] = [
    ...(isMac
      ? [
          {
            label: app.name,
            submenu: [
              { role: 'about', label: '关于 AgentFlagship' },
              { type: 'separator' },
              {
                label: '系统设置…',
                accelerator: 'CmdOrCtrl+,',
                click: () => dispatchMenuAction('open-settings'),
              },
              { type: 'separator' },
              { role: 'services', label: '服务' },
              { type: 'separator' },
              { role: 'hide', label: '隐藏 AgentFlagship' },
              { role: 'hideOthers', label: '隐藏其他' },
              { role: 'unhide', label: '全部显示' },
              { type: 'separator' },
              { role: 'quit', label: '退出 AgentFlagship' },
            ] as MenuItemConstructorOptions[],
          },
        ]
      : []),
    {
      label: '文件',
      submenu: [
        {
          label: '新建会话',
          accelerator: 'CmdOrCtrl+N',
          click: () => dispatchMenuAction('new-session'),
        },
        {
          label: '打开本地项目目录…',
          accelerator: 'CmdOrCtrl+O',
          click: () => dispatchMenuAction('open-workspace'),
        },
        { type: 'separator' },
        ...(isMac ? [{ role: 'close', label: '关闭窗口' }] : [{ role: 'quit', label: '退出' }]),
      ] as MenuItemConstructorOptions[],
    },
    {
      label: '编辑',
      submenu: [
        { role: 'undo', label: '撤销' },
        { role: 'redo', label: '重做' },
        { type: 'separator' },
        { role: 'cut', label: '剪切' },
        { role: 'copy', label: '复制' },
        { role: 'paste', label: '粘贴' },
        { role: 'selectAll', label: '全选' },
      ],
    },
    {
      label: '视图',
      submenu: [
        {
          label: '切换左侧栏',
          accelerator: 'CmdOrCtrl+B',
          click: () => dispatchMenuAction('toggle-sidebar'),
        },
        {
          label: '切换终端与监视栏',
          accelerator: 'CmdOrCtrl+J',
          click: () => dispatchMenuAction('toggle-inspector'),
        },
        {
          label: '全局快捷指令面板',
          accelerator: 'CmdOrCtrl+K',
          click: () => dispatchMenuAction('command-palette'),
        },
        { type: 'separator' },
        { role: 'reload', label: '重新加载界面' },
        { role: 'forceReload', label: '强制重新加载' },
        { role: 'toggleDevTools', label: '开发者工具' },
        {
          label: '打开运行日志目录',
          click: () => {
            const logDir = getDesktopLogDir();
            if (!fs.existsSync(logDir)) {
              fs.mkdirSync(logDir, { recursive: true });
            }
            void shell.openPath(logDir);
          },
        },
        {
          id: 'restart-kernel',
          label: RESTART_MENU_LABEL,
          enabled: kernelRestarter.canRetry,
          click: () => { requestKernelRetry('菜单'); },
        },
        { type: 'separator' },
        { role: 'resetZoom', label: '实际大小' },
        { role: 'zoomIn', label: '放大' },
        { role: 'zoomOut', label: '缩小' },
        { type: 'separator' },
        { role: 'togglefullscreen', label: '切换全屏' },
      ],
    },
    {
      label: '窗口',
      submenu: [
        { role: 'minimize', label: '最小化' },
        { role: 'zoom', label: '缩放' },
        ...(isMac
          ? [{ type: 'separator' }, { role: 'front', label: '前置全部窗口' }]
          : []),
      ] as MenuItemConstructorOptions[],
    },
  ];

  Menu.setApplicationMenu(Menu.buildFromTemplate(template));
}

function createMainWindow(urlToLoad: string, options?: { autoLoad?: boolean }): BrowserWindow {
  const isMac = process.platform === 'darwin';
  const preloadPath = path.join(__dirname, 'preload.cjs');

  const win = new BrowserWindow({
    width: 1380,
    height: 880,
    minWidth: 960,
    minHeight: 620,
    show: false,
    title: 'AgentFlagship',
    backgroundColor: nativeTheme.shouldUseDarkColors ? '#0c0e13' : '#f2f4f7',
    ...(isMac
      ? {
          titleBarStyle: 'hiddenInset' as const,
          trafficLightPosition: { x: 14, y: 13 },
        }
      : {}),
    webPreferences: {
      preload: preloadPath,
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: true,
      spellcheck: false,
    },
  });

  mainWindowCloseTracker.trackWindow(win);

  try {
    win.once('ready-to-show', () => {
      if (!win.isDestroyed()) {
        win.show();
        mainWindowCloseTracker.markShown(win);
      }
    });

    // 外部链接交由系统默认浏览器打开，避免劫持当前桌面主窗体
    // Keep preload privileges confined to the bundled top-level document, and keep the sandboxed
    // preview frame on its host page (web-guards.ts).
    guardNavigation(win.webContents, () => targetUrl);
    win.webContents.setWindowOpenHandler(({ url }) => {
      if (isExternalWebUrl(url)) {
        void shell.openExternal(url);
      }
      return { action: 'deny' };
    });

    // 记录渲染进程警告/报错、加载失败与崩溃事件，便于后续排查前端异常
    win.webContents.on(
      'console-message',
      (detailsOrEvent, legacyLevel?: number, legacyMessage?: string, legacyLine?: number, legacySourceId?: string) => {
        const details = detailsOrEvent as unknown as {
          level?: string;
          message?: string;
          lineNumber?: number;
          sourceId?: string;
        };
        if (typeof details?.level === 'string') {
          if (details.level === 'warning' || details.level === 'error') {
            logMain(
              details.level === 'error' ? 'ERROR' : 'WARN',
              'RENDERER',
              `${details.message ?? ''} (${details.sourceId ?? ''}:${details.lineNumber ?? 0})`
            );
          }
          return;
        }
        if (typeof legacyLevel === 'number' && legacyLevel >= 2) {
          logMain(
            legacyLevel >= 3 ? 'ERROR' : 'WARN',
            'RENDERER',
            `${legacyMessage ?? ''} (${legacySourceId ?? ''}:${legacyLine ?? 0})`
          );
        }
      }
    );

    win.webContents.on('did-fail-load', (_event, errorCode, errorDescription, validatedURL) => {
      logMain(
        'ERROR',
        'RENDERER',
        `页面加载失败 code=${errorCode} url=${validatedURL}: ${errorDescription}`
      );
    });

    win.webContents.on('render-process-gone', (_event, details) => {
      logMain('ERROR', 'RENDERER', '渲染进程异常退出 render-process-gone', details);
    });

    // Windows only: the session is about to end (shutdown, restart or log-off).
    win.on('query-session-end', (event) => {
      sessionEndingAt = Date.now();
      logMain('INFO', 'SESSION', '系统即将结束会话 query-session-end', { reasons: event.reasons });
    });
    win.on('session-end', (event) => {
      sessionEndingAt = Date.now();
      logMain('INFO', 'SESSION', '系统正在结束会话 session-end，停止自动重启', { reasons: event.reasons });
      kernelRestarter.stop();
    });

    win.on('close', () => {
      mainWindowCloseTracker.onClose(win);
    });

    win.on('closed', () => {
      mainWindowCloseTracker.onClosed(win);
      if (mainWindow === win) {
        mainWindow = null;
      }
    });

    if (options?.autoLoad !== false) {
      void win.loadURL(urlToLoad);
    }
    return win;
  } catch (err) {
    if (!win.isDestroyed()) {
      win.destroy();
    }
    throw err;
  }
}

function registerIpcHandlers(): void {
  const handle = mainWindowIpc(ipcMain, (event) => isMainWindowSender(event, mainWindow?.webContents, targetUrl));

  handle('desktop:kernel-session', '连接内核', () => kernelManager.getSessionToken());
  handle('desktop:kernel-notice', '读取后台服务的提示', () => {
    const notice = pendingKernelNotice;
    pendingKernelNotice = null;
    return notice;
  });
  // 只能触发“放弃后再试一次”；内核在运行或正在重启时什么也不做（见 KernelRestarter.retry）。
  handle('desktop:kernel-retry', '重新启动后台服务', () => requestKernelRetry('状态条'));
  handle('desktop:get-app-version', '读取应用版本', () => app.getVersion());

  handle('desktop:select-workspace', '选择项目文件夹', async () => {
    const owner = mainWindow && !mainWindow.isDestroyed() ? mainWindow : undefined;
    const result = owner
      ? await dialog.showOpenDialog(owner, {
          title: '选择项目文件夹（代码仓库或普通文件夹都可以）',
          buttonLabel: '打开项目',
          properties: ['openDirectory', 'createDirectory'],
        })
      : await dialog.showOpenDialog({
          title: '选择项目文件夹（代码仓库或普通文件夹都可以）',
          buttonLabel: '打开项目',
          properties: ['openDirectory', 'createDirectory'],
        });
    if (result.canceled || result.filePaths.length === 0) {
      return null;
    }
    return result.filePaths[0];
  });

  handle('desktop:open-external', '打开外部链接', async (rawUrl) => {
    if (isExternalWebUrl(rawUrl)) {
      await shell.openExternal(rawUrl);
    }
  });
}

// 单实例锁：重复打开直接激活已有主窗口
const gotLock = app.requestSingleInstanceLock();
if (!gotLock) {
  app.quit();
} else {
  app.on('second-instance', () => {
    if (mainWindow && !mainWindow.isDestroyed()) {
      if (mainWindow.isMinimized()) mainWindow.restore();
      mainWindow.focus();
    } else if (targetUrl && !isQuitting && !bootRunner.isRunning) {
      // 启动流程仍在进行（含失败框等待用户选择）时不另开窗口或旁路启动流程。
      mainWindow = createMainWindow(targetUrl);
    }
  });

  app.whenReady().then(() => bootRunner.start()).catch((err) => {
    void bootRunner.handleFatalFailure(err);
  });

  app.on('activate', () => {
    if (BrowserWindow.getAllWindows().length === 0 && targetUrl && !isQuitting && !bootRunner.isRunning) {
      mainWindow = createMainWindow(targetUrl);
    }
  });

  app.on('window-all-closed', () => {
    if (shouldQuitOnWindowAllClosed({ platform: process.platform, bootRunning: bootRunner.isRunning })) {
      app.quit();
    }
  });

  app.on('before-quit', (e) => {
    if (isQuitting) return;
    isQuitting = true;
    e.preventDefault();
    bootRunner.cancel();
    giveUpDialog?.abort();
    giveUpDialog = null;
    kernelRestarter.stop();
    void kernelManager.stop().finally(() => {
      app.exit(0);
    });
  });
}
