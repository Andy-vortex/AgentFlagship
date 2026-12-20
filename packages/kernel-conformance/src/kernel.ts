import { spawn, type ChildProcess } from 'node:child_process';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, before, type TestContext } from 'node:test';
import { checkClientMessage, checkResponse, checkServerEvent, operation, packageDir, repoRoot } from './contract.js';
import { upgrade, type WsConnection } from './ws-client.js';

/**
 * Every binary name the TypeScript kernel's CLI scanner looks for. Each gets a stub that sits first
 * on PATH, so a scan finds the stub even where a real CLI is installed in a folder the scanner adds
 * on its own (/usr/local/bin, /opt/homebrew/bin).
 */
export const STUB_CLI_NAMES = ['claude', 'codex', 'opencode', 'aider', 'agy', 'grok', 'cursor-agent', 'agent', 'codebuddy', 'cbc',
  'gemini', 'qwen', 'kimi', 'copilot', 'goose', 'amp', 'droid', 'kiro-cli', 'kiro', 'q', 'cline', 'kilo', 'kilocode', 'vibe',
  'auggie', 'cn', 'continue', 'crush', 'openhands', 'acli', 'rovodev'];

const stubScript = path.join(packageDir, 'stubs', 'stub-cli.mjs');
const scriptedStub = path.join(packageDir, 'stubs', 'scripted-cli.mjs');
const tsDefaultCommand = [process.execPath, '--import', 'tsx', path.join(repoRoot, 'packages', 'kernel', 'src', 'index.ts')];

/** Optional features supported by this repository's default Rust kernel. */
export const DEFAULT_RUST_FEATURES = ['exit-when-stdin-closes', 'world', 'process-containment'] as const;

export function rustKernelBinaryPath(platform: NodeJS.Platform = process.platform): string {
  const name = platform === 'win32' ? 'agentflagship-kernel.exe' : 'agentflagship-kernel';
  return path.join(repoRoot, 'target', 'release', name);
}

/** True when the suite was explicitly pointed back to this repo's TypeScript kernel via AO_KERNEL_MODE=ts. */
export function isTypeScriptKernel(env: NodeJS.ProcessEnv = process.env): boolean {
  if (env.AO_KERNEL_CMD) return false;
  const raw = env.AO_KERNEL_MODE;
  const mode = (raw ?? '').trim().toLowerCase();
  if (mode === '' || mode === 'rust') return false;
  if (mode === 'ts') return true;
  throw new Error(`AO_KERNEL_MODE must be "rust" or "ts", got ${JSON.stringify(raw)}`);
}

/**
 * Optional features advertised by the kernel under test.
 * - Explicit AO_KERNEL_FEATURES always wins (comma-separated).
 * - Otherwise, the default Rust kernel advertises DEFAULT_RUST_FEATURES.
 * - Explicit TypeScript fallback (AO_KERNEL_MODE=ts) or an external AO_KERNEL_CMD without
 *   AO_KERNEL_FEATURES advertises none.
 */
export function kernelFeatures(env: NodeJS.ProcessEnv = process.env): string[] {
  if (env.AO_KERNEL_FEATURES !== undefined) {
    return env.AO_KERNEL_FEATURES.split(',').map(f => f.trim()).filter(Boolean);
  }
  if (env.AO_KERNEL_CMD || isTypeScriptKernel(env)) return [];
  return [...DEFAULT_RUST_FEATURES];
}

/**
 * The command that starts a kernel:
 * 1. AO_KERNEL_CMD (JSON array of argv),
 * 2. AO_KERNEL_MODE=ts -> this repo's TypeScript kernel (transition fallback until D1),
 * 3. Default (or AO_KERNEL_MODE=rust) -> <repo>/target/release/agentflagship-kernel[.exe].
 */
export function kernelCommand(): { argv: string[]; cwd?: string } {
  const raw = process.env.AO_KERNEL_CMD;
  if (raw) {
    const argv = JSON.parse(raw) as unknown;
    if (!Array.isArray(argv) || !argv.length || argv.some(a => typeof a !== 'string')) {
      throw new Error('AO_KERNEL_CMD must be a JSON array of strings, for example ["/path/to/kernel"]');
    }
    return { argv: argv as string[], cwd: process.env.AO_KERNEL_CWD || undefined };
  }
  if (isTypeScriptKernel()) {
    return { argv: tsDefaultCommand, cwd: path.join(repoRoot, 'packages', 'kernel') };
  }
  const bin = rustKernelBinaryPath();
  if (!existsSync(bin)) {
    throw new Error(
      `Rust kernel release binary not found: ${bin}. Build it first with: cargo build --release -p agentflagship-kernel (or set AO_KERNEL_MODE=ts to run against the TypeScript kernel).`,
    );
  }
  return { argv: [bin] };
}

function findOnPath(name: string): string | undefined {
  const exts = process.platform === 'win32' ? ['.exe', '.cmd', ''] : [''];
  for (const dir of (process.env.PATH ?? '').split(path.delimiter)) {
    for (const ext of exts) {
      const candidate = path.join(dir, name + ext);
      if (dir && existsSync(candidate)) return candidate;
    }
  }
  return undefined;
}

/**
 * A Windows stub is an npm shim of the standard form (as `npm install -g` writes it) that runs a
 * one-line script named after the CLI, as real CLIs are installed. So the stub sees its own name
 * in argv[1] as on POSIX, and a kernel that starts npm shims as `node <script>` does so here too
 * instead of passing the arguments through cmd.exe.
 */
function npmShim(script: string): string {
  return ['@ECHO off', 'GOTO start', ':find_dp0', 'SET dp0=%~dp0', 'EXIT /b', ':start', 'SETLOCAL', 'CALL :find_dp0', '',
    'IF EXIST "%dp0%\\node.exe" (', '  SET "_prog=%dp0%\\node.exe"', ') ELSE (', '  SET "_prog=node"', '  SET PATHEXT=%PATHEXT:;.JS;=;%', ')', '',
    `endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%_prog%"  "%dp0%\\${script}" %*`, ''].join('\r\n');
}

function writeStub(bin: string, name: string, script: string): void {
  if (process.platform === 'win32') {
    const dir = path.join(bin, 'node_modules', 'af-stubs');
    mkdirSync(dir, { recursive: true });
    writeFileSync(path.join(dir, name + '.mjs'), `import { pathToFileURL } from 'node:url';\nawait import(pathToFileURL(${JSON.stringify(script)}).href);\n`);
    writeFileSync(path.join(bin, name + '.cmd'), npmShim(`node_modules\\af-stubs\\${name}.mjs`));
  } else {
    const file = path.join(bin, name);
    writeFileSync(file, `#!${process.execPath}\nimport(${JSON.stringify(script)});\n`);
    chmodSync(file, 0o755);
  }
}

/**
 * A bin folder with stub CLIs plus node and git, so the kernel never sees the machine's own CLIs.
 * Names in `scripted` run stubs/scripted-cli.mjs (driven by AF_SCRIPT) instead of the plain stub.
 */
export function makeBin(bin: string, scripted: readonly string[] = []): string[] {
  const fresh = !existsSync(bin);
  mkdirSync(bin, { recursive: true });
  const extra: string[] = [];
  for (const name of fresh ? STUB_CLI_NAMES : []) writeStub(bin, name, scripted.includes(name) ? scriptedStub : stubScript);
  const git = findOnPath('git');
  if (process.platform === 'win32') {
    extra.push(path.dirname(process.execPath));
    if (git) extra.push(path.dirname(git));
    // Basic tools (where, cmd) the kernel may run, as /usr/bin and /bin below. Every Windows PATH
    // has this folder, and no AI CLI lives in it.
    extra.push(path.join(process.env.SystemRoot ?? process.env.SYSTEMROOT ?? 'C:\\Windows', 'System32'));
  } else {
    if (fresh) symlinkSync(process.execPath, path.join(bin, 'node'));
    if (fresh && git) symlinkSync(git, path.join(bin, 'git'));
    // Basic tools (sh, which) the kernel may run. No AI CLI lives in these on supported systems.
    extra.push('/usr/bin', '/bin');
  }
  return [bin, ...extra];
}

function baseEnv(): NodeJS.ProcessEnv {
  const keep = ['SYSTEMROOT', 'SystemRoot', 'WINDIR', 'TEMP', 'TMP', 'TMPDIR', 'PATHEXT', 'COMSPEC', 'LANG', 'LC_ALL'];
  return Object.fromEntries(keep.filter(k => process.env[k] !== undefined).map(k => [k, process.env[k]]));
}

export interface ApiOptions {
  params?: Record<string, string>;
  query?: Record<string, string>;
  body?: unknown;
  rawBody?: NonNullable<RequestInit['body']>;
  headers?: Record<string, string>;
  token?: string | null;
  /** Skip schema validation; only for responses the contract leaves undeclared on purpose. */
  unchecked?: boolean;
}
/** Bodies default to `unknown`; tests that read fields pick a type (or `any`) per call. */
export interface ApiResult<T = unknown> {
  status: number;
  body: T;
  headers: Headers;
}

export interface Kernel {
  root: string;
  home: string;
  workspace: string;
  port: number;
  token: string;
  base: string;
  /** Process id of the started command (the kernel itself unless AO_KERNEL_CMD is a wrapper). */
  pid: number;
  /** Milliseconds from just before spawn until the ready file was seen. */
  readyAfterMs: number;
  output(): string;
  /** Closes the kernel's stdin; only with StartOptions.stdinPipe. */
  closeStdin(): void;
  /** Closes the Node IPC channel to the kernel (its parent went away); only with StartOptions.ipc. */
  disconnect(): void;
  /** Resolves with the exit code once the process has ended. */
  exited: Promise<number | null>;
  api<T = unknown>(key: string, options?: ApiOptions): Promise<ApiResult<T>>;
  ws<E extends ServerEvent = ServerEvent>(): Promise<EventSocket<E>>;
  stop(): Promise<number | null>;
}

export interface StartOptions {
  uiDist?: string;
  env?: Record<string, string>;
  /** Reuse a previous kernel's folders (restart on an existing database). */
  reuse?: { root: string; home: string; workspace: string };
  /** How often to look for the ready file; the benchmark uses a short interval. */
  readyPollMs?: number;
  /** CLI names that run the scripted stub (see stubs/scripted-cli.mjs) instead of the plain one. */
  scripted?: readonly string[];
  /** Called with the new root folder before the kernel starts, to prepare the workspace or the bin folder. */
  prepare?: (folders: { root: string; home: string; workspace: string; bin: string }) => void;
  /** Start this command instead of kernelCommand() (the cross-kernel database test starts two kernels). */
  command?: { argv: string[]; cwd?: string };
  /** Arguments added after --ready-file. */
  args?: string[];
  /** Give the kernel a stdin pipe the test can close (see Kernel.closeStdin). */
  stdinPipe?: boolean;
  /** Start the kernel with a Node IPC channel, as the desktop app starts the TypeScript kernel (see Kernel.disconnect). */
  ipc?: boolean;
}

let readyCounter = 0;
/** The stop of every kernel started in a test folder, so the folder is removed only after all of them ended. */
const kernelsIn = new Map<string, Set<() => Promise<unknown>>>();

export async function startKernel(t: TestContext | { after(fn: () => unknown): void }, options: StartOptions = {}): Promise<Kernel> {
  const root = options.reuse?.root ?? realpathSync(mkdtempSync(path.join(os.tmpdir(), 'af-conformance-')));
  const home = options.reuse?.home ?? path.join(root, 'home');
  const workspace = options.reuse?.workspace ?? path.join(root, 'project');
  if (!kernelsIn.has(root)) kernelsIn.set(root, new Set());
  const kernels = kernelsIn.get(root)!;
  if (!options.reuse) {
    mkdirSync(home);
    mkdirSync(workspace);
    writeFileSync(path.join(workspace, 'README.md'), '# fixture\n');
    // After hooks run in the order they were added, and one that fails skips the rest. So this
    // one stops every kernel of the folder first (a restart may have added one): on Windows a
    // running kernel's open database and working folder cannot be removed, and a kernel left
    // running would keep the test process from ever exiting.
    t.after(async () => {
      for (const stopKernel of kernels) await stopKernel();
      kernelsIn.delete(root);
      rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
    });
  }
  const bin = path.join(root, 'bin');
  const pathDirs = makeBin(bin, options.scripted);
  options.prepare?.({ root, home, workspace, bin });
  // The kernel's temp folder (candidate work trees, check scratch folders) lives in the test's own
  // folder, so removing that folder after the test also removes whatever the kernel left there.
  const tempDir = path.join(root, 'tmp');
  mkdirSync(tempDir, { recursive: true });
  const readyDir = path.join(root, 'ready');
  mkdirSync(readyDir, { recursive: true, mode: 0o700 });
  const readyFile = path.join(readyDir, 'ready-' + ++readyCounter + '.json');
  const { argv, cwd } = options.command ?? kernelCommand();
  const env: NodeJS.ProcessEnv = {
    ...baseEnv(),
    PATH: pathDirs.join(path.delimiter),
    HOME: home,
    USERPROFILE: home,
    PORT: '0',
    AGENT_OFFICE_WORKSPACE: workspace,
    AF_STUB_LOG: path.join(root, 'stub-calls.log'),
    TMPDIR: tempDir,
    TEMP: tempDir,
    TMP: tempDir,
    ...(options.uiDist ? { AGENT_OFFICE_UI_DIST: options.uiDist } : {}),
    ...options.env,
  };
  // Windows has no SIGTERM: kill() ends the kernel at once, and what it started keeps running and
  // keeps the test folder in use. So on Windows any non-TS kernel that advertises
  // exit-when-stdin-closes (including the default Rust kernel) runs with it, and stop() closes its
  // stdin: the clean stop SIGTERM gives on POSIX. Elsewhere, or for another command, nothing changes.
  const tsFallback = isTypeScriptKernel();
  const stdinStop = process.platform === 'win32' && !options.command && !tsFallback &&
    kernelFeatures().includes('exit-when-stdin-closes');
  const args = [...(options.args ?? [])];
  if (stdinStop && !args.includes('--exit-when-stdin-closes')) args.push('--exit-when-stdin-closes');
  const stdinPipe = options.stdinPipe || stdinStop;
  // This repository's TypeScript kernel (AO_KERNEL_MODE=ts) stops cleanly when its IPC channel
  // closes, as the desktop app stops it; on Windows that is its only clean stop, so it gets one.
  // Under --dev-ui the TypeScript kernel ignores IPC disconnect on purpose, so skip IPC there.
  const ipcStop = process.platform === 'win32' && !options.command && tsFallback && !args.includes('--dev-ui');
  const useIpcStop = process.platform === 'win32' && (ipcStop || Boolean(options.ipc)) && !args.includes('--dev-ui');
  const spawnedAt = performance.now();
  const child: ChildProcess = spawn(argv[0], [...argv.slice(1), '--ready-file', readyFile, ...args], {
    cwd: cwd ?? root, env, stdio: [stdinPipe ? 'pipe' : 'ignore', 'pipe', 'pipe', ...(options.ipc || ipcStop ? ['ipc' as const] : [])], windowsHide: true,
  });
  let output = '';
  child.stdout!.on('data', b => { output = (output + b).slice(-20000); });
  child.stderr!.on('data', b => { output = (output + b).slice(-20000); });
  let alive = true;
  const releaseChildHandles = () => {
    child.stdin?.destroy();
    child.stdout?.destroy();
    child.stderr?.destroy();
    if (child.connected) {
      try { child.disconnect(); } catch { /* already closed */ }
    }
    child.unref();
  };
  const exited = new Promise<number | null>(resolve => {
    let done = false;
    const finish = (code: number | null) => {
      if (done) return;
      done = true;
      alive = false;
      releaseChildHandles();
      resolve(code);
    };
    child.once('exit', code => finish(code));
    child.once('error', err => {
      output = (output + '\nspawn error: ' + err.message).slice(-20000);
      finish(null);
    });
  });
  const waitExitOrFail = async (label: string, timeoutMs = 10_000): Promise<number | null> => {
    let timer: NodeJS.Timeout | undefined;
    try {
      const res = await Promise.race([
        exited.then(code => ({ done: true as const, code })),
        new Promise<{ done: false }>(resolve => {
          timer = setTimeout(() => resolve({ done: false }), timeoutMs);
          timer.unref();
        }),
      ]);
      if (res.done) return res.code;
      releaseChildHandles();
      throw new Error(`timed out waiting for ${label} (pid=${child.pid ?? 'none'}) after ${timeoutMs} ms\n` + output);
    } finally {
      if (timer) clearTimeout(timer);
    }
  };
  // Until it is ready, stopping means killing, so a kernel that never got ready is not left
  // behind. A command that could not be started has no pid and never exits.
  let stopThis: () => Promise<unknown> = async () => {
    if (!alive || child.pid === undefined) {
      releaseChildHandles();
      return;
    }
    child.kill('SIGKILL');
    await waitExitOrFail('unready kernel to exit after SIGKILL');
  };
  kernels.add(() => stopThis());

  const deadline = Date.now() + 60_000;
  let ready: { type: string; port: number; token: string } | undefined;
  while (!ready) {
    if (!alive) {
      // The exit code rides on the error (exitCode), for tests of a kernel that must refuse to start.
      const code = await exited;
      throw Object.assign(new Error(`kernel exited before it was ready (exit code ${code})\n` + output), { exitCode: code });
    }
    if (Date.now() > deadline) { child.kill('SIGKILL'); throw new Error('kernel not ready within 60 s\n' + output); }
    if (existsSync(readyFile)) ready = JSON.parse(readFileSync(readyFile, 'utf8'));
    else await new Promise(r => setTimeout(r, options.readyPollMs ?? 50));
  }
  const readyAfterMs = performance.now() - spawnedAt;
  if (ready.type !== 'kernel-ready' || !Number.isInteger(ready.port) || !/^[A-Za-z0-9_-]{43}$/.test(ready.token)) {
    throw new Error('ready file does not match the contract: ' + JSON.stringify(ready));
  }
  const base = 'http://127.0.0.1:' + ready.port;
  const sockets = new Set<{ close(): Promise<void> }>();

  const stop = async () => {
    for (const s of sockets) await s.close();
    if (alive) {
      // Windows has no SIGTERM (see above): a kernel there is stopped cleanly only by closing its
      // stdin, when it was started to exit on that, or (this repository's kernel) its IPC channel.
      if (process.platform === 'win32' && stdinPipe && args.includes('--exit-when-stdin-closes')) child.stdin?.end();
      else if (useIpcStop && child.connected) child.disconnect();
      else child.kill('SIGTERM');
      const timer = setTimeout(() => {
        if (alive) child.kill('SIGKILL');
      }, 10_000);
      timer.unref();
      try {
        return await waitExitOrFail('kernel to exit during stop()', 20_000);
      } finally {
        clearTimeout(timer);
        releaseChildHandles();
      }
    }
    releaseChildHandles();
    return exited;
  };
  stopThis = stop;
  t.after(() => stop());

  const kernel: Kernel = {
    root, home, workspace, port: ready.port, token: ready.token, base, pid: child.pid!, readyAfterMs,
    output: () => output,
    closeStdin: () => { child.stdin?.end(); },
    disconnect: () => { if (child.connected) child.disconnect(); },
    exited,
    stop,
    async api<T = unknown>(key: string, opts: ApiOptions = {}): Promise<ApiResult<T>> {
      const op = operation(key);
      let url = op.path.replace(/\{(\w+)\}/g, (_, name: string) => {
        const value = opts.params?.[name];
        if (value === undefined) throw new Error(key + ': missing path parameter ' + name);
        return encodeURIComponent(value);
      });
      if (opts.query) url += '?' + new URLSearchParams(opts.query).toString();
      const headers: Record<string, string> = { ...opts.headers };
      const token = opts.token === undefined ? ready!.token : opts.token;
      if (token !== null) headers.Authorization = 'Bearer ' + token;
      let body: RequestInit['body'] = opts.rawBody;
      if (opts.body !== undefined) {
        headers['Content-Type'] ??= 'application/json';
        body = JSON.stringify(opts.body);
      }
      let response: Response;
      let parsed: unknown;
      const apiTimeoutMs = 60_000;
      try {
        response = await fetch(base + url, { method: op.method, headers, body, signal: AbortSignal.timeout(apiTimeoutMs) });
        const type = response.headers.get('content-type');
        parsed = type?.includes('application/json') ? await response.json() : await response.arrayBuffer();
      } catch (error) {
        if (error instanceof Error && (error.name === 'TimeoutError' || error.name === 'AbortError')) {
          throw new Error(`timed out waiting for HTTP ${op.method} ${url} (${key}) after ${apiTimeoutMs} ms`, { cause: error });
        }
        throw error;
      }
      const type = response.headers.get('content-type');
      if (!opts.unchecked) checkResponse(key, response.status, type, parsed);
      return { status: response.status, body: parsed as T, headers: response.headers };
    },
    async ws<E extends ServerEvent = ServerEvent>() {
      const result = await upgrade(ready!.port, { origin: base, protocols: ['agentflagship.v1', 'auth.' + ready!.token] });
      if (result.status !== 101 || !result.socket) throw new Error('WebSocket upgrade refused: ' + result.status);
      if (result.protocol !== 'agentflagship.v1') throw new Error('kernel must echo only the public sub-protocol, got ' + result.protocol);
      const socket = new EventSocket<E>(result.socket);
      sockets.add(socket);
      return socket;
    },
  };
  return kernel;
}

export interface ServerEvent { type: string; [key: string]: unknown }

/** Collects every server event, validating each against the schema as it arrives. */
export class EventSocket<E extends ServerEvent = ServerEvent> {
  readonly events: E[] = [];
  readonly invalid: Error[] = [];
  private waiters: Array<{ match: (e: E) => boolean; resolve: (e: E) => void }> = [];

  constructor(private readonly connection: WsConnection) {
    connection.onText(text => {
      let event: E;
      try {
        event = JSON.parse(text);
        checkServerEvent(event);
      } catch (error) {
        this.invalid.push(error as Error);
        return;
      }
      this.events.push(event);
      this.waiters = this.waiters.filter(w => {
        if (!w.match(event)) return true;
        w.resolve(event);
        return false;
      });
    });
  }

  send(message: Record<string, unknown>): void {
    checkClientMessage(message);
    this.connection.sendText(JSON.stringify(message));
  }

  sendRawText(text: string): void {
    this.connection.sendText(text);
  }

  /** Resolves with the first event of this type (already received or still to come) that matches. */
  waitFor(type: string, match: (e: E) => boolean = () => true, timeoutMs = 15_000): Promise<E> {
    const seen = this.events.find(e => e.type === type && match(e));
    if (seen) return Promise.resolve(seen);
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`no ${type} event within ${timeoutMs} ms; got ${this.events.map(e => e.type).join(', ')}` +
        (this.invalid.length ? '\ninvalid: ' + this.invalid.map(e => e.message).join('\n') : ''))), timeoutMs);
      this.waiters.push({ match: e => e.type === type && match(e), resolve: e => { clearTimeout(timer); resolve(e); } });
    });
  }

  clear(): void {
    this.events.length = 0;
  }

  close(): Promise<void> {
    return this.connection.close();
  }
}

/** One kernel for a whole test file (or describe block): started in before(), stopped and removed in after(). */
export function suiteKernel(options: StartOptions = {}): { readonly kernel: Kernel } {
  const cleanups: Array<() => unknown> = [];
  const ref = {} as { kernel: Kernel };
  before(async () => { ref.kernel = await startKernel({ after: (fn: () => unknown) => { cleanups.push(fn); } }, options); });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });
  return ref;
}
