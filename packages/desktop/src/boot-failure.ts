/**
 * 桌面端首次启动内核失败时的异步恢复流程，以及内核恢复弹框的共享构造逻辑。
 * 不依赖 Electron，全部外部能力由调用方注入，便于在无桌面环境下做单元测试。
 */

import { isKernelAlreadyRunningError } from './kernel-launch.ts';
import type { DesktopLogLevel } from './logger';

export type KernelRecoveryAction = 'retry' | 'open-logs' | 'quit' | 'later';

export interface KernelRecoveryDialogOptions {
  type: 'error';
  title: string;
  message: string;
  detail: string;
  buttons: string[];
  defaultId: number;
  cancelId: number;
  noLink: true;
  signal?: AbortSignal;
}

export interface KernelRecoveryDialogSpec {
  options: KernelRecoveryDialogOptions;
  actions: readonly KernelRecoveryAction[];
}

export interface BuildKernelRecoveryDialogParams {
  title: string;
  message: string;
  detail: string;
  allowRetry?: boolean;
  retryLabel?: string;
  quitLabel?: string;
  allowLater?: boolean;
  signal?: AbortSignal;
}

export interface BootFailureStage {
  /** 对话框标题（省略时使用 BOOT_FAILURE_DIALOG_TITLE） */
  dialogTitle?: string;
  /** 框正文里写的步骤名（人话，不写函数名） */
  stepLabel: string;
  /** 框主提示（人话） */
  message: string;
  /** 框正文首行说明 */
  summary: string;
  /** 框正文里原因那一行的前缀（省略时默认“失败原因”） */
  reasonLabel?: string;
  /** 这一步重做是否有意义（决定是否显示“再试一次”按钮） */
  allowRetry: boolean;
}

export interface BootSetupStep extends BootFailureStage {
  /** 步骤标识（用于日志与测试） */
  id: string;
  /** 执行该一次性初始化步骤 */
  run: () => Promise<void> | void;
}

export interface WindowAllClosedContext {
  platform: string;
  bootRunning: boolean;
}

export interface WindowCloseContext {
  /** 窗口是否已经显示过（ready-to-show 并 show() 后才为 true；隐藏窗口用户关不到） */
  shown: boolean;
  /** 是否来自 BrowserWindow 的 close 事件（用户/系统请求关闭才会发；destroy() 只发 closed 不发 close） */
  fromCloseEvent: boolean;
}

/**
 * 判断一次窗口消失是否属于“用户自己关窗”：
 * 只有已经显示过的窗口收到 close 事件才算用户关窗；
 * 隐藏窗口用户关不到，destroy() 也不发 close 事件，均不算用户关窗。
 */
export function isUserInitiatedWindowClose(ctx: WindowCloseContext): boolean {
  return ctx.fromCloseEvent && ctx.shown;
}

/**
 * 跟踪启动阶段主窗口的显示与用户关窗状态（不依赖 Electron）：
 * - trackWindow(win)：绑定新主窗口，重置显示与用户关窗标记；
 * - markShown(win)：ready-to-show 显示主窗口后记为已显示；
 * - onClose(win)：BrowserWindow 的 close 事件回调，仅已显示窗口才记为用户关窗并通知订阅者；
 * - onClosed(win)：BrowserWindow 的 closed 事件回调（destroy() 只走这里，不记为用户关窗）。
 */
export class BootWindowCloseTracker {
  private currentWindow: unknown = null;
  private shown = false;
  private userClosed = false;
  private readonly listeners = new Set<() => void>();

  get isShown(): boolean {
    return this.shown;
  }

  get isUserClosed(): boolean {
    return this.userClosed;
  }

  trackWindow(win: unknown): void {
    this.currentWindow = win;
    this.shown = false;
    this.userClosed = false;
  }

  markShown(win: unknown): void {
    if (win !== this.currentWindow) return;
    this.shown = true;
  }

  onClose(win: unknown): boolean {
    if (win !== this.currentWindow) return false;
    if (!isUserInitiatedWindowClose({ shown: this.shown, fromCloseEvent: true })) {
      return false;
    }
    if (!this.userClosed) {
      this.userClosed = true;
      for (const listener of [...this.listeners]) {
        listener();
      }
    }
    return true;
  }

  onClosed(win: unknown): void {
    if (win !== this.currentWindow) return;
    this.currentWindow = null;
    this.shown = false;
  }

  subscribeUserClose(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }
}

/**
 * 决定 Electron 收到 window-all-closed 事件时要不要退出应用：
 * - 启动流程还在进行中（含失败恢复框开着等用户选择）时绝不退出；
 * - 启动流程结束后保持既有平台规则：非 macOS 退出，macOS 不退。
 */
export function shouldQuitOnWindowAllClosed(ctx: WindowAllClosedContext): boolean {
  if (ctx.bootRunning) return false;
  return ctx.platform !== 'darwin';
}

export const BOOT_FAILURE_DIALOG_TITLE = 'AgentFlagship 启动失败';
export const BOOT_FAILURE_DIALOG_MESSAGE = '无法启动本地调度内核';
export const BOOT_FAILURE_RETRY_LABEL = '再试一次';
export const BOOT_FAILURE_OPEN_LOGS_LABEL = '打开日志目录';
export const BOOT_FAILURE_QUIT_LABEL = '退出';
export const MAX_BOOT_FAILURE_REASON_LENGTH = 400;

export const APP_READY_STAGE: BootFailureStage = {
  stepLabel: '初始化桌面环境',
  message: '桌面环境初始化失败',
  summary: '桌面端未能完成就绪初始化，暂时无法继续启动。',
  allowRetry: false,
};

export const START_KERNEL_STAGE: BootFailureStage = {
  stepLabel: '启动本地调度内核',
  message: BOOT_FAILURE_DIALOG_MESSAGE,
  summary: '本地调度内核未能启动，界面暂时无法打开。',
  allowRetry: true,
};

export const ALREADY_RUNNING_DIALOG_TITLE = 'AgentFlagship 未能启动';
export const ALREADY_RUNNING_DIALOG_MESSAGE = '这个数据目录已经有一个 AgentFlagship 内核在运行';
export const OWN_PREVIOUS_EXITING_DIALOG_MESSAGE = '上一次的后台服务还没有完全退出';

export const ALREADY_RUNNING_STAGE: BootFailureStage = {
  dialogTitle: ALREADY_RUNNING_DIALOG_TITLE,
  stepLabel: '启动本地调度内核',
  message: ALREADY_RUNNING_DIALOG_MESSAGE,
  summary: '这个数据目录已经有一个 AgentFlagship 内核在运行，所以这次没有启动。\n请先关掉另一个 AgentFlagship 之后点“再试一次”，或者点“退出”。',
  reasonLabel: '内核说明',
  allowRetry: true,
};

export const OWN_PREVIOUS_EXITING_STAGE: BootFailureStage = {
  dialogTitle: ALREADY_RUNNING_DIALOG_TITLE,
  stepLabel: '启动本地调度内核',
  message: OWN_PREVIOUS_EXITING_DIALOG_MESSAGE,
  summary: '上一次的后台服务还没有完全退出，所以这次没有启动。\n请稍等片刻后点“再试一次”，或者点“退出”。',
  reasonLabel: '内核说明',
  allowRetry: true,
};

export const CREATE_WINDOW_STAGE: BootFailureStage = {
  stepLabel: '打开主窗口',
  message: '无法打开主窗口',
  summary: '本地调度内核已启动，但未能打开主窗口。',
  allowRetry: true,
};

export const LOAD_PAGE_STAGE: BootFailureStage = {
  stepLabel: '加载主页面',
  message: '无法加载主页面',
  summary: '主窗口已打开，但未能加载应用界面。',
  allowRetry: true,
};

/**
 * 统一构造“启动失败 / 后台服务已停止”恢复弹框的参数。
 * 按钮顺序固定为：[重试（仅 allowRetry !== false 时）] / 打开日志目录 / 退出（可选：稍后）；
 * 默认项为第一个按钮（0），取消项（Esc / 关闭按钮）在无“稍后”时为退出，有“稍后”时为稍后。
 */
export function buildKernelRecoveryDialog(params: BuildKernelRecoveryDialogParams): KernelRecoveryDialogSpec {
  const buttons: string[] = [];
  const actions: KernelRecoveryAction[] = [];
  if (params.allowRetry !== false) {
    buttons.push(params.retryLabel ?? BOOT_FAILURE_RETRY_LABEL);
    actions.push('retry');
  }
  buttons.push(BOOT_FAILURE_OPEN_LOGS_LABEL, params.quitLabel ?? BOOT_FAILURE_QUIT_LABEL);
  actions.push('open-logs', 'quit');
  if (params.allowLater) {
    buttons.push('稍后');
    actions.push('later');
  }
  const cancelId = buttons.length - 1;
  const options: KernelRecoveryDialogOptions = {
    type: 'error',
    title: params.title,
    message: params.message,
    detail: params.detail,
    buttons,
    defaultId: 0,
    cancelId,
    noLink: true,
    ...(params.signal ? { signal: params.signal } : {}),
  };
  return { options, actions };
}

/** 把对话框返回的按钮索引映射成动作；越界时按 cancelId 处理。 */
export function resolveKernelRecoveryAction(
  response: number,
  actions: readonly KernelRecoveryAction[],
  cancelId: number,
): KernelRecoveryAction {
  if (Number.isInteger(response) && response >= 0 && response < actions.length) {
    return actions[response];
  }
  return actions[cancelId] ?? 'quit';
}

export function formatErrorReason(err: unknown, maxLength = MAX_BOOT_FAILURE_REASON_LENGTH): string {
  let text = '';
  if (err instanceof Error) {
    text = err.message.trim();
  }
  if (!text) {
    text = String(err ?? '').trim();
  }
  if (!text) return '未知错误';
  if (maxLength > 1 && text.length > maxLength) {
    return `${text.slice(0, maxLength - 1).trimEnd()}…`;
  }
  return text;
}

export function formatBootFailureDetail(
  reason: string,
  logDir: string,
  openLogError?: string | null,
  stage: Pick<BootFailureStage, 'stepLabel' | 'summary' | 'reasonLabel'> = START_KERNEL_STAGE,
): string {
  const lines = [
    stage.summary,
    `失败步骤：${stage.stepLabel}`,
  ];
  if (reason) {
    lines.push('', `${stage.reasonLabel ?? '失败原因'}：${reason}`);
  }
  lines.push(
    '',
    `运行日志目录：${logDir}`,
    '可查看其中的 desktop-main.log、desktop-kernel.log 或 kernel.log。',
  );
  if (openLogError) {
    lines.push('', `打开日志目录失败：${openLogError}（请手动前往上述目录查看日志）。`);
  }
  return lines.join('\n');
}

export interface KernelBootRunnerDeps<T> {
  /** 运行平台（默认取 process.platform），用于加载中用户关窗时与 window-all-closed 走同一退出判断 */
  platform?: string;
  /** 主窗口显示与用户关窗跟踪器（不依赖 Electron） */
  windowCloseTracker?: BootWindowCloseTracker;
  /** 起内核前的一次性初始化步骤（如权限守卫、注册 IPC、建菜单），按顺序执行 */
  setupSteps?: readonly BootSetupStep[];
  /** 启动本地调度内核 */
  startKernel: () => Promise<T>;
  /** 内核启动成功后打开主窗口（第一次成功和重试成功走同一段） */
  onStarted: (result: T) => Promise<void> | void;
  /** 主窗口建好后加载初始页面（可选；失败重试只重新加载页面，不重起内核） */
  loadMainWindow?: (result: T) => Promise<void> | void;
  /** 启动进行中应用开始退出、或内核已起但后续步骤失败后退出时，用于停掉已起好的内核 */
  stopStarted?: (result: T) => Promise<void> | void;
  /** 异步弹出恢复对话框，等待用户选择 */
  showDialog: (options: KernelRecoveryDialogOptions) => Promise<{ response: number }>;
  /** 返回桌面端运行日志目录 */
  getLogDir: () => string;
  /** 确保目录存在并在系统文件管理器中打开；返回非空字符串或抛错均视为失败 */
  openLogDir: (dir: string) => Promise<string | void> | string | void;
  /** 退出应用 */
  quit: () => void;
  /** 当前应用是否正在退出 */
  isQuitting: () => boolean;
  /** 写桌面端日志 */
  log: (level: DesktopLogLevel, scope: string, message: string, detail?: unknown) => void;
}

type FailurePromptOutcome = 'retry' | 'quit' | 'aborted' | 'user-closed';

type Stage4LoadOutcome =
  | { kind: 'loaded' }
  | { kind: 'user-closed' }
  | { kind: 'failed'; error: unknown };

/**
 * 协调桌面端全链路启动与失败恢复循环：
 * - 同一时间最多只有一个启动/弹框流程在跑，并发调用复用同一个 Promise；
 * - 全程异步，不阻塞主线程；
 * - 任何一步失败都通过同一套恢复框告知“哪一步、为什么、日志在哪”，仅在重做有意义时提供重试；
 * - 应用开始退出或用户选择退出时立即中止等待，并停掉已启动的内核；
 * - 用户自己关掉已显示主窗口时不当成加载失败，加载中立刻结束等待并按平台决定退出或留在程序坞，失败框开着时关框并退出。
 */
export class KernelBootRunner<T> {
  private readonly deps: KernelBootRunnerDeps<T>;
  private activeRun: Promise<T | null> | null = null;
  private fatalHandlingCount = 0;
  private dialogController: AbortController | null = null;
  private userClosedDuringBoot = false;
  private resolveUserCloseWaiter: (() => void) | null = null;

  constructor(deps: KernelBootRunnerDeps<T>) {
    this.deps = deps;
    deps.windowCloseTracker?.subscribeUserClose(() => {
      this.notifyUserClosedWindow();
    });
  }

  /** 启动流程是否仍在进行中（含等待用户操作失败对话框）。 */
  get isRunning(): boolean {
    return this.activeRun !== null || this.fatalHandlingCount > 0;
  }

  /** 启动桌面端；若已有流程在运行，直接返回该次运行结果，不会重复启动或弹出第二个框。 */
  start(): Promise<T | null> {
    if (this.activeRun) return this.activeRun;
    const run = this.runLoop().finally(() => {
      if (this.activeRun === run) {
        this.activeRun = null;
      }
    });
    this.activeRun = run;
    return run;
  }

  /** 应用开始退出时调用，中止当前打开的失败对话框。 */
  cancel(): void {
    this.dialogController?.abort();
    this.dialogController = null;
  }

  /**
   * 通知启动流程：用户主动关掉了已经显示的主窗口。
   * - 若正在第 4 阶段等待 loadMainWindow，立刻结束等待，不依赖 loadURL 落定；
   * - 若失败框正开着，立刻中止失败框，按用户退出处理；
   * - 若启动流程已经结束（!isRunning），不干涉后续正常关窗逻辑。
   */
  notifyUserClosedWindow(): void {
    if (!this.isRunning) return;
    this.userClosedDuringBoot = true;
    const resolve = this.resolveUserCloseWaiter;
    this.resolveUserCloseWaiter = null;
    resolve?.();
    if (this.dialogController) {
      this.dialogController.abort();
      this.dialogController = null;
    }
  }

  /**
   * 处理无法在 start() 内部捕获的致命启动异常（如 app.whenReady() 本身拒绝）。
   * 复用同一套恢复弹框（不提供重试）与退出收尾，不许吞成记日志后悄悄退出。
   */
  async handleFatalFailure(err: unknown, stage: BootFailureStage = APP_READY_STAGE): Promise<void> {
    this.deps.log('ERROR', 'BOOT', `${stage.stepLabel}失败`, err);
    if (this.deps.isQuitting()) return;
    this.fatalHandlingCount += 1;
    try {
      const reason = formatErrorReason(err);
      const outcome = await this.askUserAfterFailure(reason, { ...stage, allowRetry: false });
      if (outcome === 'quit' || outcome === 'user-closed' || !this.deps.isQuitting()) {
        this.deps.quit();
      }
    } finally {
      this.fatalHandlingCount -= 1;
    }
  }

  private async safeStopStarted(started: T): Promise<void> {
    try {
      await this.deps.stopStarted?.(started);
    } catch (stopErr) {
      this.deps.log('ERROR', 'BOOT', '停止已启动内核失败', stopErr);
    }
  }

  private async awaitLoadMainWindow(started: T): Promise<Stage4LoadOutcome> {
    const loadFn = this.deps.loadMainWindow;
    if (!loadFn) return { kind: 'loaded' };

    let loadPromise: Promise<void>;
    try {
      loadPromise = Promise.resolve(loadFn(started));
    } catch (err) {
      if (this.userClosedDuringBoot) {
        return { kind: 'user-closed' };
      }
      return { kind: 'failed', error: err };
    }

    if (this.userClosedDuringBoot) {
      void loadPromise.catch(() => {});
      return { kind: 'user-closed' };
    }

    // 接住 loadURL 迟来的拒绝，避免用户关窗提前结束等待后出现 unhandledRejection。
    const settledLoad: Promise<Stage4LoadOutcome> = loadPromise.then(
      () => ({ kind: 'loaded' as const }),
      (error: unknown) => ({ kind: 'failed' as const, error }),
    );

    const userClosePromise = new Promise<Stage4LoadOutcome>((resolve) => {
      this.resolveUserCloseWaiter = () => resolve({ kind: 'user-closed' });
    });

    try {
      const outcome = await Promise.race([settledLoad, userClosePromise]);
      if (outcome.kind === 'user-closed' || this.userClosedDuringBoot) {
        return { kind: 'user-closed' };
      }
      return outcome;
    } finally {
      this.resolveUserCloseWaiter = null;
    }
  }

  private async finishAfterUserClosedWindowDuringLoad(started: T): Promise<T | null> {
    const platform = this.deps.platform ?? process.platform;
    // 用户在加载中自己关窗不是失败：不弹框，和“启动结束后关窗”走同一个 shouldQuitOnWindowAllClosed 判断。
    if (shouldQuitOnWindowAllClosed({ platform, bootRunning: false })) {
      if (!this.deps.isQuitting()) {
        this.deps.quit();
      }
      await this.safeStopStarted(started);
      return null;
    }
    // macOS：不退出，以成功结束启动流程（内核留着，isRunning 归 false，之后 activate 可按 targetUrl 重建窗口）。
    return started;
  }

  private async runLoop(): Promise<T | null> {
    this.userClosedDuringBoot = false;
    this.resolveUserCloseWaiter = null;

    // 阶段 1：起内核前的一次性初始化步骤（权限守卫 → 注册 IPC → 建菜单）
    for (const step of this.deps.setupSteps ?? []) {
      for (;;) {
        if (this.deps.isQuitting()) return null;
        try {
          await step.run();
          break;
        } catch (err) {
          this.deps.log('ERROR', 'BOOT', `${step.stepLabel}失败`, err);
          if (this.deps.isQuitting()) return null;
          const reason = formatErrorReason(err);
          const outcome = await this.askUserAfterFailure(reason, step);
          if (outcome === 'retry') continue;
          if (outcome === 'quit' || outcome === 'user-closed' || !this.deps.isQuitting()) this.deps.quit();
          return null;
        }
      }
    }

    // 阶段 2：启动本地调度内核
    let started: T;
    for (;;) {
      if (this.deps.isQuitting()) return null;
      try {
        started = await this.deps.startKernel();
        break;
      } catch (err) {
        if (isKernelAlreadyRunningError(err)) {
          const ownExiting = err.ownPreviousStillExiting;
          this.deps.log(
            'WARN',
            'BOOT',
            ownExiting
              ? '上一次的后台服务还没有完全退出，本次未启动'
              : '数据目录已有另一个 AgentFlagship 内核在运行，本次未启动',
            err,
          );
          if (this.deps.isQuitting()) return null;
          const kernelText = err.kernelMessage ? formatErrorReason(err.kernelMessage) : '';
          const stage = ownExiting ? OWN_PREVIOUS_EXITING_STAGE : ALREADY_RUNNING_STAGE;
          const outcome = await this.askUserAfterFailure(kernelText, stage);
          if (outcome === 'retry') continue;
          if (outcome === 'quit' || outcome === 'user-closed' || !this.deps.isQuitting()) this.deps.quit();
          return null;
        }
        this.deps.log('ERROR', 'BOOT', 'AgentFlagship 启动失败', err);
        if (this.deps.isQuitting()) return null;
        const reason = formatErrorReason(err);
        const outcome = await this.askUserAfterFailure(reason, START_KERNEL_STAGE);
        if (outcome === 'retry') continue;
        if (outcome === 'quit' || outcome === 'user-closed' || !this.deps.isQuitting()) this.deps.quit();
        return null;
      }
    }

    if (this.deps.isQuitting()) {
      await this.safeStopStarted(started);
      return null;
    }

    // 阶段 3：打开主窗口（重试只再建一次窗口，不重起内核）
    for (;;) {
      if (this.deps.isQuitting()) {
        await this.safeStopStarted(started);
        return null;
      }
      try {
        await this.deps.onStarted(started);
        break;
      } catch (err) {
        this.deps.log('ERROR', 'BOOT', '打开主窗口失败', err);
        if (this.deps.isQuitting()) {
          await this.safeStopStarted(started);
          return null;
        }
        const reason = formatErrorReason(err);
        const outcome = await this.askUserAfterFailure(reason, CREATE_WINDOW_STAGE);
        if (outcome === 'retry') {
          this.userClosedDuringBoot = false;
          continue;
        }
        await this.safeStopStarted(started);
        if (outcome === 'quit' || outcome === 'user-closed' || !this.deps.isQuitting()) this.deps.quit();
        return null;
      }
    }

    if (this.deps.isQuitting()) {
      await this.safeStopStarted(started);
      return null;
    }

    // 阶段 4：加载主页面（重试只重新加载页面，不重起内核；用户关窗则不弹框、立刻结束等待）
    if (this.deps.loadMainWindow) {
      for (;;) {
        if (this.deps.isQuitting()) {
          await this.safeStopStarted(started);
          return null;
        }
        if (this.userClosedDuringBoot) {
          return await this.finishAfterUserClosedWindowDuringLoad(started);
        }
        const loadOutcome = await this.awaitLoadMainWindow(started);
        if (loadOutcome.kind === 'loaded') {
          break;
        }
        if (loadOutcome.kind === 'user-closed') {
          return await this.finishAfterUserClosedWindowDuringLoad(started);
        }
        const err = loadOutcome.error;
        this.deps.log('ERROR', 'BOOT', '加载主页面失败', err);
        if (this.deps.isQuitting()) {
          await this.safeStopStarted(started);
          return null;
        }
        if (this.userClosedDuringBoot) {
          return await this.finishAfterUserClosedWindowDuringLoad(started);
        }
        const reason = formatErrorReason(err);
        const outcome = await this.askUserAfterFailure(reason, LOAD_PAGE_STAGE);
        if (outcome === 'retry') {
          this.userClosedDuringBoot = false;
          continue;
        }
        await this.safeStopStarted(started);
        if (outcome === 'quit' || outcome === 'user-closed' || !this.deps.isQuitting()) this.deps.quit();
        return null;
      }
    }

    if (this.deps.isQuitting()) {
      await this.safeStopStarted(started);
      return null;
    }

    return started;
  }

  private async askUserAfterFailure(reason: string, stage: BootFailureStage): Promise<FailurePromptOutcome> {
    let openLogError: string | null = null;

    for (;;) {
      if (this.deps.isQuitting()) return 'aborted';
      if (this.userClosedDuringBoot) return 'user-closed';

      const logDir = this.deps.getLogDir();
      const detail = formatBootFailureDetail(reason, logDir, openLogError, stage);
      const controller = new AbortController();
      this.dialogController = controller;
      const { options, actions } = buildKernelRecoveryDialog({
        title: stage.dialogTitle ?? BOOT_FAILURE_DIALOG_TITLE,
        message: stage.message,
        detail,
        allowRetry: stage.allowRetry,
        retryLabel: BOOT_FAILURE_RETRY_LABEL,
        quitLabel: BOOT_FAILURE_QUIT_LABEL,
        allowLater: false,
        signal: controller.signal,
      });

      let response: number;
      try {
        const dialogPromise = Promise.resolve(this.deps.showDialog(options));
        const settledDialog = dialogPromise.then(
          (res) => ({ kind: 'responded' as const, response: res.response }),
          (error: unknown) => ({ kind: 'error' as const, error }),
        );
        const abortPromise = new Promise<{ kind: 'aborted' }>((resolve) => {
          if (controller.signal.aborted) {
            resolve({ kind: 'aborted' });
            return;
          }
          controller.signal.addEventListener('abort', () => resolve({ kind: 'aborted' }), { once: true });
        });
        const raceResult = await Promise.race([settledDialog, abortPromise]);
        if (raceResult.kind === 'aborted') {
          return this.userClosedDuringBoot ? 'user-closed' : 'aborted';
        }
        if (raceResult.kind === 'error') {
          if (this.deps.isQuitting() || controller.signal.aborted) {
            return this.userClosedDuringBoot ? 'user-closed' : 'aborted';
          }
          this.deps.log('ERROR', 'BOOT', '显示启动失败对话框异常', raceResult.error);
          return 'quit';
        }
        response = raceResult.response;
      } finally {
        if (this.dialogController === controller) {
          this.dialogController = null;
        }
      }

      if (this.deps.isQuitting() || controller.signal.aborted) {
        return this.userClosedDuringBoot ? 'user-closed' : 'aborted';
      }

      const action = resolveKernelRecoveryAction(response, actions, options.cancelId);
      if (action === 'retry') {
        return 'retry';
      }
      if (action === 'open-logs') {
        openLogError = await this.tryOpenLogDir(logDir);
        continue;
      }

      return 'quit';
    }
  }

  private async tryOpenLogDir(logDir: string): Promise<string | null> {
    try {
      const result = await this.deps.openLogDir(logDir);
      if (typeof result === 'string' && result.trim().length > 0) {
        const msg = result.trim();
        this.deps.log('ERROR', 'BOOT', `打开日志目录失败: ${logDir}`, msg);
        return msg;
      }
      return null;
    } catch (err) {
      const msg = formatErrorReason(err);
      this.deps.log('ERROR', 'BOOT', `打开日志目录失败: ${logDir}`, err);
      return msg;
    }
  }
}
