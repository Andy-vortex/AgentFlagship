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
import { KernelRestarter, type KernelRestartStatus } from './kernel-restart';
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
    return `后台服务意外停止，正在自动重新启动（第 ${status.attempt} 次，最多 ${status.maxAttempts} 次）。请稍候，暂时无法操作。`;
  }
  if (status.state === 'restarted') {
    return '后台服务已重新启动，界面已重新连接。停止时正在执行的任务已中断、不会自动重跑，可在会话里的“上次执行中断”卡片中核对；停止前已自动保存的输入还在，之后输入的内容可能没有保存。';
  }
  return '后台服务多次意外停止，已暂停自动重启。你可以点“重试”再启动一次；也可以打开日志目录，把 kernel.log 和 desktop-kernel.log 发给维护者；或退出后重新打开 AgentFlagship。';
}

const kernelRestarter = new KernelRestarter<KernelStartResult>({
  start: () => kernelManager.start({ preferredPort: kernelManager.getPort() }),
  stopStarted: () => kernelManager.stop(),
  onStatus: (status, result) => handleKernelStatus(status, result),
});
kernelManager.onUnexpectedExit = (reason) => {
  logMain('ERROR', 'KERNEL', `内核意外退出（${reason}），准备自动重启`);
  kernelRestarter.handleUnexpectedExit(reason);
};

function handleKernelStatus(status: KernelRestartStatus, result?: KernelStartResult): void {
  logMain(status.state === 'restarted' ? 'INFO' : 'WARN', 'KERNEL', `内核重启状态: ${status.state}`, status);
  const notice: KernelUserNotice = { state: status.state, message: kernelNoticeText(status) };
  if (status.state === 'restarted' && result) {
    // 新内核有新的会话凭据（端口尽量沿用原来的），重新加载页面让界面从 preload 取到新凭据。
    targetUrl = result.baseUrl;
    pendingKernelNotice = notice;
    if (mainWindow && !mainWindow.isDestroyed()) void mainWindow.loadURL(targetUrl);
    return;
  }
  if (mainWindow && !mainWindow.isDestroyed()) mainWindow.webContents.send('desktop:kernel-status', notice);
  if (status.state === 'gave-up') void askAfterGivingUp(notice.message);
}

async function askAfterGivingUp(message: string): Promise<void> {
  for (;;) {
    const options = {
      type: 'error' as const,
      title: 'AgentFlagship 后台服务已停止',
      message: '后台服务多次意外停止',
      detail: message,
      buttons: ['重试', '打开日志目录', '退出 AgentFlagship', '稍后'],
      defaultId: 0,
      cancelId: 3,
      noLink: true,
    };
    const owner = mainWindow && !mainWindow.isDestroyed() ? mainWindow : undefined;
    const { response } = owner ? await dialog.showMessageBox(owner, options) : await dialog.showMessageBox(options);
    if (isQuitting) return;
    if (response === 0) {
      kernelRestarter.retry();
      return;
    }
    if (response === 2) {
      app.quit();
      return;
    }
    if (response !== 1) return;
    const logDir = getDesktopLogDir();
    fs.mkdirSync(logDir, { recursive: true });
    await shell.openPath(logDir);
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

function createMainWindow(urlToLoad: string): BrowserWindow {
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

  win.once('ready-to-show', () => {
    if (!win.isDestroyed()) {
      win.show();
    }
  });

  // 外部链接交由系统默认浏览器打开，避免劫持当前桌面主窗体
  // Keep preload privileges confined to the bundled top-level document, and keep the sandboxed
  // preview frame on its host page (web-guards.ts).
  guardNavigation(win.webContents, () => targetUrl);
  win.webContents.setWindowOpenHandler(({ url }) => {
    if (/^https?:\/\//i.test(url)) {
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

  win.on('closed', () => {
    if (mainWindow === win) {
      mainWindow = null;
    }
  });

  void win.loadURL(urlToLoad);
  return win;
}

function registerIpcHandlers(): void {
  ipcMain.handle('desktop:kernel-session', event => {
    const sender = mainWindow?.webContents;
    if (!sender || sender.isDestroyed() || event.sender !== sender ||
        event.senderFrame !== sender.mainFrame || event.senderFrame.url !== targetUrl + '/') {
      throw new Error('仅允许主窗口连接内核');
    }
    return kernelManager.getSessionToken();
  });
  ipcMain.handle('desktop:kernel-notice', event => {
    const sender = mainWindow?.webContents;
    if (!sender || sender.isDestroyed() || event.sender !== sender) return null;
    const notice = pendingKernelNotice;
    pendingKernelNotice = null;
    return notice;
  });
  ipcMain.handle('desktop:get-app-version', () => app.getVersion());

  ipcMain.handle('desktop:select-workspace', async () => {
    const owner = mainWindow && !mainWindow.isDestroyed() ? mainWindow : undefined;
    const result = owner
      ? await dialog.showOpenDialog(owner, {
          title: '选择本地代码仓库或工作目录',
          buttonLabel: '打开工作区',
          properties: ['openDirectory', 'createDirectory'],
        })
      : await dialog.showOpenDialog({
          title: '选择本地代码仓库或工作目录',
          buttonLabel: '打开工作区',
          properties: ['openDirectory', 'createDirectory'],
        });
    if (result.canceled || result.filePaths.length === 0) {
      return null;
    }
    return result.filePaths[0];
  });

  ipcMain.handle('desktop:open-external', async (_event, rawUrl: string) => {
    if (typeof rawUrl === 'string' && /^https?:\/\//i.test(rawUrl)) {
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
    } else if (targetUrl) {
      mainWindow = createMainWindow(targetUrl);
    }
  });

  app.whenReady().then(async () => {
    // Camera, microphone, notifications, location and the rest are refused unless web-guards.ts lists them.
    guardPermissions(session.defaultSession, () => targetUrl);
    registerIpcHandlers();
    buildApplicationMenu();

    try {
      const kernel = await kernelManager.start({ preferredPort: 3001 });
      targetUrl = kernel.baseUrl;
      logMain('INFO', 'BOOT', `AgentFlagship 主窗口加载地址: ${targetUrl}`, {
        packaged: app.isPackaged,
        managedKernel: kernel.managed,
      });
      mainWindow = createMainWindow(targetUrl);
    } catch (err) {
      logMain('ERROR', 'BOOT', 'AgentFlagship 启动失败', err);
      const msg = err instanceof Error ? err.message : String(err);
      dialog.showErrorBox('AgentFlagship 启动失败', `无法启动本地调度内核：\n\n${msg}`);
      app.quit();
    }
  }).catch(err => {
    logMain('ERROR', 'BOOT', '桌面初始化异常', err);
    app.quit();
  });

  app.on('activate', () => {
    if (BrowserWindow.getAllWindows().length === 0 && targetUrl && !isQuitting) {
      mainWindow = createMainWindow(targetUrl);
    }
  });

  app.on('window-all-closed', () => {
    if (process.platform !== 'darwin') {
      app.quit();
    }
  });

  app.on('before-quit', (e) => {
    if (isQuitting) return;
    isQuitting = true;
    e.preventDefault();
    kernelRestarter.stop();
    void kernelManager.stop().finally(() => {
      app.exit(0);
    });
  });
}
