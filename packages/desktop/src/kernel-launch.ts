/**
 * 怎么启动 Rust 内核、怎么知道它就绪、怎么关掉它：
 *
 * - 直接执行 Rust 内核二进制，带 `--ready-file`、`--exit-when-stdin-closes`；
 * - 就绪看 ready 文件，再轮询 `/api/health`；
 * - 关闭时先关 stdin 让内核自己收尾（子进程组、数据库、收容），最多等 10 秒再强杀。
 *   Windows 上 `kill()` 就是 TerminateProcess，内核的清理一步都不会跑，所以绝不先发信号。
 *
 * 历史过渡开关 `AF_DESKTOP_KERNEL` 已随 TS 内核移除而下线：显式设为 `ts` 或其他非法值会报错，
 * 避免静默忽略。崩溃自动重启的策略在 kernel-restart.ts。
 *
 * 本文件不 import electron，也不 import 本包的其他模块，node:test 可以直接加载。
 */
import { spawn, type ChildProcess, type SpawnOptions } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { StringDecoder } from 'node:string_decoder';

/** 历史过渡开关（TS 内核已移除，仅用于显式设为 ts 时报错并从子进程环境剥离） */
export const KERNEL_MODE_ENV = 'AF_DESKTOP_KERNEL';
/** 开发态显式指定 Rust 内核二进制（调试用） */
export const KERNEL_BIN_ENV = 'AF_KERNEL_BIN';
/** 另一个对外服务的内核已占用当前数据目录锁时的退出码（与 crates/kernel/src/instance_lock.rs 的 EXIT_ALREADY_RUNNING 对齐） */
export const KERNEL_EXIT_ALREADY_RUNNING = 20;

export interface KernelStartResult {
  port: number;
  baseUrl: string;
  managed: boolean;
}

export type KernelLogLevel = 'INFO' | 'WARN' | 'ERROR';
/** 写 desktop-kernel.log 的回调（SPAWN/STDOUT/STDERR/EXIT/BOOT/READY/TIMEOUT/STOP） */
export type KernelLogSink = (level: KernelLogLevel, scope: string, message: string, detail?: unknown) => void;

/** 校验历史过渡开关：未设置、空值或 rust 放行；显式设为 ts 时明确报错（TS 内核已移除），不静默忽略。 */
export function resolveKernelMode(env: NodeJS.ProcessEnv = process.env): 'rust' {
  const raw = env[KERNEL_MODE_ENV];
  const value = (raw ?? '').trim().toLowerCase();
  if (value === '' || value === 'rust') return 'rust';
  if (value === 'ts') {
    throw new Error(`TS 内核已移除，请取消设置环境变量 ${KERNEL_MODE_ENV}（当前为 "${raw}"）`);
  }
  throw new Error(`环境变量 ${KERNEL_MODE_ENV} 只能留空或设为 rust（TS 内核已移除），当前为 "${raw}"`);
}

// ---------------------------------------------------------------------------
// 端口与健康检查（两条路径共用）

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

const TOKEN_PATTERN = /^[A-Za-z0-9_-]{43}$/;

export function isValidSessionToken(token: unknown): token is string {
  return typeof token === 'string' && TOKEN_PATTERN.test(token);
}

// ---------------------------------------------------------------------------
// 时限

export interface KernelTimings {
  /** 从启动到 /api/health 通过的总时限 */
  readyTimeoutMs: number;
  /** 拿到令牌后轮询 /api/health 的间隔 */
  healthPollMs: number;
  /** 单次 /api/health 请求的时限 */
  healthRequestTimeoutMs: number;
  /** Rust：轮询 ready 文件的间隔 */
  readyFilePollMs: number;
  /** stop() 等内核自己退出的时间，到点强杀 */
  stopGraceMs: number;
  /** Rust 在 POSIX 上到这个时刻补发一次 SIGTERM；null 表示不发（Windows、TS） */
  stopSigtermAtMs: number | null;
  /** 强杀后再等 exit 事件的时间（TS 为 0：发完 SIGKILL 立即返回，与抽出前相同） */
  killWaitMs: number;
}

/**
 * 就绪时限 30 秒（Windows 负载下冷启动实测约 9–10.5 秒，且杀软首次扫描可能更慢）。
 * 关闭：关 stdin 后最多 10 秒，POSIX 上 8 秒时补一次 SIGTERM。
 */
export function defaultKernelTimings(platform: NodeJS.Platform = process.platform): KernelTimings {
  return {
    healthPollMs: 150,
    healthRequestTimeoutMs: 600,
    readyFilePollMs: 50,
    readyTimeoutMs: 30_000,
    stopGraceMs: 10_000,
    stopSigtermAtMs: platform === 'win32' ? null : 8000,
    killWaitMs: 2000,
  };
}

// ---------------------------------------------------------------------------
// 启动计划

export interface KernelSpawnPlan {
  command: string;
  /** 不含 `--ready-file`、`--exit-when-stdin-closes`，由启动器追加 */
  args: string[];
  cwd: string;
  env: NodeJS.ProcessEnv;
  /** 写进 SPAWN 日志的明细 */
  logDetail: Record<string, unknown>;
}

/**
 * Rust 内核：直接执行二进制，不需要 Node（内核在 Windows 上以 `node <script>` 启动 npm 装的 CLI，
 * 所以 PATH 里仍要有 Node，靠 shellEnv 的 PATH）。
 * 历史开关变量和 ELECTRON_RUN_AS_NODE 不传给内核，免得再传到 worker。
 */
export function buildRustKernelPlan(input: {
  bin: string;
  port: number;
  shellEnv: NodeJS.ProcessEnv;
  workspaceDir: string;
  uiDistDir?: string;
}): KernelSpawnPlan {
  const { bin, port, shellEnv, workspaceDir, uiDistDir } = input;
  const env: NodeJS.ProcessEnv = {
    ...shellEnv,
    HOST: '127.0.0.1',
    PORT: String(port),
    AGENT_OFFICE_WORKSPACE: workspaceDir,
    ...(uiDistDir ? { AGENT_OFFICE_UI_DIST: uiDistDir } : {}),
  };
  delete env.ELECTRON_RUN_AS_NODE;
  delete env[KERNEL_MODE_ENV];
  delete env[KERNEL_BIN_ENV];
  return {
    command: bin,
    args: [],
    cwd: path.dirname(bin),
    env,
    logDetail: { mode: 'rust', command: bin, uiDistDir: uiDistDir ?? null, workspaceDir },
  };
}

/** spawn 选项：子进程一律不弹窗口，带 stdin 管道用于优雅停机 */
export function kernelSpawnOptions(plan: KernelSpawnPlan): SpawnOptions {
  return {
    cwd: plan.cwd,
    env: plan.env,
    stdio: ['pipe', 'pipe', 'pipe'],
    windowsHide: true,
  };
}

// ---------------------------------------------------------------------------
// Rust 二进制的位置

export function rustKernelBinaryName(platform: NodeJS.Platform = process.platform): string {
  return platform === 'win32' ? 'agentflagship-kernel.exe' : 'agentflagship-kernel';
}

/** 打包后 Rust 内核二进制所在的资源子目录（resources/kernel/） */
export const PACKAGED_RUST_KERNEL_DIR = 'kernel';

export type RustKernelBinaryResolution = { bin: string } | { error: string };

/**
 * 找 Rust 内核二进制：
 * - 打包态：`<resourcesPath>/kernel/agentflagship-kernel[.exe]`，不看 AF_KERNEL_BIN。
 * - 开发态：`AF_KERNEL_BIN`（显式覆盖，相对路径按 cwd 解析；指定了却不存在就报错，不再往下找），
 *   否则 `<repoRoot>/target/release/agentflagship-kernel[.exe]`（设了 CARGO_TARGET_DIR 就在那里面找，和 cargo 一致）。
 *   不回退到 `target/debug`，免得拿到旧版本而不自知。
 */
export function resolveRustKernelBinary(input: {
  packaged: boolean;
  resourcesPath?: string;
  repoRoot: string;
  env?: NodeJS.ProcessEnv;
  platform?: NodeJS.Platform;
  exists?: (file: string) => boolean;
}): RustKernelBinaryResolution {
  const platform = input.platform ?? process.platform;
  const exists = input.exists ?? ((file: string) => fs.existsSync(file));
  const name = rustKernelBinaryName(platform);
  if (input.packaged) {
    const bin = path.join(input.resourcesPath ?? '', PACKAGED_RUST_KERNEL_DIR, name);
    if (exists(bin)) return { bin };
    return {
      error: `找不到 AgentFlagship 后台程序（${bin}）。安装可能不完整，或被杀毒软件隔离了。请重新安装，或在杀毒软件里恢复这个文件。`,
    };
  }
  const override = (input.env ?? process.env)[KERNEL_BIN_ENV]?.trim();
  if (override) {
    const bin = path.resolve(override);
    if (exists(bin)) return { bin };
    return { error: `${KERNEL_BIN_ENV} 指向的 Rust 内核不存在: ${bin}` };
  }
  const bin = path.join(path.resolve(input.repoRoot, (input.env ?? process.env).CARGO_TARGET_DIR || 'target'), 'release', name);
  if (exists(bin)) return { bin };
  return {
    error: `未找到 Rust 内核二进制: ${bin}。请先运行 cargo build --release -p agentflagship-kernel，或用 ${KERNEL_BIN_ENV} 指定路径。`,
  };
}

// ---------------------------------------------------------------------------
// ready 文件与失败提示（Rust）

export type ReadyFileState =
  | { state: 'absent' }
  | { state: 'ready'; token: string }
  | { state: 'invalid'; reason: string };

/**
 * 读 Rust 内核写的 ready 文件（`{"type":"kernel-ready","port":…,"token":…}`，先写临时文件再 rename，
 * 所以读到的要么没有、要么完整）。Windows 上 rename 瞬间可能读到 EBUSY/EPERM，按“还没有”处理。
 */
export function readReadyFile(file: string, port: number): ReadyFileState {
  let text: string;
  try {
    text = fs.readFileSync(file, 'utf8');
  } catch {
    return { state: 'absent' };
  }
  let message: { type?: unknown; port?: unknown; token?: unknown };
  try {
    message = JSON.parse(text) as typeof message;
  } catch {
    return { state: 'invalid', reason: '不是 JSON' };
  }
  if (!message || message.type !== 'kernel-ready') return { state: 'invalid', reason: 'type 不是 kernel-ready' };
  if (message.port !== port) return { state: 'invalid', reason: `端口 ${String(message.port)} 与启动时的 ${port} 不符` };
  if (!isValidSessionToken(message.token)) return { state: 'invalid', reason: '令牌格式不对' };
  return { state: 'ready', token: message.token };
}

/** Rust 内核 bind 失败时 stderr 里的稳定关键字（main.rs 的 fail_start） */
export const RUST_BIND_FAILURE_MARK = '无法监听 127.0.0.1';

/**
 * 把 Rust 内核的启动失败翻成用户看得懂的一句话；认不出时返回 null，沿用原文和日志尾部。
 * 关键字以 crates/kernel/src/main.rs（fail_start）和 db.rs 的文案为准。
 */
export function describeRustStartFailure(input: {
  tail: string;
  spawnErrorCode?: string;
  timedOut?: boolean;
}): string | null {
  if (input.spawnErrorCode) {
    return `无法运行 AgentFlagship 后台程序（${input.spawnErrorCode}）。安装可能不完整，或被杀毒软件隔离了。请重新安装，或在杀毒软件里恢复这个文件。`;
  }
  const tail = input.tail;
  if (tail.includes('高于本内核支持的版本')) {
    return '你的数据是更新版本的 AgentFlagship 创建的，这个版本不能打开。请安装新版本。数据没有被改动。';
  }
  if (tail.includes('升级前备份失败')) {
    return '升级数据前的备份没有成功（磁盘空间或权限）。数据没有被改动。请检查磁盘后重试。';
  }
  if (tail.includes('历史数据库正被另一个程序占用')) {
    return '数据正被另一个程序占用（通常是另一个 AgentFlagship 后台程序正在准备数据）。请稍等片刻再打开。';
  }
  if (tail.includes(RUST_BIND_FAILURE_MARK)) {
    return '本机端口被占用，后台服务启动失败。请关闭占用端口的程序后重试。';
  }
  if (input.timedOut) {
    return '若装有杀毒软件，首次启动可能较慢，请重试。';
  }
  return null;
}

const KERNEL_STDERR_START_PREFIX = /^\[AgentFlagship Kernel\]\s*启动失败:\s*/;

export const ALREADY_RUNNING_SUMMARY_LINE =
  '这个数据目录已经有一个 AgentFlagship 内核在运行，所以这次没有启动。';
export const OWN_PREVIOUS_STILL_EXITING_SUMMARY_LINE =
  '上一次的后台服务还没有完全退出，所以这次没有启动。';

/**
 * 从内核 stderr 中提取退出码 20 时内核给出的说明原话（只转述带 `[AgentFlagship Kernel] 启动失败:` 前缀的那一行）。
 * 没有带该前缀的行时返回 null，不退而取无关的最后一行；也不用于判断是否属于退出码 20（判断仅看退出码 KERNEL_EXIT_ALREADY_RUNNING）。
 */
export function extractKernelAlreadyRunningMessage(stderrLines: readonly string[]): string | null {
  const cleaned = stderrLines.map((line) => line.trim()).filter(Boolean);
  const preferred = [...cleaned].reverse().find((line) => KERNEL_STDERR_START_PREFIX.test(line));
  if (!preferred) return null;
  const stripped = preferred.replace(KERNEL_STDERR_START_PREFIX, '').trim();
  return stripped || null;
}

export function formatAlreadyRunningErrorMessage(
  kernelMessage: string | null,
  ownPreviousStillExiting = false,
): string {
  const summary = ownPreviousStillExiting
    ? OWN_PREVIOUS_STILL_EXITING_SUMMARY_LINE
    : ALREADY_RUNNING_SUMMARY_LINE;
  if (kernelMessage) {
    return `${summary}\n${kernelMessage}`;
  }
  return summary;
}

export interface KernelStartErrorOptions {
  bindFailed?: boolean;
  alreadyRunning?: boolean;
  ownPreviousStillExiting?: boolean;
  exitCode?: number | null;
  kernelMessage?: string | null;
}

export class KernelStartError extends Error {
  readonly bindFailed: boolean;
  readonly alreadyRunning: boolean;
  /** 退出码 20 且桌面端自己上一个内核的退出尚未被确认时为 true */
  readonly ownPreviousStillExiting: boolean;
  readonly exitCode: number | null;
  /** 仅在 alreadyRunning 为 true 时保存内核 stderr 给出的原话（内核没说则为 null） */
  readonly kernelMessage: string | null;

  constructor(message: string, options: KernelStartErrorOptions = {}) {
    super(message);
    this.name = 'KernelStartError';
    this.bindFailed = options.bindFailed ?? false;
    this.alreadyRunning = options.alreadyRunning ?? false;
    this.ownPreviousStillExiting = options.ownPreviousStillExiting ?? false;
    this.exitCode = options.exitCode ?? null;
    this.kernelMessage = options.kernelMessage ?? null;
  }
}

export function isKernelAlreadyRunningError(
  err: unknown,
): err is KernelStartError & { alreadyRunning: true } {
  return err instanceof KernelStartError && err.alreadyRunning;
}

// ---------------------------------------------------------------------------
// 启动器

export type KernelStopOutcome =
  | { how: 'not-running' }
  | {
      /** exited：按礼貌方式自己退出；sigterm：补发 SIGTERM 后退出；killed：到点强杀 */
      how: 'exited' | 'sigterm' | 'killed';
      code: number | null;
      signal: NodeJS.Signals | null;
      elapsedMs: number;
    };

export interface KernelLauncherOptions {
  log: KernelLogSink;
  /** 覆盖时限（测试用） */
  timings?: Partial<KernelTimings>;
  /** Rust ready 目录的上级，默认系统临时目录 */
  tmpDir?: string;
  platform?: NodeJS.Platform;
  /** 删除 ready 目录（测试用，模拟删除失败） */
  removeDir?: (dir: string) => void;
  /** 启动子进程的实现（默认 node:child_process.spawn；测试替身用） */
  spawn?: (command: string, args: readonly string[], options: SpawnOptions) => ChildProcess;
}

interface TrackedChild {
  proc: ChildProcess;
  exited: boolean;
  stopping: Promise<KernelStopOutcome> | null;
  stopCompleted: boolean;
}

export interface KernelStartRequest {
  preferredPort: number;
  /** 端口选定后生成启动计划 */
  plan: (port: number) => KernelSpawnPlan;
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

function removeDirTree(dir: string): void {
  fs.rmSync(dir, { recursive: true, force: true, maxRetries: 3, retryDelay: 50 });
}

/**
 * 单行拼行缓冲上限（按 JS UTF-16 码元数计，64 * 1024 = 65536 个码元）。
 * 按 V8 字符串内部表示，单行缓冲上限约 64 KiB（拉丁/ASCII）至 128 KiB（UTF-16）。
 */
export const MAX_LINE_BUFFER_CHARS = 64 * 1024;

export interface LineSplitter {
  push: (chunk: Buffer | string) => void;
  flush: () => void;
  /** 当前尚未交出的缓冲长度（UTF-16 码元数），只读 */
  pendingLength: () => number;
}

/**
 * 按换行符增量重组子进程 stdout/stderr 的行，并用 StringDecoder 处理跨 chunk 的多字节 UTF-8 字符。
 * 避免 Rust 未缓冲 stderr（如 eprintln! 分多次 write 写出前缀与正文）在高负载下被拆成残缺行。
 * 当连续无换行的内容超过 maxChars（默认 MAX_LINE_BUFFER_CHARS）时，按上限切分并交出，
 * 且切分点绝不落在 UTF-16 代理对（surrogate pair）中间，保证不丢内容、不产生乱码。
 */
export function createLineSplitter(
  onLine: (line: string) => void,
  maxChars: number = MAX_LINE_BUFFER_CHARS,
): LineSplitter {
  const limit = Math.max(2, Math.floor(maxChars));
  const decoder = new StringDecoder('utf8');
  let pending = '';
  const emitLine = (raw: string) => {
    const trimmed = raw.replace(/\r$/, '').trimEnd();
    if (trimmed) onLine(trimmed);
  };
  const emitForcedChunk = (raw: string) => {
    if (raw) onLine(raw);
  };
  const drain = () => {
    while (pending.length > 0) {
      const newlineIdx = pending.indexOf('\n');
      if (newlineIdx !== -1 && newlineIdx <= limit) {
        emitLine(pending.slice(0, newlineIdx));
        pending = pending.slice(newlineIdx + 1);
        continue;
      }
      if (pending.length > limit) {
        let cut = limit;
        // 切点前一个码元若是高代理（0xD800–0xDBFF），退回 1 个码元避免把代理对拦腰切断
        const lastCode = pending.charCodeAt(cut - 1);
        if (cut > 1 && lastCode >= 0xd800 && lastCode <= 0xdbff) {
          cut -= 1;
        }
        emitForcedChunk(pending.slice(0, cut));
        pending = pending.slice(cut);
        continue;
      }
      break;
    }
  };
  return {
    push(chunk: Buffer | string) {
      pending += typeof chunk === 'string' ? chunk : decoder.write(chunk);
      drain();
    },
    flush() {
      const rest = decoder.end();
      if (rest) pending += rest;
      drain();
      if (!pending) return;
      emitLine(pending);
      pending = '';
    },
    pendingLength() {
      return pending.length;
    },
  };
}

/**
 * 管一个 Rust 内核子进程的生命周期。对外接口与 KernelProcessManager 相同
 * （start/stop/getSessionToken/getPort/getRecentLogs/onUnexpectedExit），只是退出回调给原始的 code/signal。
 */
export class KernelLauncher {
  /** 已就绪的内核意外退出时调用（主动 stop 不会触发） */
  onUnexpectedExit?: (code: number | null, signal: NodeJS.Signals | null) => void;

  private readonly options: KernelLauncherOptions;
  private child: ChildProcess | null = null;
  private currentTracked: TrackedChild | null = null;
  /** 桌面端自己启动过、但尚未收到 exit（或 spawn error）确认退出的子进程 */
  private readonly unconfirmedChildren = new Set<TrackedChild>();
  private readyDir: string | null = null;
  private managed = false;
  private sessionToken?: string;
  private readyChild: ChildProcess | null = null;
  private activePort = 3001;
  private recentLogs: string[] = [];

  constructor(options: KernelLauncherOptions) {
    this.options = options;
  }

  timings(): KernelTimings {
    return { ...defaultKernelTimings(this.options.platform), ...this.options.timings };
  }

  getSessionToken(): string {
    if (!this.child || !this.sessionToken) throw new Error('内核尚未连接');
    return this.sessionToken;
  }

  getPort(): number {
    return this.activePort;
  }

  /** 当前内核子进程的 PID（没有就是 undefined） */
  getPid(): number | undefined {
    return this.child?.pid;
  }

  getRecentLogs(): string {
    return this.recentLogs.join('\n');
  }

  /**
   * 删掉 Rust 的 ready 目录（里面的 ready 文件带访问令牌）。读到令牌后立即删，启动失败、超时、
   * 内核退出、stop() 也删。删不掉不影响启动，只记一条 WARN（目录本身只有当前用户能进）。
   */
  private discardReadyDir(dir: string | null, when: string): void {
    if (!dir) return;
    if (this.readyDir === dir) this.readyDir = null;
    try {
      (this.options.removeDir ?? removeDirTree)(dir);
    } catch (error) {
      this.options.log('WARN', 'READY_FILE', `无法删除就绪文件目录（${when}）: ${dir}`, error);
    }
  }

  private appendLogLine(source: 'STDOUT' | 'STDERR', line: string): void {
    const trimmed = line.trimEnd();
    if (!trimmed) return;
    this.recentLogs.push(trimmed);
    if (this.recentLogs.length > 60) {
      this.recentLogs.splice(0, this.recentLogs.length - 60);
    }
    this.options.log(source === 'STDERR' ? 'WARN' : 'INFO', source, trimmed);
  }

  private trackChild(proc: ChildProcess): TrackedChild {
    const tracked: TrackedChild = {
      proc,
      exited: proc.exitCode !== null || proc.signalCode !== null,
      stopping: null,
      stopCompleted: false,
    };
    if (!tracked.exited) {
      this.unconfirmedChildren.add(tracked);
      const markExited = () => {
        tracked.exited = true;
        this.unconfirmedChildren.delete(tracked);
      };
      proc.once('exit', markExited);
      proc.on('error', () => {
        // 只有从未拿到 pid（进程没起来）的 error 才算已退出；已有 pid 时的 error（如 kill/send 失败）进程可能仍活着。
        if (proc.pid == null) {
          markExited();
        }
      });
    }
    return tracked;
  }

  private hasUnconfirmedOwnChild(exclude?: ChildProcess): boolean {
    for (const tracked of this.unconfirmedChildren) {
      if (tracked.proc === exclude) continue;
      if (tracked.proc.exitCode !== null || tracked.proc.signalCode !== null) {
        tracked.exited = true;
        this.unconfirmedChildren.delete(tracked);
        continue;
      }
      if (!tracked.exited) return true;
    }
    return false;
  }

  private async stopTracked(tracked: TrackedChild, readyDir: string | null): Promise<KernelStopOutcome> {
    const proc = tracked.proc;
    // 只凭 exit 事件 / exitCode / signalCode 确认进程已退出，不把 proc.killed 当成“已退出”。
    if (tracked.exited || proc.exitCode !== null || proc.signalCode !== null) {
      tracked.exited = true;
      this.unconfirmedChildren.delete(tracked);
      this.discardReadyDir(readyDir, '停止');
      return { how: 'not-running' };
    }
    if (tracked.stopping) {
      const outcome = await tracked.stopping;
      this.discardReadyDir(readyDir, '停止');
      return outcome;
    }
    const stopping = stopByClosingStdin(proc, this.timings()).then((outcome) => {
      tracked.stopCompleted = true;
      if (proc.exitCode !== null || proc.signalCode !== null) {
        tracked.exited = true;
        this.unconfirmedChildren.delete(tracked);
      }
      this.discardReadyDir(readyDir, '停止');
      this.options.log(
        outcome.how === 'killed' ? 'WARN' : 'INFO',
        'STOP',
        `内核已停止（${outcome.how}，${outcome.elapsedMs} ms，code=${outcome.code ?? 'null'}, signal=${outcome.signal ?? 'null'}）`,
        { pid: proc.pid },
      );
      return outcome;
    });
    tracked.stopping = stopping;
    return stopping;
  }

  /**
   * 起新内核之前，先等桌面端自己上一个内核的退出被确认（沿用现有停止时限，不新增更长时限、不加重试循环）。
   */
  private async waitForPreviousExit(): Promise<void> {
    if (this.currentTracked) {
      await this.stop();
    }
    for (const pending of [...this.unconfirmedChildren]) {
      if (pending.exited || pending.proc.exitCode !== null || pending.proc.signalCode !== null) {
        pending.exited = true;
        this.unconfirmedChildren.delete(pending);
        continue;
      }
      if (pending.stopping) {
        await pending.stopping;
      } else if (!pending.stopCompleted) {
        await this.stopTracked(pending, null);
      }
    }
  }

  async start(request: KernelStartRequest): Promise<KernelStartResult> {
    await this.waitForPreviousExit();
    const port = await findAvailablePort(request.preferredPort);
    try {
      return await this.startOnPort(request, port);
    } catch (error) {
      // 探测和内核 bind 之间端口被别人抢走：换一个端口重试一次；
      // 退出码 20（数据目录已有内核在运行）不是端口问题，绝不换端口重试。
      if (!(error instanceof KernelStartError) || error.alreadyRunning || !error.bindFailed) throw error;
      const retryPort = await findAvailablePort(port + 1);
      this.options.log('WARN', 'BOOT', `端口 ${port} 被占用，改用 ${retryPort} 重试一次`);
      return this.startOnPort(request, retryPort);
    }
  }

  private async startOnPort(request: KernelStartRequest, port: number): Promise<KernelStartResult> {
    const plan = request.plan(port);
    const timings = this.timings();
    const log = this.options.log;
    const hadUnconfirmedOwnChild = this.hasUnconfirmedOwnChild();

    // 私有目录：POSIX 下 mkdtemp 建的是 0700；Windows 下 %TEMP% 在用户目录里，靠 ACL。
    const readyDir = fs.mkdtempSync(path.join(this.options.tmpDir ?? os.tmpdir(), 'af-ready-'));
    const readyFile = path.join(readyDir, 'ready.json');
    const args = [...plan.args, '--ready-file', readyFile, '--exit-when-stdin-closes'];

    this.recentLogs = [];
    log('INFO', 'SPAWN', `启动调度内核 port=${port}`, plan.logDetail);
    const spawnImpl = this.options.spawn ?? spawn;
    const child = spawnImpl(plan.command, args, kernelSpawnOptions(plan));
    const tracked = this.trackChild(child);
    this.child = child;
    this.currentTracked = tracked;
    this.readyDir = readyDir;
    this.managed = true;
    this.activePort = port;

    let earlyExitError: string | null = null;
    let earlyExitCode: number | null = null;
    let spawnErrorCode: string | undefined;
    const stderrLines: string[] = [];
    const stdoutSplitter = createLineSplitter((line) => {
      this.appendLogLine('STDOUT', line);
    });
    const stderrSplitter = createLineSplitter((line) => {
      this.appendLogLine('STDERR', line);
      stderrLines.push(line);
      if (stderrLines.length > 60) stderrLines.shift();
    });
    // 'exit' can come before the last stderr chunk; 'close' comes after the pipes are drained.
    const streamsClosed = new Promise<void>((resolve) =>
      child.once('close', () => {
        stdoutSplitter.flush();
        stderrSplitter.flush();
        resolve();
      }),
    );
    this.sessionToken = undefined;
    child.on('error', (error: NodeJS.ErrnoException) => {
      spawnErrorCode = error?.code ?? 'UNKNOWN';
      earlyExitError = `内核子进程启动失败（${spawnErrorCode}）`;
    });
    // 内核先退出时管道会断，关 stdin 的写端报 EPIPE；这里吞掉，退出由 exit 事件处理。
    child.stdin?.on('error', () => {});
    child.stdout?.on('data', (buf: Buffer | string) => {
      stdoutSplitter.push(buf);
    });
    child.stdout?.once('end', () => stdoutSplitter.flush());
    child.stderr?.on('data', (buf: Buffer | string) => {
      stderrSplitter.push(buf);
    });
    child.stderr?.once('end', () => stderrSplitter.flush());
    child.once('exit', (code, signal) => {
      this.discardReadyDir(readyDir, '内核退出');
      if (this.child !== child) return;
      const wasReady = this.readyChild === child;
      this.readyChild = null;
      this.sessionToken = undefined;
      log(
        this.managed ? 'ERROR' : 'INFO',
        'EXIT',
        `Kernel 进程退出 (code=${code ?? 'null'}, signal=${signal ?? 'null'}, managed=${this.managed})`
      );
      if (this.managed) {
        earlyExitCode = code;
        earlyExitError = `Kernel 进程意外退出 (code=${code ?? 'null'}, signal=${signal ?? 'null'})`;
      }
      this.child = null;
      if (this.currentTracked === tracked) this.currentTracked = null;
      if (this.managed && wasReady) this.onUnexpectedExit?.(code, signal);
    });

    const fail = (
      message: string,
      options: { timedOut?: boolean; bindFailed?: boolean; exitCode?: number | null } = {},
    ): KernelStartError => {
      const tail = this.getRecentLogs();
      const hint = describeRustStartFailure({ tail, spawnErrorCode, timedOut: options.timedOut });
      return new KernelStartError(
        `${hint ? `${hint}\n` : ''}${message}${tail ? `\n${tail}` : ''}`,
        { bindFailed: options.bindFailed ?? false, exitCode: options.exitCode ?? null },
      );
    };

    // 等内核写出 ready 文件，再轮询 /api/health 就绪
    const deadline = Date.now() + timings.readyTimeoutMs;
    while (Date.now() < deadline) {
      if (earlyExitError) {
        // 提示和端口重试都看 stderr 的最后几行，先等管道读完（最多 1 秒）。
        await Promise.race([streamsClosed, sleep(1000)]);
        stdoutSplitter.flush();
        stderrSplitter.flush();
        const tail = this.getRecentLogs();
        // 只有 spawn 失败（没有 exit）时子进程还挂在这里；清掉，免得 stop() 去等一个不存在的进程。
        if (this.child === child) this.child = null;
        if (this.currentTracked === tracked) this.currentTracked = null;
        this.discardReadyDir(readyDir, '启动失败');
        // 认 20 只看退出码，不靠比对 stderr 里的中文；stderr 仅用于提取要转述给用户的那句话。
        if (earlyExitCode === KERNEL_EXIT_ALREADY_RUNNING) {
          const kernelMessage = extractKernelAlreadyRunningMessage(stderrLines);
          const ownPreviousStillExiting = hadUnconfirmedOwnChild || this.hasUnconfirmedOwnChild(child);
          const message = formatAlreadyRunningErrorMessage(kernelMessage, ownPreviousStillExiting);
          log('WARN', 'BOOT', message, tail);
          throw new KernelStartError(message, {
            bindFailed: false,
            alreadyRunning: true,
            ownPreviousStillExiting,
            exitCode: earlyExitCode,
            kernelMessage,
          });
        }
        log('ERROR', 'BOOT', earlyExitError, tail);
        throw fail(earlyExitError, { bindFailed: tail.includes(RUST_BIND_FAILURE_MARK), exitCode: earlyExitCode });
      }
      if (!this.sessionToken && this.child === child) {
        const ready = readReadyFile(readyFile, port);
        if (ready.state === 'ready') {
          this.sessionToken = ready.token;
          // 令牌已在内存里：文件不再留在磁盘上。
          this.discardReadyDir(readyDir, '已读取');
        } else if (ready.state === 'invalid') {
          const message = `内核写出的就绪文件内容无效（${ready.reason}）`;
          await this.stop();
          log('ERROR', 'BOOT', message, this.getRecentLogs());
          throw fail(message);
        }
      }
      if (this.sessionToken && await isPortHealthy(port, this.sessionToken, timings.healthRequestTimeoutMs) &&
          this.child === child) {
        log('INFO', 'READY', `内核就绪 http://127.0.0.1:${port}`);
        this.readyChild = child;
        return {
          port,
          baseUrl: `http://127.0.0.1:${port}`,
          managed: true,
        };
      }
      await sleep(!this.sessionToken ? timings.readyFilePollMs : timings.healthPollMs);
    }

    await this.stop();
    const tail = this.getRecentLogs();
    log('ERROR', 'TIMEOUT', `启动 AgentFlagship 调度内核超时（端口 ${port}）`, tail);
    throw fail(`启动 AgentFlagship 调度内核超时（端口 ${port}）`, { timedOut: true });
  }

  async stop(): Promise<KernelStopOutcome> {
    this.sessionToken = undefined;
    const tracked = this.currentTracked;
    const readyDir = this.readyDir;
    this.managed = false;
    this.readyChild = null;
    this.child = null;
    this.currentTracked = null;
    if (tracked) {
      return this.stopTracked(tracked, readyDir);
    }
    this.discardReadyDir(readyDir, '停止');
    let lastOutcome: KernelStopOutcome = { how: 'not-running' };
    for (const pending of [...this.unconfirmedChildren]) {
      if (pending.stopping) {
        lastOutcome = await pending.stopping;
      }
    }
    return lastOutcome;
  }
}

/**
 * Rust：关 stdin（`--exit-when-stdin-closes`），内核走完整收尾后自己退出；
 * POSIX 上到 stopSigtermAtMs 补一次 SIGTERM（同样走收尾）；到 stopGraceMs 强杀，
 * 再等 killWaitMs 收 exit 事件。Windows 上不发 SIGTERM：那就是 TerminateProcess。
 */
function stopByClosingStdin(proc: ChildProcess, timings: KernelTimings): Promise<KernelStopOutcome & { how: 'exited' | 'sigterm' | 'killed' }> {
  const startedAt = Date.now();
  return new Promise((resolve) => {
    let settled = false;
    let how: 'exited' | 'sigterm' | 'killed' = 'exited';
    const timers: NodeJS.Timeout[] = [];
    const finish = (code: number | null, signal: NodeJS.Signals | null) => {
      if (settled) return;
      settled = true;
      for (const timer of timers) clearTimeout(timer);
      resolve({ how, code, signal, elapsedMs: Date.now() - startedAt });
    };
    proc.once('exit', (code, signal) => finish(code, signal));

    if (timings.stopSigtermAtMs !== null && timings.stopSigtermAtMs < timings.stopGraceMs) {
      timers.push(setTimeout(() => {
        how = 'sigterm';
        try {
          proc.kill('SIGTERM');
        } catch {
          // ignore
        }
      }, timings.stopSigtermAtMs));
    }
    timers.push(setTimeout(() => {
      how = 'killed';
      try {
        proc.kill('SIGKILL');
      } catch {
        // ignore
      }
      timers.push(setTimeout(() => finish(null, null), timings.killWaitMs));
    }, timings.stopGraceMs));

    try {
      proc.stdin?.end();
    } catch {
      // 管道已断：进程要么已退出，要么到点强杀
    }
  });
}
