import { spawn, type ChildProcess } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { app } from 'electron';
import { resolveLoginShellEnv, resolveNodeExecutable } from './env-path';
import { describeKernelExit } from './kernel-restart';
import { appendDesktopLog } from './logger';

export interface KernelStartResult {
  port: number;
  baseUrl: string;
  managed: boolean;
}

/** 探测指定端口的 /api/health 是否已就绪 */
export function isPortHealthy(port: number, token: string, timeoutMs = 800): Promise<boolean> {
  return new Promise((resolve) => {
    const req = http.get(
      {
        hostname: '127.0.0.1',
        port,
        path: '/api/health',
        headers: { Authorization: 'Bearer ' + token },
        timeout: timeoutMs,
      },
      (res) => {
        if (res.statusCode !== 200) {
          res.resume();
          resolve(false);
          return;
        }
        let body = '';
        res.setEncoding('utf8');
        res.on('data', (chunk) => {
          body += chunk;
        });
        res.on('end', () => {
          try {
            const parsed = JSON.parse(body) as { ok?: boolean };
            resolve(Boolean(parsed.ok));
          } catch {
            resolve(false);
          }
        });
      },
    );
    req.on('error', () => resolve(false));
    req.on('timeout', () => {
      req.destroy();
      resolve(false);
    });
  });
}

function isPortBindable(port: number): Promise<boolean> {
  return new Promise((resolve) => {
    const tester = net.createServer();
    tester.once('error', () => resolve(false));
    tester.once('listening', () => {
      tester.close(() => resolve(true));
    });
    tester.listen(port, '127.0.0.1');
  });
}

/** 查找可用本地端口（优先首选端口，被占则顺延探测） */
export async function findAvailablePort(preferred = 3001): Promise<number> {
  for (let p = preferred; p < preferred + 50; p++) {
    if (await isPortBindable(p)) return p;
  }
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.once('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const addr = srv.address();
      const chosen = typeof addr === 'object' && addr ? addr.port : preferred;
      srv.close(() => resolve(chosen));
    });
  });
}

/**
 * 托管 `@agent-office/kernel` 后台网关进程（含 UI 静态资源托管与完整登录 PATH 注入）
 */
export class KernelProcessManager {
  private child: ChildProcess | null = null;
  private managed = false;
  private sessionToken?: string;
  private readyChild: ChildProcess | null = null;
  /** 已就绪的内核意外退出时调用（主动 stop 不会触发） */
  onUnexpectedExit?: (reason: string) => void;

  getSessionToken(): string {
    if (!this.child || !this.sessionToken) throw new Error('内核尚未连接');
    return this.sessionToken;
  }
  private activePort = 3001;
  private recentLogs: string[] = [];

  private appendLog(source: 'STDOUT' | 'STDERR', chunk: string): void {
    const lines = chunk
      .split(/\r?\n/)
      .map((l) => l.trimEnd())
      .filter(Boolean);
    if (lines.length === 0) return;
    this.recentLogs.push(...lines);
    if (this.recentLogs.length > 60) {
      this.recentLogs.splice(0, this.recentLogs.length - 60);
    }
    appendDesktopLog(
      'desktop-kernel.log',
      source === 'STDERR' ? 'WARN' : 'INFO',
      source,
      lines.join('\n')
    );
  }

  getRecentLogs(): string {
    return this.recentLogs.join('\n');
  }

  private resolveKernelPaths(): { kernelEntry: string; uiDistDir?: string } {
    if (app.isPackaged) {
      const resourcesRoot = process.resourcesPath;
      const kernelEntry = path.join(resourcesRoot, 'kernel', 'dist', 'index.js');
      const uiDistDir = path.join(resourcesRoot, 'ui');
      return {
        kernelEntry,
        uiDistDir: fs.existsSync(path.join(uiDistDir, 'index.html')) ? uiDistDir : undefined,
      };
    }

    const kernelEntry = path.resolve(__dirname, '..', '..', 'kernel', 'dist', 'index.js');
    const uiDistDir = path.resolve(__dirname, '..', '..', 'ui', 'dist');
    return {
      kernelEntry,
      uiDistDir: fs.existsSync(path.join(uiDistDir, 'index.html')) ? uiDistDir : undefined,
    };
  }

  async start(options?: {
    preferredPort?: number;
    workspacePath?: string;
  }): Promise<KernelStartResult> {
    const preferredPort = options?.preferredPort ?? 3001;

    const { kernelEntry, uiDistDir } = this.resolveKernelPaths();
    if (!fs.existsSync(kernelEntry)) {
      throw new Error(`未找到后端内核入口文件: ${kernelEntry}`);
    }

    const port = await findAvailablePort(preferredPort);
    const shellEnv = resolveLoginShellEnv();
    const nodeRuntime = resolveNodeExecutable(shellEnv.PATH);
    const workspaceDir = options?.workspacePath || os.homedir();

    const childEnv: NodeJS.ProcessEnv = {
      ...shellEnv,
      ...nodeRuntime.extraEnv,
      HOST: '127.0.0.1',
      PORT: String(port),
      AGENT_OFFICE_WORKSPACE: workspaceDir,
      ...(uiDistDir ? { AGENT_OFFICE_UI_DIST: uiDistDir } : {}),
    };

    this.recentLogs = [];
    appendDesktopLog('desktop-kernel.log', 'INFO', 'SPAWN', `启动调度内核 port=${port}`, {
      command: nodeRuntime.command,
      kernelEntry,
      uiDistDir: uiDistDir ?? null,
      workspaceDir,
    });
    // Dev workspace exports shared TypeScript sources; the packaged bundle exports compiled JS.
    const args = app.isPackaged ? [kernelEntry] : ['--import', 'tsx', kernelEntry];
    this.child = spawn(nodeRuntime.command, args, {
      cwd: path.dirname(path.dirname(kernelEntry)),
      env: childEnv,
      stdio: ['ignore', 'pipe', 'pipe', 'ipc'],
    });
    this.managed = true;
    this.activePort = port;

    let earlyExitError: string | null = null;
    const child = this.child;
    this.sessionToken = undefined;
    child.on('error', () => { earlyExitError = '内核子进程启动失败'; });
    child.once('message', (message: { type?: string; port?: number; token?: string }) => {
      if (child === this.child && message?.type === 'kernel-ready' && message.port === port &&
          typeof message.token === 'string' && /^[A-Za-z0-9_-]{43}$/.test(message.token)) {
        this.sessionToken = message.token;
      }
    });
    this.child.stdout?.on('data', (buf: Buffer) => {
      this.appendLog('STDOUT', buf.toString('utf8'));
    });
    this.child.stderr?.on('data', (buf: Buffer) => {
      this.appendLog('STDERR', buf.toString('utf8'));
    });
    this.child.once('exit', (code, signal) => {
      if (this.child !== child) return;
      const wasReady = this.readyChild === child;
      this.readyChild = null;
      this.sessionToken = undefined;
      appendDesktopLog(
        'desktop-kernel.log',
        this.managed ? 'ERROR' : 'INFO',
        'EXIT',
        `Kernel 进程退出 (code=${code ?? 'null'}, signal=${signal ?? 'null'}, managed=${this.managed})`
      );
      if (this.managed) {
        earlyExitError = `Kernel 进程意外退出 (code=${code ?? 'null'}, signal=${signal ?? 'null'})`;
      }
      this.child = null;
      if (this.managed && wasReady) this.onUnexpectedExit?.(describeKernelExit(code, signal));
    });

    // 轮询等待 /api/health 就绪（最长 15s）
    const deadline = Date.now() + 15_000;
    while (Date.now() < deadline) {
      if (earlyExitError) {
        const tail = this.getRecentLogs();
        appendDesktopLog('desktop-kernel.log', 'ERROR', 'BOOT', earlyExitError, tail);
        throw new Error(`${earlyExitError}${tail ? `\n${tail}` : ''}`);
      }
      if (this.sessionToken && await isPortHealthy(port, this.sessionToken, 600) && this.child === child) {
        appendDesktopLog('desktop-kernel.log', 'INFO', 'READY', `内核就绪 http://127.0.0.1:${port}`);
        this.readyChild = child;
        return {
          port,
          baseUrl: `http://127.0.0.1:${port}`,
          managed: true,
        };
      }
      await new Promise((r) => setTimeout(r, 150));
    }

    await this.stop();
    const tail = this.getRecentLogs();
    appendDesktopLog(
      'desktop-kernel.log',
      'ERROR',
      'TIMEOUT',
      `启动 AgentFlagship 调度内核超时（端口 ${port}）`,
      tail
    );
    throw new Error(`启动 AgentFlagship 调度内核超时（端口 ${port}）${tail ? `\n${tail}` : ''}`);
  }

  async stop(): Promise<void> {
    this.sessionToken = undefined;
    const proc = this.child;
    this.managed = false;
    this.readyChild = null;
    this.child = null;
    if (!proc || proc.killed || proc.exitCode !== null) {
      return;
    }

    await new Promise<void>((resolve) => {
      let settled = false;
      const finish = () => {
        if (settled) return;
        settled = true;
        resolve();
      };

      const forceTimer = setTimeout(() => {
        try {
          proc.kill('SIGKILL');
        } catch {
          // ignore
        }
        finish();
      }, 3000);

      proc.once('exit', () => {
        clearTimeout(forceTimer);
        finish();
      });

      try {
        proc.kill('SIGTERM');
      } catch {
        clearTimeout(forceTimer);
        finish();
      }
    });
  }

  getPort(): number {
    return this.activePort;
  }
}
