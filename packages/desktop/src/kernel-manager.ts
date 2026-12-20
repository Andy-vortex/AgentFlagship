import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { app } from 'electron';
import { resolveLoginShellEnv, resolveNodeExecutable } from './env-path';
import {
  KernelLauncher,
  buildRustKernelPlan,
  buildTsKernelPlan,
  resolveKernelMode,
  resolveRustKernelBinary,
  type KernelStartResult,
} from './kernel-launch';
import { describeKernelExit } from './kernel-restart';
import { appendDesktopLog } from './logger';

export { findAvailablePort, isPortHealthy, type KernelStartResult } from './kernel-launch';

/**
 * 托管调度内核后台进程（含 UI 静态资源托管与完整登录 PATH 注入）。
 * 用哪个内核由环境变量 AF_DESKTOP_KERNEL=ts|rust 决定（默认 rust），启动、就绪、关闭的细节在 kernel-launch.ts。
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

  private resolveTsKernelEntry(): string {
    return app.isPackaged
      ? path.join(process.resourcesPath, 'kernel', 'dist', 'index.js')
      : path.resolve(__dirname, '..', '..', 'kernel', 'dist', 'index.js');
  }

  async start(options?: {
    preferredPort?: number;
    workspacePath?: string;
  }): Promise<KernelStartResult> {
    const preferredPort = options?.preferredPort ?? 3001;
    const mode = resolveKernelMode(process.env);

    if (mode === 'ts') {
      const kernelEntry = this.resolveTsKernelEntry();
      const uiDistDir = this.resolveUiDistDir();
      if (!fs.existsSync(kernelEntry)) {
        throw new Error(`未找到后端内核入口文件: ${kernelEntry}`);
      }
      return this.launcher.start({
        mode,
        preferredPort,
        plan: (port) => {
          const shellEnv = resolveLoginShellEnv();
          return buildTsKernelPlan({
            kernelEntry,
            packaged: app.isPackaged,
            port,
            shellEnv,
            nodeRuntime: resolveNodeExecutable(shellEnv.PATH),
            workspaceDir: options?.workspacePath || os.homedir(),
            uiDistDir,
          });
        },
      });
    }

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
      mode,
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
