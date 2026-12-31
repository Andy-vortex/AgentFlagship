/**
 * 桌面端首次启动内核失败时的异步恢复流程，以及内核恢复弹框的共享构造逻辑。
 * 不依赖 Electron，全部外部能力由调用方注入，便于在无桌面环境下做单元测试。
 */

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
  retryLabel?: string;
  quitLabel?: string;
  allowLater?: boolean;
  signal?: AbortSignal;
}

export const BOOT_FAILURE_DIALOG_TITLE = 'AgentFlagship 启动失败';
export const BOOT_FAILURE_DIALOG_MESSAGE = '无法启动本地调度内核';
export const BOOT_FAILURE_RETRY_LABEL = '再试一次';
export const BOOT_FAILURE_OPEN_LOGS_LABEL = '打开日志目录';
export const BOOT_FAILURE_QUIT_LABEL = '退出';

/**
 * 统一构造“内核启动失败 / 后台服务已停止”恢复弹框的参数。
 * 按钮顺序固定为：重试 / 打开日志目录 / 退出（可选：稍后）；
 * 默认项为重试（0），取消项（Esc / 关闭按钮）在无“稍后”时为退出，有“稍后”时为稍后。
 */
export function buildKernelRecoveryDialog(params: BuildKernelRecoveryDialogParams): KernelRecoveryDialogSpec {
  const buttons = [
    params.retryLabel ?? BOOT_FAILURE_RETRY_LABEL,
    BOOT_FAILURE_OPEN_LOGS_LABEL,
    params.quitLabel ?? BOOT_FAILURE_QUIT_LABEL,
  ];
  const actions: KernelRecoveryAction[] = ['retry', 'open-logs', 'quit'];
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

export function formatErrorReason(err: unknown): string {
  if (err instanceof Error) {
    const msg = err.message.trim();
    if (msg) return msg;
  }
  const text = String(err ?? '').trim();
  return text || '未知错误';
}

export function formatBootFailureDetail(reason: string, logDir: string, openLogError?: string | null): string {
  const lines = [
    '本地调度内核未能启动，界面暂时无法打开。',
    '',
    `失败原因：${reason}`,
    '',
    `运行日志目录：${logDir}`,
    '可查看其中的 desktop-main.log、desktop-kernel.log 或 kernel.log。',
  ];
  if (openLogError) {
    lines.push('', `打开日志目录失败：${openLogError}（请手动前往上述目录查看日志）。`);
  }
  return lines.join('\n');
}

export interface KernelBootRunnerDeps<T> {
  /** 启动本地调度内核 */
  startKernel: () => Promise<T>;
  /** 内核启动成功后打开主窗口（第一次成功和重试成功走同一段） */
  onStarted: (result: T) => Promise<void> | void;
  /** 启动进行中应用开始退出时，用于停掉刚起好的内核 */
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

/**
 * 协调首次启动内核与失败恢复循环：
 * - 同一时间最多只有一个启动/弹框流程在跑，并发调用复用同一个 Promise；
 * - 全程异步，不阻塞主线程；
 * - 应用开始退出时立即中止等待，不再弹框、不再重试。
 */
export class KernelBootRunner<T> {
  private readonly deps: KernelBootRunnerDeps<T>;
  private activeRun: Promise<T | null> | null = null;
  private dialogController: AbortController | null = null;

  constructor(deps: KernelBootRunnerDeps<T>) {
    this.deps = deps;
  }

  /** 启动内核；若已有流程在运行，直接返回该次运行结果，不会重复启动或弹出第二个框。 */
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

  private async runLoop(): Promise<T | null> {
    for (;;) {
      if (this.deps.isQuitting()) return null;

      let started: T;
      try {
        started = await this.deps.startKernel();
      } catch (err) {
        this.deps.log('ERROR', 'BOOT', 'AgentFlagship 启动失败', err);
        if (this.deps.isQuitting()) return null;
        const reason = formatErrorReason(err);
        const shouldRetry = await this.askUserAfterFailure(reason);
        if (!shouldRetry) return null;
        continue;
      }

      if (this.deps.isQuitting()) {
        await this.deps.stopStarted?.(started);
        return null;
      }

      await this.deps.onStarted(started);
      return started;
    }
  }

  private async askUserAfterFailure(reason: string): Promise<boolean> {
    let openLogError: string | null = null;

    for (;;) {
      if (this.deps.isQuitting()) return false;

      const logDir = this.deps.getLogDir();
      const detail = formatBootFailureDetail(reason, logDir, openLogError);
      const controller = new AbortController();
      this.dialogController = controller;
      const { options, actions } = buildKernelRecoveryDialog({
        title: BOOT_FAILURE_DIALOG_TITLE,
        message: BOOT_FAILURE_DIALOG_MESSAGE,
        detail,
        retryLabel: BOOT_FAILURE_RETRY_LABEL,
        quitLabel: BOOT_FAILURE_QUIT_LABEL,
        allowLater: false,
        signal: controller.signal,
      });

      let response: number;
      try {
        const res = await this.deps.showDialog(options);
        response = res.response;
      } catch (err) {
        if (this.deps.isQuitting() || controller.signal.aborted) return false;
        this.deps.log('ERROR', 'BOOT', '显示启动失败对话框异常', err);
        this.deps.quit();
        return false;
      } finally {
        if (this.dialogController === controller) {
          this.dialogController = null;
        }
      }

      if (this.deps.isQuitting() || controller.signal.aborted) return false;

      const action = resolveKernelRecoveryAction(response, actions, options.cancelId);
      if (action === 'retry') {
        return true;
      }
      if (action === 'open-logs') {
        openLogError = await this.tryOpenLogDir(logDir);
        continue;
      }

      this.deps.quit();
      return false;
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
