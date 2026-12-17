import { spawn as cpSpawn, type ChildProcess } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import fs from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import type { IPty } from 'node-pty';
import { appendKernelLog } from '../utils/logger.js';
import { workerEnv } from './worker-env.js';

const require = createRequire(import.meta.url);

export interface SpawnPtyOptions {
  /** 可选自定义会话 ID */
  id?: string;
  /** 可执行命令或文件 */
  command: string;
  /** 命令行参数 */
  args?: string[];
  /** 工作目录 */
  cwd: string;
  /** 环境变量 */
  env?: Record<string, string | undefined>;
  /** 初始终端列数 */
  cols?: number;
  /** 初始终端行数 */
  rows?: number;
  /** 当回退至 child_process 时是否立即关闭 stdin 避免非交互 CLI 阻塞等待输入 */
  closeStdin?: boolean;
  /** 数据输出回调 */
  onData: (data: string) => void;
  signal?: AbortSignal;
  /** 即使已请求停止，也只在系统实际回报退出后通知。 */
  onClosed?: (code: number) => void;
  /** 进程退出回调 */
  onExit: (code: number, signal?: number | string) => void;
}

export interface ManagedProcessHandle {
  id: string;
  mode: 'node-pty' | 'child-process';
  pid?: number;
  paused: boolean;
}

interface InternalProcessRecord {
  handle: ManagedProcessHandle;
  ptyProcess?: IPty;
  childProcess?: ChildProcess;
  onData: (data: string) => void;
  onExit: (code: number, signal?: number | string) => void;
  exited: boolean;
  /** 已请求停止，等待系统回报真实退出。 */
  stopping?: boolean;
  killTimer?: ReturnType<typeof setTimeout>;
}

/** SIGTERM 之后等待多久再对整个进程组发送 SIGKILL。 */
export const KILL_GRACE_MS = 1500;

export interface PtyManagerOptions {
  killGraceMs?: number;
  /** 仅供测试：false 时跳过 node-pty，直接使用 child_process。 */
  usePty?: boolean;
}

const posix = process.platform !== 'win32';

/** 向以 pid 为组长的进程组发信号；不存在进程组时退回到单个进程。 */
function signalGroup(pid: number, signal: NodeJS.Signals, fallback: boolean): void {
  try {
    process.kill(-pid, signal);
    return;
  } catch {
    // 进程组已不存在
  }
  if (!fallback) return;
  try {
    process.kill(pid, signal);
  } catch {
    // 进程已退出
  }
}

/**
 * 统一伪终端与子进程管理池：优先使用 node-pty，若环境受限自动回退至 child_process
 */
export class PtyManager {
  private readonly processes = new Map<string, InternalProcessRecord>();
  private ptyModulePromise: Promise<typeof import('node-pty') | null> | null = null;
  private readonly killGraceMs: number;
  private readonly usePty: boolean;

  constructor(options: PtyManagerOptions = {}) {
    this.killGraceMs = options.killGraceMs ?? KILL_GRACE_MS;
    this.usePty = options.usePty ?? true;
  }

  private ensureNodePtySpawnHelperExecutable(): void {
    if (process.platform !== 'darwin') return;
    try {
      const pkgJsonPath = require.resolve('node-pty/package.json');
      const pkgDir = path.dirname(pkgJsonPath);
      for (const archDir of ['darwin-arm64', 'darwin-x64']) {
        const helperPath = path.join(pkgDir, 'prebuilds', archDir, 'spawn-helper');
        if (fs.existsSync(helperPath)) {
          const stat = fs.statSync(helperPath);
          if ((stat.mode & 0o111) === 0) {
            fs.chmodSync(helperPath, stat.mode | 0o755);
          }
        }
      }
    } catch {
      // 忽略权限修复异常，后续由 child_process 兜底
    }
  }

  private async loadNodePty(): Promise<typeof import('node-pty') | null> {
    if (!this.ptyModulePromise) {
      this.ensureNodePtySpawnHelperExecutable();
      this.ptyModulePromise = import('node-pty').catch(() => null);
    }
    return this.ptyModulePromise;
  }

  /**
   * 拉起受控终端进程
   */
  async spawnProcess(options: SpawnPtyOptions): Promise<ManagedProcessHandle> {
    const id = options.id ?? `pty_${randomUUID().slice(0, 8)}`;
    const args = options.args ?? [];
    const cols = options.cols ?? 120;
    const rows = options.rows ?? 32;
    const env = workerEnv(process.env, options.env);
    if (!env.TERM) {
      env.TERM = 'xterm-256color';
    }

    const nodePty = this.usePty ? await this.loadNodePty() : null;
    options.signal?.throwIfAborted();
    if (nodePty) {
      try {
        const ptyProc = nodePty.spawn(options.command, args, {
          name: 'xterm-256color',
          cols,
          rows,
          cwd: options.cwd,
          env,
        });

        const record: InternalProcessRecord = {
          handle: {
            id,
            mode: 'node-pty',
            pid: ptyProc.pid,
            paused: false,
          },
          ptyProcess: ptyProc,
          onData: options.onData,
          onExit: options.onExit,
          exited: false,
        };
        this.processes.set(id, record);

        ptyProc.onData((chunk) => {
          record.onData(chunk);
        });

        ptyProc.onExit(({ exitCode, signal }) => {
          this.reap(record);
          options.onClosed?.(signal ? 1 : exitCode);
          if (record.exited) return;
          record.exited = true;
          if (this.processes.get(id) === record) this.processes.delete(id);
          record.onExit(signal ? 1 : exitCode, signal);
        });

        return record.handle;
      } catch {
        // node-pty 启动失败时平滑回退到 child_process
      }
    }

    return this.spawnWithChildProcess(id, options.command, args, options.cwd, env, options);
  }

  private spawnWithChildProcess(
    id: string,
    command: string,
    args: string[],
    cwd: string,
    env: Record<string, string>,
    options: SpawnPtyOptions
  ): ManagedProcessHandle {
    const child = cpSpawn(command, args, {
      cwd,
      env,
      stdio: [options.closeStdin ? 'ignore' : 'pipe', 'pipe', 'pipe'],
      shell: process.platform === 'win32',
      // 独立进程组，停止时可连同孙进程一起结束。
      detached: posix,
    });

    const record: InternalProcessRecord = {
      handle: {
        id,
        mode: 'child-process',
        pid: child.pid,
        paused: false,
      },
      childProcess: child,
      onData: options.onData,
      onExit: options.onExit,
      exited: false,
    };
    this.processes.set(id, record);

    // Typed input can reach a child that already closed its stdin or exited (EPIPE).
    let inputClosedLogged = false;
    child.stdin?.on('error', (err) => {
      if (inputClosedLogged) return;
      inputClosedLogged = true;
      appendKernelLog('WARN', 'PTY', `进程 ${id} 的输入已关闭，后续输入不再写入`, err);
    });
    child.stdout?.on('data', (chunk: Buffer) => {
      record.onData(chunk.toString('utf8'));
    });
    child.stderr?.on('data', (chunk: Buffer) => {
      record.onData(chunk.toString('utf8'));
    });

    child.on('error', (err) => {
      record.onData(`\r\n[进程启动错误] ${err.message}\r\n`);
      if (!record.exited) {
        this.reap(record);
        record.exited = true;
        if (this.processes.get(id) === record) this.processes.delete(id);
        record.onExit(1);
      }
    });

    child.on('close', (code, signal) => {
      this.reap(record);
      options.onClosed?.(code ?? 1);
      if (record.exited) return;
      record.exited = true;
      if (this.processes.get(id) === record) this.processes.delete(id);
      record.onExit(code ?? 1, signal ?? undefined);
    });

    return record.handle;
  }

  /**
   * 向终端标准输入写入文本
   */
  write(id: string, data: string): boolean {
    const record = this.processes.get(id);
    if (!record || record.exited) return false;
    if (record.ptyProcess) {
      record.ptyProcess.write(data);
      return true;
    }
    if (record.childProcess?.stdin && !record.childProcess.stdin.destroyed) {
      record.childProcess.stdin.write(data);
      return true;
    }
    return false;
  }

  /**
   * 调整终端窗口大小
   */
  resize(id: string, cols: number, rows: number): boolean {
    const record = this.processes.get(id);
    if (!record || record.exited) return false;
    if (record.ptyProcess && cols > 0 && rows > 0) {
      try {
        record.ptyProcess.resize(cols, rows);
        return true;
      } catch {
        return false;
      }
    }
    return false;
  }

  /**
   * 暂停进程运行（POSIX SIGSTOP）
   */
  pause(id: string): boolean {
    const record = this.processes.get(id);
    if (!record || record.exited) return false;
    if (record.handle.paused) return true;

    if (record.ptyProcess) {
      try {
        record.ptyProcess.pause();
      } catch {
        // ignore
      }
    }
    if (process.platform !== 'win32' && record.handle.pid) {
      try {
        process.kill(record.handle.pid, 'SIGSTOP');
      } catch {
        // ignore
      }
    }
    record.handle.paused = true;
    return true;
  }

  /**
   * 恢复进程运行（POSIX SIGCONT）
   */
  resume(id: string): boolean {
    const record = this.processes.get(id);
    if (!record || record.exited) return false;
    if (!record.handle.paused) return true;

    if (process.platform !== 'win32' && record.handle.pid) {
      try {
        process.kill(record.handle.pid, 'SIGCONT');
      } catch {
        // ignore
      }
    }
    if (record.ptyProcess) {
      try {
        record.ptyProcess.resume();
      } catch {
        // ignore
      }
    }
    record.handle.paused = false;
    return true;
  }

  /**
   * 请求终止终端进程：POSIX 上先向整个进程组发 SIGTERM，宽限期后仍未退出则发 SIGKILL。
   * 进程在系统回报退出前仍留在池中，退出回调照常触发。
   */
  kill(id: string): boolean {
    const record = this.processes.get(id);
    if (!record || record.exited) return false;
    if (record.stopping) return true;
    record.stopping = true;
    const pid = record.handle.pid;

    if (!posix || !pid) {
      try {
        if (record.ptyProcess) record.ptyProcess.kill();
        else record.childProcess?.kill('SIGTERM');
      } catch {
        // ignore
      }
      return true;
    }
    if (record.handle.paused) signalGroup(pid, 'SIGCONT', true);
    signalGroup(pid, 'SIGTERM', true);
    record.killTimer = setTimeout(() => {
      if (!record.exited) signalGroup(pid, 'SIGKILL', true);
    }, this.killGraceMs);
    return true;
  }

  /** 已请求停止的进程退出后，清理仍留在同一进程组里的孙进程。 */
  private reap(record: InternalProcessRecord): void {
    if (record.killTimer) clearTimeout(record.killTimer);
    record.killTimer = undefined;
    // 组长已退出，只按进程组发送，避免误伤复用同一 PID 的无关进程。
    if (record.stopping && posix && record.handle.pid) signalGroup(record.handle.pid, 'SIGKILL', false);
  }

  has(id: string): boolean {
    return this.processes.has(id);
  }
}
