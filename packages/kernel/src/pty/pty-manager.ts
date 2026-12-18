import { spawn as cpSpawn, type ChildProcess } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import fs from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import type { IPty } from 'node-pty';
import { closeExitedConpty } from './conpty-close.js';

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
}

/**
 * 统一伪终端与子进程管理池：优先使用 node-pty，若环境受限自动回退至 child_process
 */
export class PtyManager {
  private readonly processes = new Map<string, InternalProcessRecord>();
  private ptyModulePromise: Promise<typeof import('node-pty') | null> | null = null;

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
    const env: Record<string, string> = {};
    for (const [k, v] of Object.entries({ ...process.env, ...options.env })) {
      if (typeof v === 'string') {
        env[k] = v;
      }
    }
    if (!env.TERM) {
      env.TERM = 'xterm-256color';
    }

    const nodePty = await this.loadNodePty();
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
          // On Windows the pseudo console, its input pipe and node-pty's output thread stay open
          // after the program exits until something closes them; left open they keep the kernel's
          // event loop alive and leak a console host per run.
          //
          // Here the program has already exited by itself (an explicit kill() below sets
          // record.exited first), so only those are closed: node-pty's own kill() would also
          // fork a helper that cannot attach to the exited console and then, five seconds later,
          // kill the shell's PID, which Windows may have reused by then (see conpty-close.ts).
          // A stop requested while the program runs still goes through kill() unchanged.
          //
          // This is Windows-only and covers only that already-exited case. The separate POSIX
          // change on branch fix/p0-worker-timeout-kill, which SIGKILLs the process group after
          // a worker exits naturally so that its descendants are gone before cleanup, is a
          // different concern; nothing here kills a Windows descendant tree, which would need
          // a Job Object.
          if (process.platform === 'win32' && !record.exited) {
            let closed = false;
            try {
              closed = closeExitedConpty(ptyProc);
            } catch {
              // Fall back to kill() below.
            }
            if (!closed) {
              try {
                ptyProc.kill();
              } catch {
                // Already closed.
              }
            }
          }
          options.onClosed?.(signal ? 1 : exitCode);
          if (record.exited) return;
          record.exited = true;
          this.processes.delete(id);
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

    child.stdout?.on('data', (chunk: Buffer) => {
      record.onData(chunk.toString('utf8'));
    });
    child.stderr?.on('data', (chunk: Buffer) => {
      record.onData(chunk.toString('utf8'));
    });

    child.on('error', (err) => {
      record.onData(`\r\n[进程启动错误] ${err.message}\r\n`);
      if (!record.exited) {
        record.exited = true;
        this.processes.delete(id);
        record.onExit(1);
      }
    });

    child.on('close', (code, signal) => {
      options.onClosed?.(code ?? 1);
      if (record.exited) return;
      record.exited = true;
      this.processes.delete(id);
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
   * 强制终止终端进程
   */
  kill(id: string): boolean {
    const record = this.processes.get(id);
    if (!record) return false;
    record.exited = true;
    this.processes.delete(id);

    if (record.ptyProcess) {
      try {
        record.ptyProcess.kill();
      } catch {
        // ignore
      }
      return true;
    }
    if (record.childProcess) {
      try {
        if (process.platform !== 'win32' && record.handle.paused && record.handle.pid) {
          process.kill(record.handle.pid, 'SIGCONT');
        }
        record.childProcess.kill('SIGTERM');
      } catch {
        // ignore
      }
      return true;
    }
    return false;
  }

  has(id: string): boolean {
    return this.processes.has(id);
  }
}
