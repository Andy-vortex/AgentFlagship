/**
 * 怎么启动内核、怎么知道它就绪、怎么关掉它。两种实现：
 *
 * - `rust`（默认）：直接执行 Rust 内核二进制，带 `--ready-file`、`--exit-when-stdin-closes`；
 *   就绪看 ready 文件，关闭时先关 stdin 让内核自己收尾（子进程组、数据库、收容），
 *   最多等 10 秒再强杀。Windows 上 `kill()` 就是 TerminateProcess，内核的清理一步都不会跑，
 *   所以这条路径绝不先发信号。
 * - `ts`（显式回退）：用 Node 跑 `packages/kernel` 的 JS 入口，经 Node IPC 收 `kernel-ready`，
 *   关闭时 SIGTERM，3 秒后 SIGKILL。行为与抽出之前的 kernel-manager.ts 相同。
 *
 * 选择开关是环境变量 `AF_DESKTOP_KERNEL=ts|rust`（不设即 `rust`），保留到删除 TS 内核为止。
 * 崩溃自动重启的策略在 kernel-restart.ts，两条路径共用。
 *
 * 本文件不 import electron，也不 import 本包的其他模块，node:test 可以直接加载。
 */
import { spawn, type ChildProcess, type SpawnOptions } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';

export type KernelMode = 'ts' | 'rust';

/** 过渡开关：选哪个内核 */
export const KERNEL_MODE_ENV = 'AF_DESKTOP_KERNEL';
/** 开发态显式指定 Rust 内核二进制（调试用） */
export const KERNEL_BIN_ENV = 'AF_KERNEL_BIN';

export interface KernelStartResult {
  port: number;
  baseUrl: string;
  managed: boolean;
}

export type KernelLogLevel = 'INFO' | 'WARN' | 'ERROR';
/** 写 desktop-kernel.log 的回调；scope 与抽出前相同（SPAWN/STDOUT/STDERR/EXIT/BOOT/READY/TIMEOUT），Rust 另有 STOP */
export type KernelLogSink = (level: KernelLogLevel, scope: string, message: string, detail?: unknown) => void;

/** 读开关。不设或为空时是 `rust`；其他值报错，免得拼错时悄悄落回默认值。 */
export function resolveKernelMode(env: NodeJS.ProcessEnv = process.env): KernelMode {
  const raw = env[KERNEL_MODE_ENV];
  const value = (raw ?? '').trim().toLowerCase();
  if (value === '' || value === 'rust') return 'rust';
  if (value === 'ts') return 'ts';
  throw new Error(`环境变量 ${KERNEL_MODE_ENV} 只能是 ts 或 rust，当前为 "${raw}"`);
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
 * 就绪时限：TS 保持 15 秒；Rust 放宽到 30 秒（Windows 负载下冷启动实测约 9–10.5 秒，且杀软首次扫描可能更慢，15 秒余量太小）。
 * 关闭：TS 是 SIGTERM 后 3 秒 SIGKILL；Rust 是关 stdin 后最多 10 秒，POSIX 上 8 秒时补一次 SIGTERM。
 */
export function defaultKernelTimings(mode: KernelMode, platform: NodeJS.Platform = process.platform): KernelTimings {
  const shared = { healthPollMs: 150, healthRequestTimeoutMs: 600, readyFilePollMs: 50 };
  if (mode === 'ts') {
    return { ...shared, readyTimeoutMs: 15_000, stopGraceMs: 3000, stopSigtermAtMs: null, killWaitMs: 0 };
  }
  return {
    ...shared,
    readyTimeoutMs: 30_000,
    stopGraceMs: 10_000,
    stopSigtermAtMs: platform === 'win32' ? null : 8000,
    killWaitMs: 2000,
  };
}

// ---------------------------------------------------------------------------
// 启动计划

export interface KernelSpawnPlan {
  mode: KernelMode;
  command: string;
  /** Rust 路径不含 `--ready-file`、`--exit-when-stdin-closes`，由启动器追加 */
  args: string[];
  cwd: string;
  env: NodeJS.ProcessEnv;
  /** 写进 SPAWN 日志的明细 */
  logDetail: Record<string, unknown>;
}

export interface NodeRuntimeChoice {
  command: string;
  extraEnv: Record<string, string>;
}

/** TS 内核：与抽出前的 kernel-manager.ts 逐项相同 */
export function buildTsKernelPlan(input: {
  kernelEntry: string;
  packaged: boolean;
  port: number;
  shellEnv: NodeJS.ProcessEnv;
  nodeRuntime: NodeRuntimeChoice;
  workspaceDir: string;
  uiDistDir?: string;
}): KernelSpawnPlan {
  const { kernelEntry, packaged, port, shellEnv, nodeRuntime, workspaceDir, uiDistDir } = input;
  const env: NodeJS.ProcessEnv = {
    ...shellEnv,
    ...nodeRuntime.extraEnv,
    HOST: '127.0.0.1',
    PORT: String(port),
    AGENT_OFFICE_WORKSPACE: workspaceDir,
    ...(uiDistDir ? { AGENT_OFFICE_UI_DIST: uiDistDir } : {}),
  };
  // Dev workspace exports shared TypeScript sources; the packaged bundle exports compiled JS.
  const args = packaged ? [kernelEntry] : ['--import', 'tsx', kernelEntry];
  return {
    mode: 'ts',
    command: nodeRuntime.command,
    args,
    cwd: path.dirname(path.dirname(kernelEntry)),
    env,
    logDetail: { command: nodeRuntime.command, kernelEntry, uiDistDir: uiDistDir ?? null, workspaceDir },
  };
}

/**
 * Rust 内核：直接执行二进制，不需要 Node（内核在 Windows 上以 `node <script>` 启动 npm 装的 CLI，
 * 所以 PATH 里仍要有 Node，这一点与 TS 相同，靠 shellEnv 的 PATH）。
 * 开关变量和 ELECTRON_RUN_AS_NODE 不传给内核，免得再传到 worker。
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
    mode: 'rust',
    command: bin,
    args: [],
    cwd: path.dirname(bin),
    env,
    logDetail: { mode: 'rust', command: bin, uiDistDir: uiDistDir ?? null, workspaceDir },
  };
}

/** spawn 选项：子进程一律不弹窗口；TS 带 IPC 通道，Rust 要 stdin 管道 */
export function kernelSpawnOptions(plan: KernelSpawnPlan): SpawnOptions {
  return {
    cwd: plan.cwd,
    env: plan.env,
    stdio: plan.mode === 'ts' ? ['ignore', 'pipe', 'pipe', 'ipc'] : ['pipe', 'pipe', 'pipe'],
    windowsHide: true,
  };
}

// ---------------------------------------------------------------------------
// Rust 二进制的位置

export function rustKernelBinaryName(platform: NodeJS.Platform = process.platform): string {
  return platform === 'win32' ? 'agentflagship-kernel.exe' : 'agentflagship-kernel';
}

/**
 * 打包后二进制所在的资源子目录。过渡期（两个内核都进包）是 `kernel-rs`；
 * 删除 TS 内核（D1）时改名为 `kernel`。最终位置由 S3（prepare-bundle 和 extraResources）定，改动只改这里。
 */
export const PACKAGED_RUST_KERNEL_DIR = 'kernel-rs';

export type RustKernelBinaryResolution = { bin: string } | { error: string };

/**
 * 找 Rust 内核二进制：
 * - 打包态：`<resourcesPath>/kernel-rs/agentflagship-kernel[.exe]`，不看 AF_KERNEL_BIN。
 * - 开发态：`AF_KERNEL_BIN`（显式覆盖，相对路径按 cwd 解析；指定了却不存在就报错，不再往下找），
 *   否则 `<repoRoot>/target/release/agentflagship-kernel[.exe]`。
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
  const bin = path.join(input.repoRoot, 'target', 'release', name);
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
  if (tail.includes(RUST_BIND_FAILURE_MARK)) {
    return '本机端口被占用，后台服务启动失败。请关闭占用端口的程序后重试。';
  }
  if (input.timedOut) {
    return '若装有杀毒软件，首次启动可能较慢，请重试。';
  }
  return null;
}

class KernelStartError extends Error {
  readonly bindFailed: boolean;
  constructor(message: string, bindFailed: boolean) {
    super(message);
    this.bindFailed = bindFailed;
  }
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
  /** 覆盖某条路径的时限（测试用） */
  timings?: Partial<Record<KernelMode, Partial<KernelTimings>>>;
  /** Rust ready 目录的上级，默认系统临时目录 */
  tmpDir?: string;
  platform?: NodeJS.Platform;
  /** 删除 ready 目录（测试用，模拟删除失败） */
  removeDir?: (dir: string) => void;
}

export interface KernelStartRequest {
  mode: KernelMode;
  preferredPort: number;
  /** 端口选定后生成启动计划；mode 必须与 request.mode 一致 */
  plan: (port: number) => KernelSpawnPlan;
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

function removeDirTree(dir: string): void {
  fs.rmSync(dir, { recursive: true, force: true, maxRetries: 3, retryDelay: 50 });
}

/**
 * 管一个内核子进程的生命周期。对外接口与抽出前的 KernelProcessManager 相同
 * （start/stop/getSessionToken/getPort/getRecentLogs/onUnexpectedExit），只是退出回调给原始的 code/signal。
 */
export class KernelLauncher {
  /** 已就绪的内核意外退出时调用（主动 stop 不会触发） */
  onUnexpectedExit?: (code: number | null, signal: NodeJS.Signals | null) => void;

  private readonly options: KernelLauncherOptions;
  private child: ChildProcess | null = null;
  private childMode: KernelMode = 'rust';
  private readyDir: string | null = null;
  private managed = false;
  private sessionToken?: string;
  private readyChild: ChildProcess | null = null;
  private activePort = 3001;
  private recentLogs: string[] = [];

  constructor(options: KernelLauncherOptions) {
    this.options = options;
  }

  timings(mode: KernelMode): KernelTimings {
    return { ...defaultKernelTimings(mode, this.options.platform), ...this.options.timings?.[mode] };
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
    this.options.log(source === 'STDERR' ? 'WARN' : 'INFO', source, lines.join('\n'));
  }

  async start(request: KernelStartRequest): Promise<KernelStartResult> {
    const port = await findAvailablePort(request.preferredPort);
    if (request.mode === 'ts') return this.startOnPort(request, port);
    try {
      return await this.startOnPort(request, port);
    } catch (error) {
      // 探测和内核 bind 之间端口被别人抢走：换一个端口重试一次。
      if (!(error instanceof KernelStartError) || !error.bindFailed) throw error;
      const retryPort = await findAvailablePort(port + 1);
      this.options.log('WARN', 'BOOT', `端口 ${port} 被占用，改用 ${retryPort} 重试一次`);
      return this.startOnPort(request, retryPort);
    }
  }

  private async startOnPort(request: KernelStartRequest, port: number): Promise<KernelStartResult> {
    const { mode } = request;
    const plan = request.plan(port);
    if (plan.mode !== mode) throw new Error(`启动计划的内核类型 ${plan.mode} 与开关 ${mode} 不符`);
    const timings = this.timings(mode);
    const log = this.options.log;

    const args = [...plan.args];
    let readyDir: string | null = null;
    let readyFile = '';
    if (mode === 'rust') {
      // 私有目录：POSIX 下 mkdtemp 建的是 0700；Windows 下 %TEMP% 在用户目录里，靠 ACL。
      readyDir = fs.mkdtempSync(path.join(this.options.tmpDir ?? os.tmpdir(), 'af-ready-'));
      readyFile = path.join(readyDir, 'ready.json');
      args.push('--ready-file', readyFile, '--exit-when-stdin-closes');
    }

    this.recentLogs = [];
    log('INFO', 'SPAWN', `启动调度内核 port=${port}`, plan.logDetail);
    const child = spawn(plan.command, args, kernelSpawnOptions(plan));
    this.child = child;
    this.childMode = mode;
    this.readyDir = readyDir;
    this.managed = true;
    this.activePort = port;

    let earlyExitError: string | null = null;
    let spawnErrorCode: string | undefined;
    // 'exit' can come before the last stderr chunk; 'close' comes after the pipes are drained.
    const streamsClosed = new Promise<void>((resolve) => child.once('close', () => resolve()));
    this.sessionToken = undefined;
    child.on('error', (error: NodeJS.ErrnoException) => {
      spawnErrorCode = error?.code ?? 'UNKNOWN';
      earlyExitError = mode === 'ts' ? '内核子进程启动失败' : `内核子进程启动失败（${spawnErrorCode}）`;
    });
    if (mode === 'ts') {
      child.once('message', (message: { type?: string; port?: number; token?: string }) => {
        if (child === this.child && message?.type === 'kernel-ready' && message.port === port &&
            isValidSessionToken(message.token)) {
          this.sessionToken = message.token;
        }
      });
    } else {
      // 内核先退出时管道会断，关 stdin 的写端报 EPIPE；这里吞掉，退出由 exit 事件处理。
      child.stdin?.on('error', () => {});
    }
    child.stdout?.on('data', (buf: Buffer) => {
      this.appendLog('STDOUT', buf.toString('utf8'));
    });
    child.stderr?.on('data', (buf: Buffer) => {
      this.appendLog('STDERR', buf.toString('utf8'));
    });
    child.once('exit', (code, signal) => {
      if (mode === 'rust') this.discardReadyDir(readyDir, '内核退出');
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
        earlyExitError = `Kernel 进程意外退出 (code=${code ?? 'null'}, signal=${signal ?? 'null'})`;
      }
      this.child = null;
      if (this.managed && wasReady) this.onUnexpectedExit?.(code, signal);
    });

    const fail = (message: string, options: { timedOut?: boolean; bindFailed?: boolean } = {}): KernelStartError => {
      const tail = this.getRecentLogs();
      const hint = mode === 'rust'
        ? describeRustStartFailure({ tail, spawnErrorCode, timedOut: options.timedOut })
        : null;
      return new KernelStartError(
        `${hint ? `${hint}\n` : ''}${message}${tail ? `\n${tail}` : ''}`,
        options.bindFailed ?? false,
      );
    };

    // 等内核报到（TS：IPC；Rust：ready 文件），再轮询 /api/health 就绪
    const deadline = Date.now() + timings.readyTimeoutMs;
    while (Date.now() < deadline) {
      if (earlyExitError) {
        // Rust：提示和端口重试都看 stderr 的最后几行，先等管道读完（最多 1 秒）。
        if (mode === 'rust') await Promise.race([streamsClosed, sleep(1000)]);
        const tail = this.getRecentLogs();
        log('ERROR', 'BOOT', earlyExitError, tail);
        if (mode === 'rust') {
          // 只有 spawn 失败（没有 exit）时子进程还挂在这里；清掉，免得 stop() 去等一个不存在的进程。
          if (this.child === child) this.child = null;
          this.discardReadyDir(readyDir, '启动失败');
        }
        throw fail(earlyExitError, { bindFailed: mode === 'rust' && tail.includes(RUST_BIND_FAILURE_MARK) });
      }
      if (mode === 'rust' && !this.sessionToken && this.child === child) {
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
      await sleep(mode === 'rust' && !this.sessionToken ? timings.readyFilePollMs : timings.healthPollMs);
    }

    await this.stop();
    const tail = this.getRecentLogs();
    log('ERROR', 'TIMEOUT', `启动 AgentFlagship 调度内核超时（端口 ${port}）`, tail);
    throw fail(`启动 AgentFlagship 调度内核超时（端口 ${port}）`, { timedOut: true });
  }

  async stop(): Promise<KernelStopOutcome> {
    this.sessionToken = undefined;
    const proc = this.child;
    const mode = this.childMode;
    const readyDir = this.readyDir;
    this.managed = false;
    this.readyChild = null;
    this.child = null;
    if (!proc || proc.killed || proc.exitCode !== null) {
      if (mode === 'rust') this.discardReadyDir(readyDir, '停止');
      return { how: 'not-running' };
    }
    if (mode === 'ts') return stopBySignal(proc, this.timings('ts'));

    const outcome = await stopByClosingStdin(proc, this.timings('rust'));
    this.discardReadyDir(readyDir, '停止');
    this.options.log(
      outcome.how === 'killed' ? 'WARN' : 'INFO',
      'STOP',
      `内核已停止（${outcome.how}，${outcome.elapsedMs} ms，code=${outcome.code ?? 'null'}, signal=${outcome.signal ?? 'null'}）`,
      { pid: proc.pid },
    );
    return outcome;
  }
}

/** TS：SIGTERM，到点 SIGKILL 后立即返回（与抽出前相同） */
function stopBySignal(proc: ChildProcess, timings: KernelTimings): Promise<KernelStopOutcome> {
  const startedAt = Date.now();
  return new Promise<KernelStopOutcome>((resolve) => {
    let settled = false;
    const finish = (how: 'exited' | 'killed', code: number | null, signal: NodeJS.Signals | null) => {
      if (settled) return;
      settled = true;
      resolve({ how, code, signal, elapsedMs: Date.now() - startedAt });
    };

    const forceTimer = setTimeout(() => {
      try {
        proc.kill('SIGKILL');
      } catch {
        // ignore
      }
      finish('killed', null, null);
    }, timings.stopGraceMs);

    proc.once('exit', (code, signal) => {
      clearTimeout(forceTimer);
      finish('exited', code, signal);
    });

    try {
      proc.kill('SIGTERM');
    } catch {
      clearTimeout(forceTimer);
      finish('exited', null, null);
    }
  });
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
