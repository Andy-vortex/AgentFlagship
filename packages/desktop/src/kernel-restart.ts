/**
 * 内核意外退出后的自动重启策略。只依赖「启动一次内核」这一个回调，
 * 不关心内核是 Node 子进程还是其他可执行文件，也不使用 Electron。
 */
import { isKernelAlreadyRunningError } from './kernel-launch.ts';

export interface RestartPolicy {
  /** 第 n 次重启前的等待时间；超出部分沿用最后一项 */
  delaysMs: readonly number[];
  /** 时间窗内最多尝试的次数，超过后放弃并交给用户 */
  maxAttempts: number;
  windowMs: number;
}

// 1s/3s/10s：单次偶发崩溃几乎无感；启动即崩溃的情况约半分钟内放弃，不会无限循环。
// 5 分钟窗口：隔很久才出现的一次崩溃不会被之前的记录拖累。
export const DEFAULT_RESTART_POLICY: RestartPolicy = {
  delaysMs: [1000, 3000, 10_000],
  maxAttempts: 3,
  windowMs: 5 * 60_000,
};

export type KernelRestartStatus =
  | { state: 'restarting'; attempt: number; maxAttempts: number; delayMs: number; reason: string }
  | { state: 'restarted'; attempt: number }
  | {
      state: 'gave-up';
      attempts: number;
      reason: string;
      cause?: 'already-running' | 'own-previous-exiting';
      kernelMessage?: string | null;
    };

export interface KernelRestarterOptions<T> {
  start: () => Promise<T>;
  /** 启动进行中用户已主动退出时，用来停掉刚启动的内核 */
  stopStarted?: (result: T) => Promise<void> | void;
  onStatus: (status: KernelRestartStatus, result?: T) => void;
  policy?: RestartPolicy;
  now?: () => number;
  schedule?: (fn: () => void, ms: number) => { cancel(): void };
}

/** 用户手动重试时 restarting 状态里的 reason */
export const MANUAL_RETRY_REASON = '用户手动重试';

const defaultSchedule = (fn: () => void, ms: number) => {
  const timer = setTimeout(fn, ms);
  return { cancel: () => clearTimeout(timer) };
};

export class KernelRestarter<T> {
  private readonly options: KernelRestarterOptions<T>;
  private readonly policy: RestartPolicy;
  private readonly now: () => number;
  private readonly schedule: (fn: () => void, ms: number) => { cancel(): void };
  private attempts: number[] = [];
  private pending: { cancel(): void } | undefined;
  private busy = false;
  private stopped = false;
  private givenUp = false;

  constructor(options: KernelRestarterOptions<T>) {
    this.options = options;
    this.policy = options.policy ?? DEFAULT_RESTART_POLICY;
    this.now = options.now ?? Date.now;
    this.schedule = options.schedule ?? defaultSchedule;
  }

  /** 内核在就绪后意外退出时调用；重启过程中的重复报告会被忽略 */
  handleUnexpectedExit(reason: string): void {
    if (this.stopped || this.givenUp || this.busy || this.pending) return;
    const now = this.now();
    this.attempts = this.attempts.filter((at) => now - at < this.policy.windowMs);
    if (this.attempts.length >= this.policy.maxAttempts) {
      this.givenUp = true;
      this.options.onStatus({ state: 'gave-up', attempts: this.attempts.length, reason });
      return;
    }
    const { delaysMs } = this.policy;
    this.plan(delaysMs[Math.min(this.attempts.length, delaysMs.length - 1)] ?? 0, reason);
  }

  /**
   * 只有已放弃（内核此时不在运行）时才能手动重试；内核在运行或正在重启时调用不做任何事，
   * 以免同时起两个内核。
   */
  get canRetry(): boolean {
    return this.givenUp && !this.stopped && !this.busy && !this.pending;
  }

  /** 放弃后由用户手动触发：清空计数并立即再试一次。返回是否真的开始了重试。 */
  retry(): boolean {
    if (!this.canRetry) return false;
    this.attempts = [];
    this.givenUp = false;
    this.plan(0, MANUAL_RETRY_REASON);
    return true;
  }

  /**
   * 内核退出时不自动重启、直接进入“已放弃”状态（例如系统正在注销或关机），之后仍可手动重试。
   * 不报告状态，由调用方决定怎么提示。返回是否进入了该状态。
   */
  suspend(): boolean {
    if (this.stopped || this.busy || this.pending || this.givenUp) return false;
    this.givenUp = true;
    return true;
  }

  /** 主动退出应用时调用，之后不再重启 */
  stop(): void {
    this.stopped = true;
    this.pending?.cancel();
    this.pending = undefined;
  }

  private plan(delayMs: number, reason: string): void {
    const attempt = this.attempts.length + 1;
    this.options.onStatus({
      state: 'restarting', attempt, maxAttempts: this.policy.maxAttempts, delayMs, reason,
    });
    this.pending = this.schedule(() => {
      this.pending = undefined;
      void this.run(attempt);
    }, delayMs);
  }

  private async run(attempt: number): Promise<void> {
    if (this.stopped) return;
    this.busy = true;
    this.attempts.push(this.now());
    let result: T;
    try {
      result = await this.options.start();
    } catch (error) {
      this.busy = false;
      if (this.stopped) return;
      if (isKernelAlreadyRunningError(error)) {
        // 退出码 20 表示数据目录已被内核占用（另一个实例或自己上一个还没退干净），不按退避表连试，立即停在等待用户决定的状态。
        this.givenUp = true;
        this.options.onStatus({
          state: 'gave-up',
          attempts: this.attempts.length,
          reason: error.message,
          cause: error.ownPreviousStillExiting ? 'own-previous-exiting' : 'already-running',
          kernelMessage: error.kernelMessage,
        });
        return;
      }
      this.handleUnexpectedExit(error instanceof Error ? error.message : String(error));
      return;
    }
    this.busy = false;
    if (this.stopped) {
      await this.options.stopStarted?.(result);
      return;
    }
    this.options.onStatus({ state: 'restarted', attempt }, result);
  }
}

/** 放弃后能再试的菜单项标签 */
export const RESTART_MENU_LABEL = '重新启动后台服务';
export const RETRY_HINT = `可以点“重试”，或在菜单“视图 → ${RESTART_MENU_LABEL}”中再启动一次；`;

/** 生成发送给渲染进程状态条的文案 */
export function formatKernelNoticeText(status: KernelRestartStatus): string {
  if (status.state === 'restarting') {
    if (status.reason === MANUAL_RETRY_REASON) return '正在重新启动后台服务，请稍候，暂时无法操作。';
    return `后台服务意外停止，正在自动重新启动（第 ${status.attempt} 次，最多 ${status.maxAttempts} 次）。请稍候，暂时无法操作。`;
  }
  if (status.state === 'restarted') {
    // 不保证“任务已中断”：内核被强杀或原生崩溃时，执行进程及其子进程可能还活着、还在改工作区。
    return '后台服务已重新启动，界面已重新连接。之前正在执行的任务可能没有正常结束，个别执行进程也可能仍在后台运行；请先检查相关会话和工作区，再决定是否继续。停止前已自动保存的输入还在，之后输入的内容可能没有保存。';
  }
  if (status.cause === 'own-previous-exiting') {
    const detail = status.kernelMessage ? `内核说明：${status.kernelMessage}。` : '';
    return `上一次的后台服务还没有完全退出，所以这次没有启动。${detail}请稍等片刻后点“重试”，或在菜单“视图 → ${RESTART_MENU_LABEL}”中再启动一次；或者退出 AgentFlagship。`;
  }
  if (status.cause === 'already-running') {
    const detail = status.kernelMessage ? `内核说明：${status.kernelMessage}。` : '';
    return `这个数据目录已经有一个 AgentFlagship 内核在运行，所以这次没有启动。${detail}请先关掉另一个 AgentFlagship 之后点“重试”，或在菜单“视图 → ${RESTART_MENU_LABEL}”中再启动一次；或者退出 AgentFlagship。`;
  }
  return `后台服务多次意外停止，已暂停自动重启。${RETRY_HINT}也可以打开日志目录，把 kernel.log 和 desktop-kernel.log 发给维护者；或退出后重新打开 AgentFlagship。`;
}

export interface GiveUpDialogText {
  title: string;
  message: string;
  detail: string;
}

/** 生成自动重启停止后恢复弹框的标题、主提示与正文 */
export function formatGiveUpDialogText(
  status: Extract<KernelRestartStatus, { state: 'gave-up' }>,
): GiveUpDialogText {
  if (status.cause === 'own-previous-exiting') {
    const lines = ['上一次的后台服务还没有完全退出，所以这次没有启动。'];
    if (status.kernelMessage) {
      lines.push('', `内核说明：${status.kernelMessage}`);
    }
    lines.push(
      '',
      `请稍等片刻后点“重试”，或在菜单“视图 → ${RESTART_MENU_LABEL}”中再启动一次；也可以点“退出 AgentFlagship”。`,
    );
    return {
      title: 'AgentFlagship 后台服务未启动',
      message: '上一次的后台服务还没有完全退出',
      detail: lines.join('\n'),
    };
  }
  if (status.cause === 'already-running') {
    const lines = ['这个数据目录已经有一个 AgentFlagship 内核在运行，所以这次没有启动。'];
    if (status.kernelMessage) {
      lines.push('', `内核说明：${status.kernelMessage}`);
    }
    lines.push(
      '',
      `请先关掉另一个 AgentFlagship 之后点“重试”，或在菜单“视图 → ${RESTART_MENU_LABEL}”中再启动一次；也可以点“退出 AgentFlagship”。`,
    );
    return {
      title: 'AgentFlagship 后台服务未启动',
      message: '这个数据目录已经有一个 AgentFlagship 内核在运行',
      detail: lines.join('\n'),
    };
  }
  return {
    title: 'AgentFlagship 后台服务已停止',
    message: '后台服务多次意外停止',
    detail: formatKernelNoticeText(status),
  };
}

/** 把退出码/信号写成日志与提示里能看懂的一句话 */
export function describeKernelExit(
  code: number | null,
  signal: string | null,
  platform: string = process.platform,
): string {
  if (signal) return `被系统信号 ${signal} 结束`;
  if (code === null) return '退出原因未知';
  // Windows 下崩溃通常给出 NTSTATUS（如 0xC0000005），按十六进制显示便于检索。
  if (platform === 'win32' && code > 0x7fffffff) {
    return `退出码 0x${code.toString(16).toUpperCase()}`;
  }
  return `退出码 ${code}`;
}
