import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { app } from 'electron';
import { resolveLoginShellEnv } from './env-path';
import {
  KernelLauncher,
  buildRustKernelPlan,
  resolveKernelMode,
  resolveRustKernelBinary,
  type KernelStartResult,
} from './kernel-launch';
import { describeKernelExit } from './kernel-restart';
import { appendDesktopLog } from './logger';

export { findAvailablePort, isPortHealthy, type KernelStartResult } from './kernel-launch';

/**
 * 托管 Rust 调度内核后台进程（含 UI 静态资源托管与完整登录 PATH 注入）。
 * 启动、就绪、关闭的细节在 kernel-launch.ts。
 */
export class KernelProcessManager {
  private readonly launcher = new KernelLauncher({
    log: (level, scope, message, detail) => appendDesktopLog('desktop-kernel.log', level, scope, message, detail),
  });
  /** 已就绪的内核意外退出时调用（主动 stop 不会触发） */
  onUnexpectedExit?: (reason: string) => void;

  constructor() {
    this.launcher.onUnexpectedExit = (code, signal) => this.onUnexpectedExit?.(describeKernelExit(code, signal));
  }

  getSessionToken(): string {
    return this.launcher.getSessionToken();
  }

  getRecentLogs(): string {
    return this.launcher.getRecentLogs();
  }

  private resolveUiDistDir(): string | undefined {
    const uiDistDir = app.isPackaged
      ? path.join(process.resourcesPath, 'ui')
      : path.resolve(__dirname, '..', '..', 'ui', 'dist');
    return fs.existsSync(path.join(uiDistDir, 'index.html')) ? uiDistDir : undefined;
  }

  async start(options?: {
    preferredPort?: number;
    workspacePath?: string;
  }): Promise<KernelStartResult> {
    const preferredPort = options?.preferredPort ?? 3001;
    resolveKernelMode(process.env);

    // dist/main.cjs → packages/desktop → packages → 仓库根
    const resolved = resolveRustKernelBinary({
      packaged: app.isPackaged,
      resourcesPath: process.resourcesPath,
      repoRoot: path.resolve(__dirname, '..', '..', '..'),
      env: process.env,
    });
    if ('error' in resolved) {
      appendDesktopLog('desktop-kernel.log', 'ERROR', 'BOOT', resolved.error);
      throw new Error(resolved.error);
    }
    const uiDistDir = this.resolveUiDistDir();
    return this.launcher.start({
      preferredPort,
      plan: (port) => buildRustKernelPlan({
        bin: resolved.bin,
        port,
        shellEnv: resolveLoginShellEnv(),
        workspaceDir: options?.workspacePath || os.homedir(),
        uiDistDir,
      }),
    });
  }

  async stop(): Promise<void> {
    await this.launcher.stop();
  }

  getPort(): number {
    return this.launcher.getPort();
  }
}
