import { appendKernelLog } from './utils/logger.js';

/**
 * 进程级致命错误（uncaughtException / unhandledRejection）的统一处理：
 * 记录（去除会话凭据）→ 在有限时间内关闭服务、数据库与子进程 → 以非零退出码退出。
 * 退出后由桌面端负责重新拉起内核。
 */
export const FATAL_EXIT_CODE = 1;
const DEFAULT_TIMEOUT_MS = 5000;

export interface FatalExitHandlers {
  /** 注册关闭步骤（通常是 kernel.close）以及需要从日志中隐去的凭据 */
  setCloser(close: () => Promise<void>, secrets?: () => Array<string | undefined>): void;
  /** 正常退出与致命退出共用：关闭步骤最多执行一次 */
  close(): Promise<void>;
  readonly fatal: boolean;
}

function describe(error: unknown, secrets: Array<string | undefined>): string {
  let text: string;
  if (error instanceof Error) text = error.stack || error.message || String(error);
  else if (typeof error === 'string') text = error;
  else {
    try { text = JSON.stringify(error); } catch { text = String(error); }
  }
  for (const secret of secrets) {
    if (secret && secret.length >= 8) text = text.split(secret).join('[已隐藏]');
  }
  return text.replace(/(Bearer\s+)[A-Za-z0-9._~+/=-]+/gi, '$1[已隐藏]');
}

export function installFatalExitHandlers(options?: {
  timeoutMs?: number;
  exit?: (code: number) => void;
}): FatalExitHandlers {
  const timeoutMs = options?.timeoutMs ?? DEFAULT_TIMEOUT_MS;
  const exit = options?.exit ?? ((code: number) => process.exit(code));
  let closer: (() => Promise<void>) | undefined;
  let secrets: () => Array<string | undefined> = () => [];
  let closing: Promise<void> | undefined;
  let fatal = false;

  const close = (): Promise<void> => {
    closing ??= closer ? Promise.resolve().then(closer) : Promise.resolve();
    return closing;
  };

  const record = (kind: string, error: unknown, during: boolean): void => {
    let safeSecrets: Array<string | undefined> = [];
    try { safeSecrets = secrets(); } catch { /* 凭据读取失败时仍按通用规则脱敏 */ }
    const text = describe(error, safeSecrets);
    const message = during
      ? `FATAL 关闭过程中再次出现未处理错误 ${kind}，立即退出`
      : `FATAL 未处理错误 ${kind}，停止接收新任务并退出`;
    appendKernelLog('ERROR', 'PROCESS', message, text);
    try { console.error(`[AgentFlagship Kernel] ${message}\n${text}`); } catch { /* stderr 不可写时忽略 */ }
  };

  const onFatal = (kind: string, error: unknown): void => {
    if (fatal) {
      record(kind, error, true);
      exit(FATAL_EXIT_CODE);
      return;
    }
    fatal = true;
    record(kind, error, false);
    // 兜底计时器：关闭步骤卡住时也必须退出。
    const deadline = setTimeout(() => {
      appendKernelLog('ERROR', 'PROCESS', `FATAL 关闭超过 ${timeoutMs}ms，强制退出`);
      exit(FATAL_EXIT_CODE);
    }, timeoutMs);
    void close().then(
      () => undefined,
      (closeError: unknown) => record('close', closeError, true),
    ).finally(() => {
      clearTimeout(deadline);
      exit(FATAL_EXIT_CODE);
    });
  };

  process.on('uncaughtException', (error) => onFatal('uncaughtException', error));
  process.on('unhandledRejection', (reason) => onFatal('unhandledRejection', reason));

  return {
    setCloser(next, nextSecrets) {
      closer = next;
      if (nextSecrets) secrets = nextSecrets;
    },
    close,
    get fatal() { return fatal; },
  };
}
