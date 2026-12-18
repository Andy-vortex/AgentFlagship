import os from 'node:os';
import type { CliInstallProgress, CliStoreItem } from '@agent-office/shared';
import type { PtyManager } from '../pty/pty-manager.js';
import { BUILTIN_CLI_LIST, type CliScanner } from './cli-scanner.js';
import { classifyInstallCommand } from './install-policy.js';
import { appendKernelLog } from '../utils/logger.js';

const DEFAULT_INSTALL_TIMEOUT_MS = 10 * 60 * 1000;

export interface CliInstallerCallbacks {
  onProgress: (progress: CliInstallProgress) => void;
  onCompleted: (cliStore: CliStoreItem[]) => void;
}

/**
 * CLI 工具一键安装调度器：通过 PtyManager 执行安装并实时推送进度
 */
export class CliInstaller {
  private readonly activeInstalls = new Set<string>();
  private readonly timeoutMs: number;

  constructor(
    private readonly scanner: CliScanner,
    private readonly ptyManager: PtyManager,
    options?: { timeoutMs?: number }
  ) {
    this.timeoutMs = options?.timeoutMs ?? DEFAULT_INSTALL_TIMEOUT_MS;
  }

  isInstalling(cliId: string): boolean {
    return this.activeInstalls.has(cliId);
  }

  /**
   * 启动异步一键安装任务
   */
  async installCli(cliId: string, callbacks: CliInstallerCallbacks): Promise<void> {
    const def = BUILTIN_CLI_LIST.find((item) => item.id === cliId);
    if (!def) {
      callbacks.onProgress({
        cliId,
        status: 'FAILED',
        progress: 0,
        logLine: `未知的 CLI 工具 ID: ${cliId}`,
        error: `Unknown CLI id: ${cliId}`,
      });
      return;
    }

    // Only commands from the built-in table run here, and only plain package-manager installs.
    const plan = classifyInstallCommand(def.installCommand);
    if (plan.mode === 'manual') {
      callbacks.onProgress({
        cliId,
        status: 'FAILED',
        progress: 0,
        logLine: `${plan.reason}，应用不会代为执行。请复制安装命令到你自己的终端运行，装好后点「重新检测本机」。`,
        error: 'Manual install required',
      });
      return;
    }

    if (this.activeInstalls.has(cliId)) {
      return;
    }
    this.activeInstalls.add(cliId);
    this.scanner.setInstallingProgress(cliId, true, 5);

    callbacks.onProgress({
      cliId,
      status: 'STARTING',
      progress: 5,
      logLine: `正在准备安装 ${def.displayName} (${def.installCommand})...`,
    });

    // Windows package managers are .cmd shims; the command has no shell syntax (checked above).
    const isWin = process.platform === 'win32';
    const cmd = isWin ? 'cmd.exe' : plan.command;
    const args = isWin ? ['/c', plan.command, ...plan.args] : plan.args;

    let progress = 12;
    let lastErrorLine = '';

    const processId = `install_${cliId}_${Date.now()}`;
    let timer: NodeJS.Timeout | undefined;

    await new Promise<void>((resolve) => {
      // Timeout, exit and spawn failure can each end the install; only the first one reports.
      // kill() may or may not be followed by an exit event, so the timeout settles on its own.
      let settled = false;
      const settle = async (finish: () => Promise<void> | void) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        this.activeInstalls.delete(cliId);
        try {
          await finish();
        } catch (err) {
          // Callers fire settle() without awaiting it; a failure here (re-scan, progress callback)
          // must not become an unhandled rejection, which ends the kernel.
          appendKernelLog('ERROR', 'CLI_INSTALL', `安装 ${cliId} 结束后的收尾失败`, err);
        } finally {
          resolve();
        }
      };
      const fail = async (logLine: string, error: string) => {
        this.scanner.setInstallingProgress(cliId, false, 0);
        const updatedStore = await this.scanner.scanCliTools();
        callbacks.onProgress({ cliId, status: 'FAILED', progress: 0, logLine, error });
        callbacks.onCompleted(updatedStore);
      };
      timer = setTimeout(() => {
        void settle(() => {
          this.ptyManager.kill(processId);
          const reason = `安装超时（超过 ${Math.max(1, Math.round(this.timeoutMs / 60000))} 分钟），已停止安装进程`;
          return fail(reason, reason);
        });
      }, this.timeoutMs);
      void this.ptyManager
        .spawnProcess({
          id: processId,
          command: cmd,
          args,
          cwd: os.homedir(),
          onData: (chunk) => {
            const cleanLines = chunk
              .replace(/\x1b\[[0-9;]*[a-zA-Z]/g, '')
              .split(/\r?\n/)
              .map((line) => line.trim())
              .filter(Boolean);

            for (const line of cleanLines) {
              if (line.toLowerCase().includes('error') || line.toLowerCase().includes('err!')) {
                lastErrorLine = line;
              }
              progress = this.estimateProgress(line, progress);
              this.scanner.setInstallingProgress(cliId, true, progress);
              callbacks.onProgress({
                cliId,
                status: 'INSTALLING',
                progress,
                logLine: line.slice(0, 200),
              });
            }
          },
          onExit: (code) => {
            void settle(async () => {
              if (code === 0) {
                this.scanner.setInstallingProgress(cliId, false, 100);
                const updatedStore = await this.scanner.scanCliTools();
                const matched = updatedStore.find((item) => item.id === cliId);

                callbacks.onProgress({
                  cliId,
                  status: 'COMPLETED',
                  progress: 100,
                  logLine: `${def.displayName} 安装完成！`,
                  executablePath: matched?.executablePath,
                });
                callbacks.onCompleted(updatedStore);
              } else {
                await fail(
                  lastErrorLine || `安装进程退出，错误码 ${code}`,
                  lastErrorLine || `Install exited with code ${code}`
                );
              }
            });
          },
        })
        .catch((err) => {
          void settle(() => {
            this.scanner.setInstallingProgress(cliId, false, 0);
            const msg = err instanceof Error ? err.message : String(err);
            callbacks.onProgress({
              cliId,
              status: 'FAILED',
              progress: 0,
              logLine: `无法启动安装进程: ${msg}`,
              error: msg,
            });
          });
        });
    });
  }

  private estimateProgress(line: string, current: number): number {
    const lower = line.toLowerCase();
    if (lower.includes('idealTree') || lower.includes('collecting') || lower.includes('resolving')) {
      return Math.max(current, 28);
    }
    if (lower.includes('reify') || lower.includes('downloading') || lower.includes('http fetch')) {
      return Math.max(current, Math.min(72, current + 6));
    }
    if (lower.includes('building') || lower.includes('installing collected') || lower.includes('added')) {
      return Math.max(current, 88);
    }
    return Math.min(92, current + 2);
  }
}
