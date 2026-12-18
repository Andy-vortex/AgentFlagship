import { spawn as cpSpawn, type ChildProcess } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import fs from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import type { IPty } from 'node-pty';
import { appendKernelLog } from '../utils/logger.js';
import { resolveProgramLaunch, type ProgramLaunch } from './cli-launch.js';
import { closeExitedConpty } from './conpty-close.js';
import { workerEnv } from './worker-env.js';
import { groupMembers } from './process-probe.js';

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
  /**
   * 仅用于执行成员（POSIX）：组长退出后先结束整个进程组，确认组内没有存活成员后才回调 onClosed/onExit。
   * 无法确认时进入“退出未确认”状态并定期重试；超过时限仍未确认则放弃等待，只回调 onExit，不回调 onClosed。
   */
  confirmGroupExit?: ExitConfirmHooks;
}

export interface ExitUnconfirmedInfo {
  reason: string;
  /** 仍存活的进程 PID。 */
  pids: number[];
  retryMs: number;
  timeoutMs: number;
}

export interface ExitConfirmHooks {
  /** 进入退出未确认状态时回调一次。 */
  onUnconfirmed?: (info: ExitUnconfirmedInfo) => void;
  /** 超过确认时限仍有存活进程；随后照常回调 onExit，但不回调 onClosed。 */
  onAbandoned?: (info: ExitUnconfirmedInfo) => void;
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
  onClosed?: (code: number) => void;
  confirm?: ExitConfirmHooks;
  /** 组长已退出（确认模式下暂存，等进程组确认结束后再回调）。 */
  leaderExit?: { code: number; signal?: number | string };
  unconfirmed?: { since: number; reason: string; pids: number[]; timer: ReturnType<typeof setInterval> };
  checking?: boolean;
  recheck?: boolean;
}

/**
 * Typed input as a terminal should get it, as the Rust kernel's pty.rs `enter_keys`. A Windows
 * pseudoconsole reads input as key presses: only a carriage return is the Enter key, while a line
 * feed is Ctrl+Enter and ends no line, so a program reading lines never saw input that ended in
 * `\n` (the intervene input, or a client that sends `\n`). On Windows each line break (`\r\n` or a
 * lone `\n`) becomes `\r`, as a terminal's own Enter key and paste send it. A POSIX terminal ends
 * a line on either, so the text is left as it is there.
 */
export function enterKeys(data: string, platform: NodeJS.Platform = process.platform): string {
  if (platform !== 'win32' || !data.includes('\n')) return data;
  return data.replace(/\r\n/g, '\r').replace(/\n/g, '\r');
}

/** SIGTERM 之后等待多久再对整个进程组发送 SIGKILL。 */
export const KILL_GRACE_MS = 1500;
/** 退出未确认时重试结束进程组的间隔。 */
export const EXIT_CONFIRM_RETRY_MS = 2000;
/** 退出未确认状态的最长等待时间，超过后放弃等待并交由上层隔离现场。 */
export const EXIT_CONFIRM_TIMEOUT_MS = 60_000;

export interface PtyManagerOptions {
  killGraceMs?: number;
  /** 仅供测试：false 时跳过 node-pty，直接使用 child_process。 */
  usePty?: boolean;
  exitConfirmRetryMs?: number;
  exitConfirmTimeoutMs?: number;
  /** 枚举进程组存活成员；返回 null 表示无法枚举。默认按平台读取系统进程表，测试可注入。 */
  groupProbe?: (pgid: number) => Promise<number[] | null>;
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
  private readonly exitConfirmRetryMs: number;
  private readonly exitConfirmTimeoutMs: number;
  private readonly groupProbe: (pgid: number) => Promise<number[] | null>;

  constructor(options: PtyManagerOptions = {}) {
    this.killGraceMs = options.killGraceMs ?? KILL_GRACE_MS;
    this.usePty = options.usePty ?? true;
    this.exitConfirmRetryMs = options.exitConfirmRetryMs ?? EXIT_CONFIRM_RETRY_MS;
    this.exitConfirmTimeoutMs = options.exitConfirmTimeoutMs ?? EXIT_CONFIRM_TIMEOUT_MS;
    this.groupProbe = options.groupProbe ?? groupMembers;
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

    // No shell anywhere: on Windows an npm shim starts as node plus its script, any other batch
    // file only with arguments cmd.exe cannot change, and anything else is refused here (the
    // caller reports the error) rather than handed to cmd.exe.
    const launch = resolveProgramLaunch(options.command, args, process.platform, env);

    const nodePty = this.usePty ? await this.loadNodePty() : null;
    options.signal?.throwIfAborted();
    if (nodePty) {
      try {
        // On Windows node-pty takes a string as the finished command line. Its own quoting of an
        // array leaves an argument that starts and ends with a quote, or has a line break but no
        // space, unquoted, so the program would not get it back as sent.
        const ptyProc = nodePty.spawn(launch.file, launch.commandLine ?? launch.args, {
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
          onClosed: options.onClosed,
          confirm: options.confirmGroupExit,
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
          // When the program has exited by itself, only those are closed here. A stop requested
          // while it ran (kill() below sets record.stopping) has already gone through node-pty's
          // own kill(), which closes them. Calling that kill() after a natural exit would also
          // fork a helper that cannot attach to the exited console and then, five seconds later,
          // kill the shell's PID, which Windows may have reused by then (see conpty-close.ts).
          //
          // This runs exactly once, in node-pty's exit event and before leaderExited(), and does
          // not look at record.exited, so it does not depend on how the exit is settled
          // afterwards: process-group exit confirmation may hold onClosed back, retry or give up,
          // and the pseudo console is still closed once. Exit confirmation itself is POSIX-only
          // (process groups); nothing here kills a Windows descendant tree, which would need a
          // Job Object.
          if (process.platform === 'win32' && !record.stopping) {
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
          this.leaderExited(record, signal ? 1 : exitCode, signal);
        });

        return record.handle;
      } catch {
        // node-pty 启动失败时平滑回退到 child_process
      }
    }

    return this.spawnWithChildProcess(id, launch, options.cwd, env, options);
  }

  private spawnWithChildProcess(
    id: string,
    launch: ProgramLaunch,
    cwd: string,
    env: Record<string, string>,
    options: SpawnPtyOptions
  ): ManagedProcessHandle {
    // The cmd.exe path (a batch file that is not an npm shim) carries its own finished command
    // line; everything else is an argv array that Node quotes for the program.
    const child = cpSpawn(launch.file, launch.args, {
      cwd,
      env,
      stdio: [options.closeStdin ? 'ignore' : 'pipe', 'pipe', 'pipe'],
      shell: false,
      windowsHide: true,
      windowsVerbatimArguments: launch.viaCmd === true,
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
      onClosed: options.onClosed,
      confirm: options.confirmGroupExit,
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
      this.leaderExited(record, code ?? 1, signal ?? undefined);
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
      record.ptyProcess.write(enterKeys(data));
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

  /** 系统回报组长退出：普通进程直接回调；执行成员先确认整个进程组已结束。 */
  private leaderExited(record: InternalProcessRecord, code: number, signal?: number | string): void {
    if (!this.confirming(record)) {
      this.reap(record);
      record.onClosed?.(code);
      this.finish(record, code, signal);
      return;
    }
    if (record.killTimer) clearTimeout(record.killTimer);
    record.killTimer = undefined;
    if (record.exited) return; // 已放弃等待，迟到的退出不再回调
    record.leaderExit = { code, signal };
    void this.check(record);
  }

  private confirming(record: InternalProcessRecord): boolean {
    return !!record.confirm && posix && !!record.handle.pid;
  }

  private finish(record: InternalProcessRecord, code: number, signal?: number | string): void {
    if (record.exited) return;
    record.exited = true;
    if (this.processes.get(record.handle.id) === record) this.processes.delete(record.handle.id);
    record.onExit(code, signal);
  }

  private async survivors(pgid: number): Promise<number[]> {
    const members = await this.groupProbe(pgid).catch(() => null);
    if (members) return members;
    // 无法枚举时退回到组是否仍存在（可能包含尚未回收的僵尸）。
    try {
      process.kill(-pgid, 0);
      return [pgid];
    } catch {
      return [];
    }
  }

  /** 对进程组补发 SIGKILL 并检查存活成员；组长已退出且组内无存活成员时才结算。 */
  private async check(record: InternalProcessRecord): Promise<void> {
    if (record.exited) return;
    if (record.checking) {
      record.recheck = true;
      return;
    }
    record.checking = true;
    try {
      do {
        record.recheck = false;
        const pid = record.handle.pid!;
        // 组长退出后只按进程组发送，避免误伤复用同一 PID 的无关进程。
        signalGroup(pid, 'SIGKILL', !record.leaderExit);
        const found = await this.survivors(pid);
        if (record.exited) return;
        const leader = record.leaderExit;
        if (leader && found.length === 0) {
          this.settle(record, leader.code, leader.signal);
          return;
        }
        const pids = leader ? found : [...new Set([pid, ...found])];
        if (!record.unconfirmed) {
          this.enterUnconfirmed(record, leader ? '执行器已退出，但同进程组仍有进程存活' : '请求停止后执行器仍未退出', pids);
        } else {
          record.unconfirmed.pids = pids;
          if (Date.now() - record.unconfirmed.since >= this.exitConfirmTimeoutMs) {
            this.abandon(record);
            return;
          }
        }
      } while (record.recheck);
    } finally {
      record.checking = false;
    }
  }

  private unconfirmedInfo(record: InternalProcessRecord): ExitUnconfirmedInfo {
    const state = record.unconfirmed!;
    return { reason: state.reason, pids: [...state.pids], retryMs: this.exitConfirmRetryMs, timeoutMs: this.exitConfirmTimeoutMs };
  }

  private enterUnconfirmed(record: InternalProcessRecord, reason: string, pids: number[]): void {
    const timer = setInterval(() => void this.check(record), this.exitConfirmRetryMs);
    timer.unref?.();
    record.unconfirmed = { since: Date.now(), reason, pids, timer };
    try {
      record.confirm?.onUnconfirmed?.(this.unconfirmedInfo(record));
    } catch {
      // 状态通知失败不影响后续重试
    }
  }

  private settle(record: InternalProcessRecord, code: number, signal?: number | string): void {
    if (record.unconfirmed) clearInterval(record.unconfirmed.timer);
    record.unconfirmed = undefined;
    record.onClosed?.(code);
    this.finish(record, code, signal);
  }

  private abandon(record: InternalProcessRecord): void {
    const info = this.unconfirmedInfo(record);
    clearInterval(record.unconfirmed!.timer);
    try {
      record.confirm?.onAbandoned?.(info);
    } finally {
      this.finish(record, record.leaderExit?.code ?? 1, record.leaderExit?.signal);
    }
  }

  /**
   * 停止请求在限时内未得到退出回报：执行成员进入退出未确认状态，由本池继续重试并最终结算。
   * 返回 false 表示该进程不受本池确认（未登记、已结束、非执行成员或非 POSIX），调用方自行处理。
   */
  markExitUnconfirmed(id: string): boolean {
    const record = this.processes.get(id);
    if (!record || record.exited || !this.confirming(record)) return false;
    // 组长已退出时确认流程已在进行，由其决定是否进入未确认状态。
    if (!record.unconfirmed && !record.leaderExit) this.enterUnconfirmed(record, '请求停止后执行器仍未退出', [record.handle.pid!]);
    void this.check(record);
    return true;
  }

  /**
   * 内核关闭（数据库关闭之前）调用：放弃所有尚未结算的退出确认。
   * 清除重试定时器，最后补发一次 SIGKILL，并把记录标记为已结束，
   * 此后迟到的组长退出、进行中的检查与超时都不再回调 onClosed/onExit/onAbandoned。
   * 返回被放弃的执行成员数量。
   */
  cancelExitConfirmations(): number {
    let cancelled = 0;
    for (const [id, record] of this.processes) {
      if (record.exited || !this.confirming(record)) continue;
      cancelled++;
      if (record.killTimer) clearTimeout(record.killTimer);
      record.killTimer = undefined;
      if (record.unconfirmed) clearInterval(record.unconfirmed.timer);
      record.unconfirmed = undefined;
      signalGroup(record.handle.pid!, 'SIGKILL', !record.leaderExit);
      record.exited = true;
      this.processes.delete(id);
    }
    return cancelled;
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
