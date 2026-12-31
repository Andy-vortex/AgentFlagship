// Rust-kernel browser fixture runner (default backend for scripts/delivery-fixture.mts).
// Starts the real `agentflagship-kernel` binary in an isolated temporary home directory,
// seeds scenarios primarily via HTTP + scripted CLI stubs (reusing packages/kernel-conformance),
// and falls back to direct SQLite writes (node:sqlite) only for states unreachable via HTTP + stubs.
import { execFileSync, spawn, type ChildProcess } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  chmodSync,
  existsSync,
  mkdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs';
import { homedir } from 'node:os';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath } from 'node:url';

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const STUB_SCRIPT = path.join(REPO_ROOT, 'packages', 'kernel-conformance', 'stubs', 'stub-cli.mjs');
const SCRIPTED_STUB = path.join(REPO_ROOT, 'packages', 'kernel-conformance', 'stubs', 'scripted-cli.mjs');

const BASE_ENV_KEYS = [
  'SYSTEMROOT',
  'SystemRoot',
  'WINDIR',
  'SystemDrive',
  'ComSpec',
  'COMSPEC',
  'PATHEXT',
  'NUMBER_OF_PROCESSORS',
  'PROCESSOR_ARCHITECTURE',
  'OS',
  'LANG',
  'LC_ALL',
  // Lower size limits for the local folder script (docs/kernel-contract/process.md).
  'AGENTHUB_LOCAL_TEST_FILE_LIMITS',
] as const;

export function resolveRustKernelBin(
  repoRoot: string = REPO_ROOT,
  env: NodeJS.ProcessEnv = process.env,
): string {
  const override = env.AF_KERNEL_BIN?.trim();
  if (override) {
    const resolved = path.resolve(override);
    if (!existsSync(resolved)) {
      throw new Error(
        `AF_KERNEL_BIN points to a missing binary: ${resolved}. ` +
          'Build it first with: cargo build --release -p agentflagship-kernel',
      );
    }
    return resolved;
  }
  const exe = process.platform === 'win32' ? 'agentflagship-kernel.exe' : 'agentflagship-kernel';
  const candidate = path.join(path.resolve(repoRoot, env.CARGO_TARGET_DIR || 'target'), 'release', exe);
  if (!existsSync(candidate)) {
    throw new Error(
      `Rust kernel binary not found at ${candidate}. ` +
        'Build it first with: cargo build --release -p agentflagship-kernel',
    );
  }
  return candidate;
}

function findOnPath(name: string, searchPath: string = process.env.PATH ?? ''): string | undefined {
  const exts = process.platform === 'win32' ? ['.exe', '.cmd', ''] : [''];
  for (const dir of searchPath.split(path.delimiter)) {
    if (!dir) continue;
    for (const ext of exts) {
      const candidate = path.join(dir, name + ext);
      if (existsSync(candidate)) return candidate;
    }
  }
  return undefined;
}

function npmShim(script: string): string {
  return [
    '@ECHO off',
    'GOTO start',
    ':find_dp0',
    'SET dp0=%~dp0',
    'EXIT /b',
    ':start',
    'SETLOCAL',
    'CALL :find_dp0',
    '',
    'IF EXIST "%dp0%\\node.exe" (',
    '  SET "_prog=%dp0%\\node.exe"',
    ') ELSE (',
    '  SET "_prog=node"',
    '  SET PATHEXT=%PATHEXT:;.JS;=;%',
    ')',
    '',
    `endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%_prog%"  "%dp0%\\${script}" %*`,
    '',
  ].join('\r\n');
}

function writeOneStub(binDir: string, name: string, scriptPath: string): void {
  if (process.platform === 'win32') {
    const dir = path.join(binDir, 'node_modules', 'af-stubs');
    mkdirSync(dir, { recursive: true });
    writeFileSync(
      path.join(dir, `${name}.mjs`),
      `import { pathToFileURL } from 'node:url';\nawait import(pathToFileURL(${JSON.stringify(scriptPath)}).href);\n`,
    );
    writeFileSync(path.join(binDir, `${name}.cmd`), npmShim(`node_modules\\af-stubs\\${name}.mjs`));
  } else {
    const file = path.join(binDir, name);
    writeFileSync(file, `#!${process.execPath}\nimport(${JSON.stringify(scriptPath)});\n`);
    chmodSync(file, 0o755);
  }
}

// First 20 built-in CLI binary names in exact `BUILTIN_CLIS` order (crates/kernel/src/cli.rs).
const CROWD_CLI_BINARIES = [
  'claude',
  'codex',
  'opencode',
  'aider',
  'agy',
  'grok',
  'cursor-agent',
  'codebuddy',
  'gemini',
  'qwen',
  'kimi',
  'copilot',
  'goose',
  'amp',
  'droid',
  'kiro-cli',
  'cline',
  'kilo',
  'vibe',
  'auggie',
] as const;

function removeOneStub(binDir: string, name: string): void {
  if (process.platform === 'win32') {
    rmSync(path.join(binDir, `${name}.cmd`), { force: true });
    rmSync(path.join(binDir, 'node_modules', 'af-stubs', `${name}.mjs`), { force: true });
  } else {
    rmSync(path.join(binDir, name), { force: true });
  }
}

export function syncCrowdStubs(binDir: string, count: number): number {
  const clamped = Math.max(0, Math.min(CROWD_CLI_BINARIES.length, Math.trunc(count)));
  mkdirSync(binDir, { recursive: true });
  for (let i = 0; i < CROWD_CLI_BINARIES.length; i++) {
    const name = CROWD_CLI_BINARIES[i];
    if (i < clamped) writeOneStub(binDir, name, STUB_SCRIPT);
    else removeOneStub(binDir, name);
  }
  return clamped;
}

function readCrowdSize(homeDir: string): number {
  try {
    const n = Number(readFileSync(path.join(homeDir, 'crowd-size'), 'utf8').trim());
    return Number.isInteger(n) && n >= 0 ? n : 20;
  } catch {
    return 20;
  }
}

export function prepareIsolatedBin(
  binDir: string,
  installedClis: readonly string[],
  scriptedClis: readonly string[] = installedClis,
): string[] {
  mkdirSync(binDir, { recursive: true });
  for (const name of installedClis) {
    writeOneStub(binDir, name, scriptedClis.includes(name) ? SCRIPTED_STUB : STUB_SCRIPT);
  }
  const git = findOnPath('git');
  const npm = findOnPath('npm');
  const dirs = [binDir];
  if (process.platform === 'win32') {
    dirs.push(path.dirname(process.execPath));
    if (npm && !dirs.includes(path.dirname(npm))) dirs.push(path.dirname(npm));
    if (git && !dirs.includes(path.dirname(git))) dirs.push(path.dirname(git));
    const sysRoot = process.env.SystemRoot ?? process.env.SYSTEMROOT ?? 'C:\\Windows';
    dirs.push(path.join(sysRoot, 'System32'));
  } else {
    const nodeLink = path.join(binDir, 'node');
    if (!existsSync(nodeLink)) symlinkSync(process.execPath, nodeLink);
    if (npm) {
      const npmLink = path.join(binDir, 'npm');
      if (!existsSync(npmLink)) symlinkSync(npm, npmLink);
    }
    if (git) {
      const gitLink = path.join(binDir, 'git');
      if (!existsSync(gitLink)) symlinkSync(git, gitLink);
    }
    dirs.push('/usr/bin', '/bin');
  }
  return dirs;
}

export function buildIsolatedEnv(opts: {
  homeDir: string;
  workspace: string;
  uiDist: string;
  port: number | string;
  pathDirs: readonly string[];
}): NodeJS.ProcessEnv {
  const { homeDir, workspace, uiDist, port, pathDirs } = opts;
  const appData = path.join(homeDir, 'appdata');
  const localAppData = path.join(homeDir, 'localappdata');
  const xdgConfig = path.join(homeDir, 'xdg-config');
  const xdgData = path.join(homeDir, 'xdg-data');
  const xdgCache = path.join(homeDir, 'xdg-cache');
  const tmpDir = path.join(homeDir, 'tmp');
  for (const dir of [appData, localAppData, xdgConfig, xdgData, xdgCache, tmpDir]) {
    mkdirSync(dir, { recursive: true });
  }
  const env: NodeJS.ProcessEnv = {};
  for (const key of BASE_ENV_KEYS) {
    if (process.env[key] !== undefined) env[key] = process.env[key];
  }
  env.HOME = homeDir;
  env.USERPROFILE = homeDir;
  env.APPDATA = appData;
  env.LOCALAPPDATA = localAppData;
  env.XDG_CONFIG_HOME = xdgConfig;
  env.XDG_DATA_HOME = xdgData;
  env.XDG_CACHE_HOME = xdgCache;
  env.TMPDIR = tmpDir;
  env.TEMP = tmpDir;
  env.TMP = tmpDir;
  env.PATH = pathDirs.join(path.delimiter);
  env.HOST = '127.0.0.1';
  env.PORT = String(port);
  env.AGENT_OFFICE_WORKSPACE = workspace;
  env.AGENT_OFFICE_UI_DIST = uiDist;
  env.AF_STUB_LOG = path.join(homeDir, 'stub-calls.log');
  env.AF_SCRIPT = path.join(homeDir, 'script.json');
  env.GIT_CONFIG_NOSYSTEM = '1';
  env.GIT_CONFIG_GLOBAL = path.join(homeDir, '.gitconfig');
  env.GIT_AUTHOR_NAME = 'Fixture';
  env.GIT_AUTHOR_EMAIL = 'demo@example.invalid';
  env.GIT_COMMITTER_NAME = 'Fixture';
  env.GIT_COMMITTER_EMAIL = 'demo@example.invalid';
  return env;
}

interface ReadyInfo {
  type: string;
  port: number;
  token: string;
}

export interface RunningRustKernel {
  child: ChildProcess;
  port: number;
  token: string;
  baseUrl: string;
  dbPath: string;
  readyDir: string;
  output: () => string;
  api: <T = unknown>(
    method: string,
    apiPath: string,
    body?: unknown,
    extraHeaders?: Record<string, string>,
  ) => Promise<{ status: number; body: T }>;
  stop: () => Promise<number | null>;
}

export async function startRustFixtureKernel(opts: {
  homeDir: string;
  workspace: string;
  port: number | string;
  installedClis: readonly string[];
  scriptedClis?: readonly string[];
  uiDist?: string;
  binPath?: string;
}): Promise<RunningRustKernel> {
  const bin = opts.binPath ?? resolveRustKernelBin();
  const uiDist = opts.uiDist ?? path.resolve(REPO_ROOT, 'packages', 'ui', 'dist');
  const binDir = path.join(opts.homeDir, 'bin');
  const pathDirs = prepareIsolatedBin(binDir, opts.installedClis, opts.scriptedClis ?? opts.installedClis);
  const env = buildIsolatedEnv({
    homeDir: opts.homeDir,
    workspace: opts.workspace,
    uiDist,
    port: opts.port,
    pathDirs,
  });

  const readyDir = path.join(opts.homeDir, 'ready');
  mkdirSync(readyDir, { recursive: true, mode: 0o700 });
  const readyFile = path.join(readyDir, 'kernel-ready.json');
  rmSync(readyFile, { force: true });

  const child = spawn(bin, ['--ready-file', readyFile, '--exit-when-stdin-closes'], {
    cwd: opts.workspace,
    env,
    stdio: ['pipe', 'pipe', 'pipe'],
    windowsHide: true,
  });
  // The browser scripts wait on this process before they delete the isolated home (browser_session.py).
  if (child.pid) writeFileSync(path.join(opts.homeDir, 'kernel.pid'), String(child.pid));

  let outputBuf = '';
  child.stdout?.on('data', (chunk: Buffer) => {
    outputBuf = (outputBuf + chunk.toString('utf8')).slice(-20000);
  });
  child.stderr?.on('data', (chunk: Buffer) => {
    outputBuf = (outputBuf + chunk.toString('utf8')).slice(-20000);
  });

  let alive = true;
  const exited = new Promise<number | null>((resolve) => {
    child.once('exit', (code) => {
      alive = false;
      resolve(code);
    });
  });

  const stop = async (): Promise<number | null> => {
    if (alive) {
      try {
        child.stdin?.end();
      } catch {
        // ignore if already closed
      }
      const killTimer = setTimeout(() => {
        if (alive) {
          try {
            child.kill('SIGKILL');
          } catch {
            // ignore
          }
        }
      }, 8000);
      const code = await exited;
      clearTimeout(killTimer);
      rmSync(readyDir, { recursive: true, force: true });
      return code;
    }
    rmSync(readyDir, { recursive: true, force: true });
    return exited;
  };

  const deadline = Date.now() + 30_000;
  let ready: ReadyInfo | undefined;
  while (!ready) {
    if (!alive) {
      const code = await exited;
      throw new Error(`Rust kernel exited before ready (code ${code}):\n${outputBuf}`);
    }
    if (Date.now() > deadline) {
      await stop();
      throw new Error(`Rust kernel not ready within 30s:\n${outputBuf}`);
    }
    if (existsSync(readyFile)) {
      try {
        ready = JSON.parse(readFileSync(readyFile, 'utf8')) as ReadyInfo;
      } catch {
        // file may still be renaming on some FS; retry shortly
      }
    }
    if (!ready) await new Promise((r) => setTimeout(r, 30));
  }

  if (ready.type !== 'kernel-ready' || !Number.isInteger(ready.port) || !/^[A-Za-z0-9_-]{43}$/.test(ready.token)) {
    await stop();
    throw new Error(`Invalid ready file: ${JSON.stringify(ready)}`);
  }

  const baseUrl = `http://127.0.0.1:${ready.port}`;
  const api = async <T = unknown>(
    method: string,
    apiPath: string,
    body?: unknown,
    extraHeaders?: Record<string, string>,
  ) => {
    const headers: Record<string, string> = { Authorization: `Bearer ${ready!.token}`, ...extraHeaders };
    const init: RequestInit = { method, headers };
    if (body !== undefined) {
      headers['Content-Type'] = 'application/json';
      init.body = JSON.stringify(body);
    }
    const res = await fetch(`${baseUrl}${apiPath}`, init);
    const text = await res.text();
    let parsed: unknown = text;
    try {
      parsed = JSON.parse(text);
    } catch {
      // leave as text
    }
    return { status: res.status, body: parsed as T };
  };

  const dbPath = path.join(opts.homeDir, '.agenthub', 'history.db');
  return { child, port: ready.port, token: ready.token, baseUrl, dbPath, readyDir, output: () => outputBuf, api, stop };
}

function initGitRepo(workspace: string, env: NodeJS.ProcessEnv): (...args: string[]) => string {
  const git = (...args: string[]) =>
    execFileSync('git', args, { cwd: workspace, env, encoding: 'utf8', windowsHide: true }).trim();
  git('init', '-q', '-b', 'main');
  git('config', 'core.autocrlf', 'false');
  git('config', 'core.eol', 'lf');
  git('config', 'user.name', 'Fixture');
  git('config', 'user.email', 'demo@example.invalid');
  writeFileSync(path.join(workspace, 'readme.txt'), 'last seat');
  git('add', '.');
  git('commit', '-qm', 'base');
  return git;
}

function writeScript(homeDir: string, script: unknown): void {
  writeFileSync(path.join(homeDir, 'script.json'), JSON.stringify(script));
}

/** Only against a hang, never a verdict: seeding steps end on the kernel's own success or failure state. Normal
 *  steps take seconds; the slowest one measured on an overloaded machine took under two minutes. */
export const SEED_HANG_GUARD_MS = 15 * 60_000;
const SEED_CHECK_MS = 80;

/** One look at the kernel: the step is done, it can no longer succeed, or it is still going. */
export type SeedLook<T> = { done: T } | { failed: string } | { state: string };

/** What a seeding wait needs from the running kernel (a fake in the tests). */
export interface SeedKernel {
  /** Why the kernel process ended, or undefined while it runs. */
  gone: () => string | undefined;
  /** `ERROR` events the kernel sent for this session since the wait's socket opened. */
  errors: (sessionId: string) => readonly string[];
}

/**
 * Waits until the kernel itself says a seeding step succeeded or cannot succeed any more. A slow machine only makes
 * this slower; it cannot make it fail. Every failure names the step and the states it went through.
 */
export async function waitForSeed<T>(
  kernel: SeedKernel,
  sessionId: string,
  step: string,
  look: () => Promise<SeedLook<T>>,
  hangGuardMs: number = SEED_HANG_GUARD_MS,
): Promise<T> {
  const began = Date.now();
  const trail: string[] = [];
  const fail = (why: string) =>
    new Error(`Seeding stopped at step "${step}": ${why}. States seen: ${trail.join(' -> ') || '(none)'}`);
  for (;;) {
    // Read before looking: whatever ended the step happened before the look, so a success that landed
    // together with it is still seen.
    const gone = kernel.gone();
    const errors = kernel.errors(sessionId);
    let seen: SeedLook<T>;
    try {
      seen = await look();
    } catch (error) {
      throw fail(gone ?? kernel.gone() ?? (error instanceof Error ? error.message : String(error)));
    }
    if ('done' in seen) return seen.done;
    if ('failed' in seen) throw fail(seen.failed);
    if (trail.at(-1)?.replace(/ @\d+ms$/, '') !== seen.state) trail.push(`${seen.state} @${Date.now() - began}ms`);
    if (gone) throw fail(gone);
    if (errors.length) throw fail(`the kernel reported: ${errors.join(' | ')}`);
    if (Date.now() - began > hangGuardMs) throw fail(`no result after ${hangGuardMs} ms (hang guard)`);
    await new Promise((r) => setTimeout(r, SEED_CHECK_MS));
  }
}

/** Collects the kernel's `ERROR` events; planning failures are reported only there. */
async function watchSeedErrors(kernel: RunningRustKernel): Promise<SeedKernel & { close: () => void }> {
  const seen: Array<{ sessionId?: string; message: string }> = [];
  // Node's WebSocket takes `headers` in its options; the DOM type does not know it.
  const options = {
    protocols: ['agentflagship.v1', `auth.${kernel.token}`],
    headers: { Origin: kernel.baseUrl },
  } as unknown as string[];
  const socket = new WebSocket(`${kernel.baseUrl.replace('http', 'ws')}/ws`, options);
  let closing = false;
  let lost: string | undefined;
  socket.addEventListener('message', (event) => {
    const data = JSON.parse(String(event.data)) as { type?: string; sessionId?: string; message?: unknown };
    if (data.type === 'ERROR') seen.push({ sessionId: data.sessionId, message: String(data.message) });
  });
  await new Promise<void>((resolve, reject) => {
    socket.addEventListener('open', () => resolve(), { once: true });
    socket.addEventListener('close', (event) => {
      if (!closing) lost = `the kernel's event socket closed (code ${event.code})`;
      reject(new Error(`Seeding could not open the kernel's event socket (code ${event.code})`));
    });
  });
  return {
    gone: () =>
      kernel.child.exitCode !== null || kernel.child.signalCode !== null
        ? `the kernel exited (code ${kernel.child.exitCode}, signal ${kernel.child.signalCode}):\n${kernel.output()}`
        : lost,
    errors: (sessionId) => seen.filter((e) => !e.sessionId || e.sessionId === sessionId).map((e) => e.message),
    close: () => {
      closing = true;
      socket.close();
    },
  };
}

type SeedMessage = BootstrapSession['activeSession']['messages'][number];

async function lookAtSession(kernel: RunningRustKernel, sessionId: string): Promise<BootstrapSession['activeSession']> {
  const res = await kernel.api<{ session: BootstrapSession['activeSession'] }>('GET', `/api/sessions/${sessionId}`);
  if (res.status !== 200 || !res.body?.session) throw new Error(`GET session answered ${res.status}: ${JSON.stringify(res.body)}`);
  return res.body.session;
}

/** The user's yes to the card as it stands now: with the digest of what it shows. */
async function approveCard(kernel: RunningRustKernel, sessionId: string, card: { id: string; planPayload?: { planId: string } }) {
  const planId = card.planPayload!.planId;
  const shown = await kernel.api<{ digest?: string }>('GET', `/api/sessions/${sessionId}/plan/${planId}/card?messageId=${card.id}`);
  return kernel.api('POST', `/api/sessions/${sessionId}/plan/approve`, { planId, messageId: card.id, shown: shown.body.digest });
}

/** The pending plan card with exactly `tasks` tasks; a card without them can never become one. */
async function waitForPlanCard(
  kernel: RunningRustKernel, seed: SeedKernel, sessionId: string, tasks: number, step: string,
): Promise<SeedMessage> {
  return waitForSeed<SeedMessage>(seed, sessionId, step, async () => {
    const { messages } = await lookAtSession(kernel, sessionId);
    const card = messages.find((m) => m.type === 'PLAN_APPROVAL_CARD');
    if (!card) return { state: `no plan card, ${messages.length} messages` };
    const count = card.planPayload?.proposedTasks?.length ?? 0;
    if (card.planPayload?.status === 'PENDING' && count === tasks) return { done: card };
    return { failed: `the plan card is ${card.planPayload?.status} with ${count} tasks, expected PENDING with ${tasks}` };
  });
}

interface SeedDelivery {
  runId: string;
  reason: string;
  quality?: { state?: string };
}

/** Run states that still move on by themselves (`delivery.rs` project); every other one is an end. */
const MOVING_REASONS = ['ACTIVE', 'RETURNED', 'AWAITING_MERGE'];

async function lookAtRun(kernel: RunningRustKernel, sessionId: string, runId: string) {
  const res = await kernel.api<{ deliveries: SeedDelivery[]; recoveries: Array<{ runId: string }> }>(
    'GET', `/api/sessions/${sessionId}/recoveries`, undefined, { 'x-delivery-view': '1' },
  );
  if (res.status !== 200) throw new Error(`GET recoveries answered ${res.status}: ${JSON.stringify(res.body)}`);
  const delivery = res.body.deliveries.find((d) => d.runId === runId);
  return {
    delivery,
    recovery: res.body.recoveries.find((r) => r.runId === runId),
    state: delivery ? `run ${delivery.reason}/${delivery.quality?.state ?? '-'}` : 'run not listed yet',
    ended: !!delivery && !MOVING_REASONS.includes(delivery.reason),
  };
}

interface BootstrapSession {
  activeSession: {
    session: { id: string; workspacePath: string; supervisorAgentId: string };
    messages: Array<{
      id: string;
      type: string;
      timestamp?: number;
      planPayload?: { planId: string; runId?: string; status: string; proposedTasks?: unknown[] };
    }>;
    threads: Array<{ id: string; agentId: string; status: string; attempt?: number; createdAt?: number }>;
  };
}

async function waitForPendingCommand(
  kernel: RunningRustKernel, seed: SeedKernel, sessionId: string, card: SeedMessage, workspaceKey: string, step: string,
): Promise<{ id: string; status: string; contentHash: string }> {
  return waitForSeed<{ id: string; status: string; contentHash: string }>(seed, sessionId, step, async () => {
    // The run first, the request second: the kernel stores the request before the run stops for it.
    const run = await lookAtRun(kernel, sessionId, `run_${card.planPayload!.planId}`);
    const res = await kernel.api<{ requests?: Array<{ id: string; status: string; contentHash: string }> }>(
      'GET', `/api/workspace-commands?workspacePath=${encodeURIComponent(workspaceKey)}`,
    );
    const pending = res.body?.requests?.find((r) => r.status === 'pending');
    if (pending) return { done: pending };
    return run.ended ? { failed: `${run.state} without asking for the command` } : { state: run.state };
  });
}

function openFixtureDb(dbPath: string): DatabaseSync {
  const db = new DatabaseSync(dbPath);
  db.exec('PRAGMA busy_timeout = 5000;');
  return db;
}

async function seedHistoricalRuns(
  kernel: RunningRustKernel,
  sessionId: string,
  workspaceKey: string,
): Promise<void> {
  // SQLite write (table `app_settings`, DDL: crates/kernel/sql/001_core.sql:112-116):
  // 6 historical managed runs (`private-0`..`private-5`) with exact durations (40000ms team median,
  // 3 single / 3 team, 1 retried, 2 merged, 5/6 first-pass for codex) required by INSIGHTS / ADVICE / TEAM.
  const input = 'a'.repeat(40);
  const after = 'b'.repeat(40);
  const db = openFixtureDb(kernel.dbPath);
  try {
    const baseTs = Date.now() - 10_000;
    const stmt = db.prepare('INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?, ?, ?)');
    for (let i = 0; i < 6; i++) {
      const team = i % 2 === 1;
      const start = 100000 * i + 1;
      const tasks = (['implement', 'docs'] as const).map((role, j) => ({
        role,
        id: role,
        agentId: team && j ? 'gemini' : 'codex',
        title: 'DO_NOT_EXPORT',
        executionSpec: 'private-spec',
        targetFiles: [],
      }));
      const attempts = tasks.map(({ id, agentId }, j) => ({
        id,
        taskId: id,
        threadId: id,
        agentId,
        input,
        after,
        path: workspaceKey,
        branch: 'private-branch',
        dependencies: {},
        startedAt: start + (team ? 0 : j * 30000),
        exitedAt: start + (team ? 40000 : 30000 + j * 30000),
        exitCode: 0,
        receipt: 'PASSED',
      }));
      if (i === 2) {
        attempts.unshift({
          ...attempts[0],
          id: 'old',
          startedAt: start - 10000,
          exitedAt: start - 1,
          receipt: 'NEEDS_REWORK',
        });
      }
      const run = {
        schemaVersion: 1,
        runId: `private-${i}`,
        sessionId,
        workspace: workspaceKey,
        workspaceKey,
        threadIds: ['implement', 'docs'],
        goal: 'private-goal',
        tasks,
        attempts,
        taskThreads: { implement: 'implement', docs: 'docs' },
        settled: true,
        phase: i === 2 ? 'NEEDS_REWORK' : i === 5 ? 'REVIEWED' : 'PUBLISHED',
        originalSha: input,
        candidateSha: after,
        publishIntent: after,
        policy: { approvedVerificationChecksByWorkspace: { [workspaceKey]: ['test'] } },
        review: { sha: after, checks: ['test'], passed: i !== 2, reasons: ['private-note'] },
      };
      stmt.run(`orchestration_run:private-${i}`, JSON.stringify(run), baseTs + i * 1000);
    }
  } finally {
    db.close();
  }

  // HTTP readback verification via GET /api/sessions/:id/project-insights.
  const insightsRes = await kernel.api<{
    single: { runs: number; retried: number };
    team: { runs: number; merged: number; medianMs: number };
    matched: unknown[];
  }>('GET', `/api/sessions/${sessionId}/project-insights`);
  if (insightsRes.status !== 200) {
    throw new Error(`Historical runs readback failed (${insightsRes.status})`);
  }
  const r = insightsRes.body;
  if (
    r?.single?.runs !== 3 ||
    r?.team?.runs !== 3 ||
    r?.single?.retried !== 1 ||
    r?.team?.merged !== 2 ||
    r?.matched?.length !== 1 ||
    r?.team?.medianMs !== 40000
  ) {
    throw new Error(`Historical runs project-insights readback mismatch: ${JSON.stringify(r)}`);
  }
}

async function seedScenario(
  kernel: RunningRustKernel,
  homeDir: string,
  workspace: string,
  scenario: string,
  seed: SeedKernel,
): Promise<void> {
  if (scenario === 'EMPTY' || scenario === 'CROWD' || scenario === 'RC' || scenario === 'WORKBENCH_RESTART' || scenario === 'WORLD_RESTART' || scenario === 'PLUGINS') return;

  if (scenario === 'WORLD_FUNDED') {
    // SQLite write (table `world_ledger`, DDL: crates/kernel/sql/009_world_rebuild.sql:58-60):
    // Seed 2,000 treasury coins via a single valid `bonus` entry so real-kernel purchase/placement/decor
    // persistence checks can run across a real kernel restart without synthetic world mocks.
    const db = openFixtureDb(kernel.dbPath);
    try {
      db.prepare(
        `INSERT INTO world_ledger (
          entry_key, kind, agent_id, gross, member_delta, treasury_delta,
          run_id, task_id, session_id, task_title, base_tier, rework_count, final_tier,
          item_id, request_json, created_at, pay_multiplier_pct, treasury_pct, milestone_id
        ) VALUES (?, 'bonus', NULL, ?, 0, ?, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, ?, 100, NULL, ?)`,
      ).run('milestone:fixture-world-seed', 2000, 2000, Date.now(), 'fixture-world-seed');
    } finally {
      db.close();
    }
    const rb = await kernel.api<{ balances: { treasury: number } }>('GET', '/api/world');
    if (rb.status !== 200 || rb.body?.balances?.treasury !== 2000) {
      throw new Error(`WORLD_FUNDED readback mismatch: status=${rb.status}, body=${JSON.stringify(rb.body)}`);
    }
    return;
  }

  const boot = await kernel.api<BootstrapSession>('GET', '/api/bootstrap');
  if (boot.status !== 200) throw new Error(`GET /api/bootstrap failed (${boot.status})`);
  const session = boot.body.activeSession.session;
  const sessionId = session.id;
  const workspaceKey = session.workspacePath || workspace;
  const gitEnv: NodeJS.ProcessEnv = {
    ...buildIsolatedEnv({
      homeDir,
      workspace,
      uiDist: path.resolve(REPO_ROOT, 'packages', 'ui', 'dist'),
      port: kernel.port,
      pathDirs: prepareIsolatedBin(path.join(homeDir, 'bin'), []),
    }),
  };

  if (scenario === 'HISTORY') {
    // SQLite write (table `messages`, DDL: crates/kernel/sql/001_core.sql:15-28):
    // 1 PENDING plan card + 5000 USER_TEXT messages (`HISTORY-1`..`HISTORY-5000`).
    // Unreachable via HTTP because POST /api/sessions/:id/messages triggers orchestration on every message
    // and 5000 sequential HTTP calls would exceed browser test budgets.
    const db = openFixtureDb(kernel.dbPath);
    try {
      const baseTs = Date.now() - 100_000;
      db.exec('BEGIN');
      const insertMsg = db.prepare(
        `INSERT INTO messages (
          id, session_id, sender_id, sender_name, type, content,
          attachments_json, skill_used, plan_payload_json, linked_thread_id, timestamp
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
      );
      insertMsg.run(
        'msg_fixture_pending_old',
        sessionId,
        session.supervisorAgentId,
        '主控',
        'PLAN_APPROVAL_CARD',
        '待确认的早期任务',
        '[]',
        null,
        JSON.stringify({
          planId: 'pending-old',
          status: 'PENDING',
          revisionCount: 0,
          planMarkdown: '待确认的早期任务',
          proposedTasks: [],
        }),
        null,
        baseTs,
      );
      for (let i = 1; i <= 5000; i++) {
        insertMsg.run(
          `msg_fixture_hist_${i}`,
          sessionId,
          'user',
          '我',
          'USER_TEXT',
          `HISTORY-${i}`,
          '[]',
          null,
          null,
          null,
          baseTs + i,
        );
      }
      db.exec('COMMIT');
    } catch (err) {
      try {
        db.exec('ROLLBACK');
      } catch {
        // ignore
      }
      throw err;
    } finally {
      db.close();
    }

    // HTTP readback verification via GET /api/bootstrap?timeline=1.
    const check = await kernel.api<{
      activeSession: {
        messages: Array<{ content: string; type: string; planPayload?: { planId: string } }>;
        history?: { total: number; ids: string[] };
      };
    }>('GET', '/api/bootstrap?timeline=1');
    if (check.status !== 200) throw new Error(`HISTORY readback failed (${check.status})`);
    const active = check.body?.activeSession;
    const hasPending = active?.messages?.some((m) => m.type === 'PLAN_APPROVAL_CARD' && m.planPayload?.planId === 'pending-old');
    const last = active?.messages?.at(-1);
    if (active?.history?.total !== 5001 || active?.messages?.length !== 101 || !hasPending || last?.content !== 'HISTORY-5000') {
      throw new Error(
        `HISTORY readback mismatch: total=${active?.history?.total}, len=${active?.messages?.length}, last=${last?.content}`,
      );
    }
    return;
  }
  if (scenario === 'INSIGHTS') {
    await seedHistoricalRuns(kernel, sessionId, workspaceKey);
    return;
  }

  if (scenario === 'ADVICE' || scenario === 'TEAM') {
    await seedHistoricalRuns(kernel, sessionId, workspaceKey);
    if (scenario === 'TEAM') {
      const putPolicy = await kernel.api('PUT', '/api/routing-policy', {
        approvedVerificationChecksByWorkspace: { [workspaceKey]: ['test', 'typecheck', 'build'] },
        cliReviewByWorkspace: { [workspaceKey]: true },
      });
      if (putPolicy.status !== 200) {
        throw new Error(`TEAM PUT /api/routing-policy failed (${putPolicy.status}): ${JSON.stringify(putPolicy.body)}`);
      }
    }
    // Pending plan card seeded 100% via HTTP + scripted supervisor CLI stub.
    writeScript(homeDir, {
      plan: {
        markdown: '接口和帮助文档分别交付',
        tasks: [
          {
            id: 'api',
            agentId: 'codex',
            title: '实现预约接口',
            executionSpec: '按照方案交付',
            role: 'implement',
            writeScope: ['api.txt'],
            targetFiles: ['api.txt'],
            dependsOn: [],
            acceptanceCriteria: ['交付 api.txt'],
          },
          {
            id: 'docs',
            agentId: 'gemini',
            title: '编写帮助文档',
            executionSpec: '按照方案交付',
            role: 'docs',
            writeScope: ['docs.txt'],
            targetFiles: ['docs.txt'],
            dependsOn: [],
            acceptanceCriteria: ['交付 docs.txt'],
          },
        ],
        delayMs: 1,
      },
    });
    const sent = await kernel.api('POST', `/api/sessions/${sessionId}/messages`, {
      content: '/plan 请分别拆分两个并行任务交付：一边实现预约接口 api.txt，另一边编写帮助文档 docs.txt',
    });
    if (sent.status < 200 || sent.status >= 300) throw new Error(`ADVICE message failed (${sent.status}): ${JSON.stringify(sent.body)}`);
    await waitForPlanCard(kernel, seed, sessionId, 2, `${scenario} plan card`);
    return;
  }

  if (scenario === 'LOCAL_PLAN') {
    // A folder without .git, opened as a local folder project, with a plan that waits for approval; HTTP + stub only.
    // Its name is long and has no place to break, so the card has to wrap it.
    const folder = path.join(homeDir, `读书笔记 & 草稿 (2026) ${'NotesWithoutABreak'.repeat(5)}`);
    mkdirSync(folder);
    writeFileSync(path.join(folder, '说明.txt'), '第一版\n');
    const textHash = createHash('sha256').update('the text the user saw').digest('hex');
    const created = await kernel.api<{ project: { id: string } }>('POST', '/api/local-projects', {
      path: folder, consent: { accepted: true, textHash },
    });
    if (created.status !== 202) throw new Error(`LOCAL_PLAN import failed (${created.status}): ${JSON.stringify(created.body)}`);
    await waitForSeed(seed, sessionId, 'LOCAL_PLAN import', async () => {
      const { body } = await kernel.api<{ project: { status: string; progress: unknown } }>('GET', `/api/local-projects/${created.body.project.id}`);
      if (body.project.progress) return { state: body.project.status };
      return body.project.status === 'READY' ? { done: true } : { failed: JSON.stringify(body.project) };
    });
    const opened = await kernel.api<{ session: { session: { id: string } } }>('POST', '/api/sessions', { title: '整理读书笔记', workspacePath: folder });
    if (opened.status < 200 || opened.status >= 300) throw new Error(`LOCAL_PLAN session failed (${opened.status}): ${JSON.stringify(opened.body)}`);
    const localSession = opened.body.session.session.id;
    writeScript(homeDir, {
      plan: {
        markdown: '把说明改成第二版',
        tasks: [
          {
            id: 'notes',
            agentId: 'codex',
            title: '改写说明',
            executionSpec: '按照方案交付',
            role: 'implement',
            writeScope: ['说明.txt'],
            targetFiles: ['说明.txt'],
            dependsOn: [],
            acceptanceCriteria: ['交付 说明.txt'],
          },
        ],
        delayMs: 1,
      },
    });
    const sent = await kernel.api('POST', `/api/sessions/${localSession}/messages`, { content: '/plan 请把 说明.txt 改写成第二版' });
    if (sent.status < 200 || sent.status >= 300) throw new Error(`LOCAL_PLAN message failed (${sent.status}): ${JSON.stringify(sent.body)}`);
    await waitForPlanCard(kernel, seed, localSession, 1, 'LOCAL_PLAN plan card');
    return;
  }

  if (scenario === 'QUALITY' || scenario === 'QUALITY_PASS') {
    // Seeded 100% via HTTP + scripted CLI stubs (zero SQL): real plan, real workers, real npm test check
    // after approving the workspace-commands consent gate via a throwaway bootstrap session, real batch review.
    const git = initGitRepo(workspace, gitEnv);
    writeFileSync(
      path.join(workspace, 'package.json'),
      JSON.stringify({
        name: 'sample',
        scripts: {
          test: 'node -e "const fs=require(\'fs\');process.exit(fs.existsSync(\'api.txt\')&&fs.existsSync(\'docs.txt\')?0:1)"',
        },
      }),
    );
    git('add', '.');
    git('commit', '-qm', 'add package.json');

    const putPolicy = await kernel.api('PUT', '/api/routing-policy', {
      approvedVerificationChecksByWorkspace: { [workspaceKey]: ['test'] },
      cliReviewByWorkspace: { [workspaceKey]: true },
    });
    if (putPolicy.status !== 200) {
      throw new Error(`${scenario} PUT /api/routing-policy failed (${putPolicy.status}): ${JSON.stringify(putPolicy.body)}`);
    }

    // Step 1: Run a tiny throwaway session to register and approve the package.json `test` command via the real consent API.
    const tempSess = await kernel.api<{ session: BootstrapSession['activeSession'] }>('POST', '/api/sessions', {
      title: 'consent-bootstrap',
      workspacePath: workspaceKey,
    });
    if (tempSess.status !== 200 && tempSess.status !== 201) {
      throw new Error(`${scenario} create consent session failed (${tempSess.status})`);
    }
    const consentSessionId = tempSess.body?.session?.session?.id;
    if (!consentSessionId) {
      throw new Error(`${scenario} create consent session missing id: ${JSON.stringify(tempSess.body)}`);
    }
    writeScript(homeDir, {
      plan: {
        markdown: '授权检查命令',
        tasks: [
          {
            id: 'probe',
            agentId: 'codex',
            title: '触发命令授权',
            executionSpec: '写入 probe.txt',
            role: 'implement',
            writeScope: ['probe.txt'],
            targetFiles: ['probe.txt'],
            dependsOn: [],
            acceptanceCriteria: ['写入 probe.txt'],
          },
        ],
        delayMs: 1,
      },
      workers: [{ write: { 'probe.txt': 'ok\n' }, lines: ['已写入 probe.txt'], exit: 0, lineDelayMs: 1 }],
    });
    await kernel.api('POST', `/api/sessions/${consentSessionId}/messages`, {
      content: '/plan 请为工作区生成并执行一次验证命令授权探测任务，写入 probe.txt 并提交验收',
    });
    const consentCard = await waitForPlanCard(kernel, seed, consentSessionId, 1, `${scenario} consent plan card`);
    await approveCard(kernel, consentSessionId, consentCard);
    const pendingCmd = await waitForPendingCommand(kernel, seed, consentSessionId, consentCard, workspaceKey, `${scenario} pending workspace command`);
    const decided = await kernel.api('POST', `/api/workspace-commands/${pendingCmd.id}/decision`, {
      decision: 'approve',
      contentHash: pendingCmd.contentHash,
    });
    if (decided.status !== 200) {
      throw new Error(`${scenario} approve workspace command failed (${decided.status}): ${JSON.stringify(decided.body)}`);
    }
    await kernel.api('DELETE', `/api/sessions/${consentSessionId}`);

    // Step 2: Run the actual QUALITY / QUALITY_PASS plan on the main session.
    const tasks = [
      {
        id: 'api',
        agentId: 'codex',
        title: '预约接口',
        role: 'implement',
        writeScope: ['api.txt'],
        targetFiles: ['api.txt'],
        dependsOn: [],
        executionSpec: '按要求交付',
        acceptanceCriteria: ['并发时只有一人成功', '重复请求不再次扣减名额'],
      },
      {
        id: 'docs',
        agentId: 'codex',
        title: '交付说明',
        role: 'implement',
        writeScope: ['docs.txt'],
        targetFiles: ['docs.txt'],
        dependsOn: ['api'],
        executionSpec: '按要求交付',
        acceptanceCriteria: ['文档包含失败示例'],
      },
    ];
    writeScript(homeDir, {
      plan: { markdown: '核对预约交付', tasks, delayMs: 1 },
      workers: [
        { match: '[执行单] docs', write: { 'docs.txt': 'SAMPLE_ONLY' }, lines: ['已写入指定文件。'], exit: 0, lineDelayMs: 1 },
        { match: '[执行单] api', write: { 'api.txt': 'SAMPLE_ONLY' }, lines: ['已写入指定文件。'], exit: 0, lineDelayMs: 1 },
      ],
      review: {
        verdict: 'PASS',
        message: '合成验收样例',
        ...(scenario === 'QUALITY' ? { omitEvidenceByCriterion: { 'api:2': ['check:test'] } } : {}),
      },
    });
    const sent = await kernel.api('POST', `/api/sessions/${sessionId}/messages`, {
      content: '/plan 请按方案拆分两个依赖子任务核对预约交付：先实现预约接口 api.txt，再编写交付说明 docs.txt',
    });
    if (sent.status < 200 || sent.status >= 300) throw new Error(`${scenario} plan message failed (${sent.status})`);
    const card = await waitForPlanCard(kernel, seed, sessionId, 2, `${scenario} plan card`);
    const planId = card.planPayload!.planId;
    const runId = `run_${planId}`;
    const approved = await approveCard(kernel, sessionId, card);
    if (approved.status !== 200) throw new Error(`${scenario} approve failed (${approved.status}): ${JSON.stringify(approved.body)}`);

    const expectedReason = scenario === 'QUALITY_PASS' ? 'MERGED' : 'QUALITY_INCOMPLETE';
    await waitForSeed(seed, sessionId, `${scenario} delivery (${expectedReason})`, async () => {
      const run = await lookAtRun(kernel, sessionId, runId);
      const d = run.delivery;
      if (d && (scenario === 'QUALITY_PASS' ? d.reason === 'MERGED' : d.quality?.state === 'incomplete')) return { done: d };
      return run.ended ? { failed: `ended as ${run.state}` } : { state: run.state };
    });
    return;
  }

  if (scenario === 'DIFF_HIGHLIGHT') {
    const git = initGitRepo(workspace, gitEnv);
    mkdirSync(path.join(workspace, 'src'), { recursive: true });
    writeFileSync(
      path.join(workspace, 'src', 'sample.ts'),
      [
        '// Initial sample module before update',
        'export interface GreetingOptions {',
        '  name: string;',
        '  excited?: boolean;',
        '}',
        '',
        'export function formatGreeting(options: GreetingOptions): string {',
        "  const suffix = options.excited ? '!' : '.';",
        '  return `Hello, ${options.name}${suffix}`;',
        '}',
        '',
      ].join('\n'),
    );
    writeFileSync(
      path.join(workspace, 'package.json'),
      JSON.stringify({
        name: 'sample',
        scripts: {
          test: 'node -e "const fs=require(\'fs\');process.exit(fs.existsSync(\'src/sample.ts\')&&fs.existsSync(\'big.txt\')?0:1)"',
        },
      }),
    );
    git('add', '.');
    git('commit', '-qm', 'add initial sample.ts and package.json');

    const putPolicy = await kernel.api('PUT', '/api/routing-policy', {
      approvedVerificationChecksByWorkspace: { [workspaceKey]: ['test'] },
      cliReviewByWorkspace: { [workspaceKey]: true },
    });
    if (putPolicy.status !== 200) {
      throw new Error(`${scenario} PUT /api/routing-policy failed (${putPolicy.status}): ${JSON.stringify(putPolicy.body)}`);
    }

    const tempSess = await kernel.api<{ session: BootstrapSession['activeSession'] }>('POST', '/api/sessions', {
      title: 'consent-bootstrap',
      workspacePath: workspaceKey,
    });
    if (tempSess.status !== 200 && tempSess.status !== 201) {
      throw new Error(`${scenario} create consent session failed (${tempSess.status})`);
    }
    const consentSessionId = tempSess.body?.session?.session?.id;
    if (!consentSessionId) {
      throw new Error(`${scenario} create consent session missing id: ${JSON.stringify(tempSess.body)}`);
    }
    writeScript(homeDir, {
      plan: {
        markdown: '授权检查命令',
        tasks: [
          {
            id: 'probe',
            agentId: 'codex',
            title: '触发命令授权',
            executionSpec: '写入 probe.txt',
            role: 'implement',
            writeScope: ['probe.txt'],
            targetFiles: ['probe.txt'],
            dependsOn: [],
            acceptanceCriteria: ['写入 probe.txt'],
          },
        ],
        delayMs: 1,
      },
      workers: [{ write: { 'probe.txt': 'ok\n' }, lines: ['已写入 probe.txt'], exit: 0, lineDelayMs: 1 }],
    });
    await kernel.api('POST', `/api/sessions/${consentSessionId}/messages`, {
      content: '/plan 请为工作区生成并执行一次验证命令授权探测任务，写入 probe.txt 并提交验收',
    });
    const consentCard = await waitForPlanCard(kernel, seed, consentSessionId, 1, `${scenario} consent plan card`);
    await approveCard(kernel, consentSessionId, consentCard);
    const pendingCmd = await waitForPendingCommand(kernel, seed, consentSessionId, consentCard, workspaceKey, `${scenario} pending workspace command`);
    const decided = await kernel.api('POST', `/api/workspace-commands/${pendingCmd.id}/decision`, {
      decision: 'approve',
      contentHash: pendingCmd.contentHash,
    });
    if (decided.status !== 200) {
      throw new Error(`${scenario} approve workspace command failed (${decided.status}): ${JSON.stringify(decided.body)}`);
    }
    await kernel.api('DELETE', `/api/sessions/${consentSessionId}`);

    const sampleTsContent = [
      '// Updated sample module for syntax-highlighted diff verification',
      'export interface GreetingOptions {',
      '  name: string;',
      '  excited?: boolean;',
      '  repeat?: number;',
      '}',
      '',
      'const DEFAULT_REPEAT = 1;',
      '',
      '/** Format a greeting message with optional emphasis and repetition. */',
      'export function formatGreeting(options: GreetingOptions): string {',
      "  const suffix = options.excited ? '!' : '.';",
      '  const count = Math.max(1, options.repeat ?? DEFAULT_REPEAT);',
      '  const base = `Hello, ${options.name.trim()}${suffix}`;',
      "  return Array.from({ length: count }, () => base).join(' ');",
      '}',
      '',
      'export async function greetAll(names: readonly string[]): Promise<string[]> {',
      '  const results: string[] = [];',
      '  for (const name of names) {',
      '    if (name.length === 0) {',
      '      continue;',
      '    }',
      '    results.push(formatGreeting({ name, excited: true, repeat: 2 }));',
      '  }',
      '  return results;',
      '}',
      '',
    ].join('\n');

    const xssSampleTsContent = [
      'const a = "<img src=x onerror=window.__af_xss=1>";',
      'const b = "</script><script>window.__af_xss=2</script>";',
      'const c = "<b>bold</b>";',
      '',
    ].join('\n');

    const bigLines: string[] = ['line-0000'];
    for (let i = 1; i < 5100; i += 1) {
      bigLines.push('x');
    }
    const bigTxtContent = `${bigLines.join('\n')}\n`;

    const tasks = [
      {
        id: 'sample',
        agentId: 'codex',
        title: '更新示例模块',
        role: 'implement',
        writeScope: ['src/sample.ts', 'src/xss-sample.ts'],
        targetFiles: ['src/sample.ts', 'src/xss-sample.ts'],
        dependsOn: [],
        executionSpec: '更新 src/sample.ts 并写入 src/xss-sample.ts',
        acceptanceCriteria: ['包含语法高亮样本代码与 HTML 字符转义样本'],
      },
      {
        id: 'big',
        agentId: 'codex',
        title: '写入大文本',
        role: 'implement',
        writeScope: ['big.txt'],
        targetFiles: ['big.txt'],
        dependsOn: ['sample'],
        executionSpec: '写入超过阈值的 big.txt',
        acceptanceCriteria: ['写入大文件'],
      },
    ];
    writeScript(homeDir, {
      plan: { markdown: '核对语法高亮交付', tasks, delayMs: 1 },
      workers: [
        { match: '[执行单] big', write: { 'big.txt': bigTxtContent }, lines: ['已写入 big.txt。'], exit: 0, lineDelayMs: 1 },
        {
          match: '[执行单] sample',
          write: { 'src/sample.ts': sampleTsContent, 'src/xss-sample.ts': xssSampleTsContent },
          lines: ['已写入 src/sample.ts 和 src/xss-sample.ts。'],
          exit: 0,
          lineDelayMs: 1,
        },
      ],
      review: {
        verdict: 'PASS',
        message: '合成验收样例',
      },
    });
    const sent = await kernel.api('POST', `/api/sessions/${sessionId}/messages`, {
      content: '/plan 请按架构设计方案拆分两个依赖子任务核对语法高亮交付并排查并发边界：先实现示例接口 src/sample.ts，再编写大文本交付说明 big.txt',
    });
    if (sent.status < 200 || sent.status >= 300) throw new Error(`${scenario} plan message failed (${sent.status})`);
    const card = await waitForPlanCard(kernel, seed, sessionId, 2, `${scenario} plan card`);
    const planId = card.planPayload!.planId;
    const runId = `run_${planId}`;
    const approved = await approveCard(kernel, sessionId, card);
    if (approved.status !== 200) throw new Error(`${scenario} approve failed (${approved.status}): ${JSON.stringify(approved.body)}`);

    await waitForSeed(seed, sessionId, `${scenario} delivery (MERGED)`, async () => {
      const run = await lookAtRun(kernel, sessionId, runId);
      if (run.delivery?.reason === 'MERGED') return { done: run.delivery };
      return run.ended ? { failed: `ended as ${run.state}` } : { state: run.state };
    });
    return;
  }

  if (scenario === 'RELAY') {
    // Seeded 100% via HTTP + scripted CLI stubs (zero SQL): codex completes `api` then exits 17 on `docs`,
    // leaving an INTERRUPTED run ready for browser reassignment to gemini and continuation.
    initGitRepo(workspace, gitEnv);
    writeScript(homeDir, {
      plan: {
        markdown: '最后一个名额 · 预约接口与说明',
        tasks: [
          {
            id: 'api',
            agentId: 'codex',
            title: '实现预约接口',
            executionSpec: '按要求交付文件',
            role: 'implement',
            writeScope: ['api.txt'],
            targetFiles: ['api.txt'],
            dependsOn: [],
            acceptanceCriteria: ['交付 api.txt'],
          },
          {
            id: 'docs',
            agentId: 'codex',
            title: '编写说明',
            executionSpec: '按要求交付文件',
            role: 'implement',
            writeScope: ['docs.txt'],
            targetFiles: ['docs.txt'],
            dependsOn: ['api'],
            acceptanceCriteria: ['交付 docs.txt'],
          },
        ],
        delayMs: 1,
      },
      workers: [
        {
          match: '[断点交接]',
          write: { 'docs.txt': 'checked\n' },
          lines: ['已核对交付文件并完成实际写入。'],
          exit: 0,
          lineDelayMs: 1,
        },
        {
          match: '[执行单] docs',
          write: { 'docs.txt': 'DRAFT\n' },
          lines: ['已核对交付文件并完成实际写入。'],
          exit: 17,
          lineDelayMs: 1,
        },
        {
          match: '[执行单] api',
          write: { 'api.txt': 'checked\n' },
          lines: ['已核对交付文件并完成实际写入。'],
          exit: 0,
          lineDelayMs: 1,
        },
      ],
    });
    const sent = await kernel.api('POST', `/api/sessions/${sessionId}/messages`, {
      content: '/plan 请按方案拆分两个依赖子任务处理最后一个名额：先实现预约接口 api.txt，再编写说明 docs.txt',
    });
    if (sent.status < 200 || sent.status >= 300) throw new Error(`RELAY plan message failed (${sent.status})`);
    const card = await waitForPlanCard(kernel, seed, sessionId, 2, 'RELAY plan card');
    const approved = await approveCard(kernel, sessionId, card);
    if (approved.status !== 200) throw new Error(`RELAY approve failed (${approved.status})`);
    const relayRunId = `run_${card.planPayload!.planId}`;
    await waitForSeed(seed, sessionId, 'RELAY interrupted recovery preview', async () => {
      const run = await lookAtRun(kernel, sessionId, relayRunId);
      if (run.recovery) return { done: run.recovery };
      return run.ended ? { failed: `ended as ${run.state} without a recovery preview` } : { state: run.state };
    });
    return;
  }

  if (scenario === 'DESK_FAILURE') {
    // Seeded 100% via HTTP + scripted worker CLI stub (zero SQL): `@gemini` direct dispatch
    // whose scripted CLI exits 1, putting the gemini thread in FAILED without creating a plan card.
    initGitRepo(workspace, gitEnv);
    writeScript(homeDir, {
      workers: [
        // Asked for by check_injection_across_runs (held_form_checks.py): the first run leaves an empty file, so that the
        // member runs once more; both say back what they are told.
        { match: '强制回读：', lines: ['第二次运行'], hang: true },
        { match: '整理预约说明', write: { 'docs/empty.txt': '' }, lines: ['等着'], hang: true, leaveAt: '收工' },
        // Asked for by check_live_injection (held_form_checks.py): waits and says back what it is told. First, since its
        // prompt also names the task before it.
        { match: '改写预约接口', lines: ['等着'], hang: true },
        { match: '复核预约接口', lines: ['未成功退出'], exit: 1, lineDelayMs: 1 },
      ],
    });
    const sent = await kernel.api('POST', `/api/sessions/${sessionId}/messages`, {
      content: '@gemini 复核预约接口',
    });
    if (sent.status < 200 || sent.status >= 300) throw new Error(`DESK_FAILURE message failed (${sent.status}): ${JSON.stringify(sent.body)}`);
    await waitForSeed(seed, sessionId, 'DESK_FAILURE failed gemini thread', async () => {
      const thread = (await lookAtSession(kernel, sessionId)).threads.find((t) => t.agentId === 'gemini');
      if (thread?.status === 'FAILED') return { done: true };
      if (thread?.status === 'DONE') return { failed: 'the gemini thread is DONE, expected FAILED' };
      return { state: thread ? `gemini ${thread.status}` : 'no gemini thread' };
    });
    return;
  }

  if (scenario === 'STATES') {
    // SQLite write (table `thread_nodes`, DDL: crates/kernel/sql/001_core.sql:33-54):
    // 7 threads across all 3D office member states (RUNNING/PENDING/FAILED/REVIEWING/REWORKING/DONE + absent opencode).
    const rows = [
      { id: 'thr_state_codex', agentId: 'codex', agentName: 'Codex CLI', title: '实现预约接口', status: 'RUNNING', progress: 40, latestLine: '正在写并发锁', attempt: 1 },
      { id: 'thr_state_gemini', agentId: 'gemini', agentName: 'Gemini CLI', title: '编写帮助文档', status: 'PENDING', progress: 0, latestLine: '排队中', attempt: 1 },
      { id: 'thr_state_qwen', agentId: 'qwen', agentName: 'Qwen Code', title: '复核预约接口', status: 'FAILED', progress: 30, latestLine: '未成功退出', attempt: 1 },
      { id: 'thr_state_kimi', agentId: 'kimi', agentName: 'Kimi Code CLI', title: '检查重复预约', status: 'REVIEWING', progress: 88, latestLine: '正在抓取 Diff 并进行质量验收...', attempt: 1 },
      { id: 'thr_state_cursor', agentId: 'cursor', agentName: 'Cursor CLI', title: '同步按钮状态', status: 'REWORKING', progress: 20, latestLine: '按验收意见修改', attempt: 2 },
      { id: 'thr_state_copilot', agentId: 'copilot', agentName: 'GitHub Copilot CLI', title: '整理登录页', status: 'DONE', progress: 100, latestLine: '已回传', attempt: 1 },
      { id: 'thr_state_opencode', agentId: 'opencode', agentName: 'OpenCode', title: '补充接口测试', status: 'DONE', progress: 100, latestLine: '已回传', attempt: 1 },
    ] as const;
    const db = openFixtureDb(kernel.dbPath);
    try {
      const baseTs = Date.now() - 10_000;
      const stmt = db.prepare(
        `INSERT INTO thread_nodes (
          id, session_id, agent_id, agent_name, title, status, progress,
          execution_spec, target_files_json, attachments_json, latest_line,
          log_snapshot, receipt_json, attempt, max_attempts, rework_reason,
          worktree_path, created_at, updated_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
      );
      for (let i = 0; i < rows.length; i++) {
        const r = rows[i];
        stmt.run(
          r.id,
          sessionId,
          r.agentId,
          r.agentName,
          r.title,
          r.status,
          r.progress,
          '截图场景',
          '[]',
          '[]',
          r.latestLine,
          'fixture-only',
          null,
          r.attempt,
          3,
          null,
          null,
          baseTs + i * 100,
          baseTs + i * 100,
        );
      }
    } finally {
      db.close();
    }
    // HTTP readback verification via GET /api/sessions/:id.
    const rb = await kernel.api<{ session: BootstrapSession['activeSession'] }>('GET', `/api/sessions/${sessionId}`);
    if (rb.status !== 200) throw new Error(`STATES readback failed (${rb.status})`);
    const thrs = rb.body?.session?.threads ?? [];
    for (const r of rows) {
      const found = thrs.find((t) => t.id === r.id && t.agentId === r.agentId && t.status === r.status);
      if (!found) throw new Error(`STATES readback missing thread ${r.id} (${r.status})`);
    }
    return;
  }

  if (scenario === 'REVIEWING' || scenario === 'REWORKING') {
    // SQLite write #1 (table `thread_nodes`, DDL: crates/kernel/sql/001_core.sql:33-54):
    // Unreachable stably via HTTP + CLI stub because in `crates/kernel/src/orchestrator/worker.rs`:
    // - REVIEWING (line 612) only lasts for local git diff + syntax verification with no external CLI hook;
    // - REWORKING (line 672) is immediately overwritten back to RUNNING on line 513 once attempt 2 enters its worktree.
    const isReviewing = scenario === 'REVIEWING';
    const expectedId = isReviewing ? 'thr_fixture_reviewing' : 'thr_fixture_reworking';
    const expectedAttempt = isReviewing ? 1 : 2;
    const db = openFixtureDb(kernel.dbPath);
    try {
      const now = Date.now();
      db.prepare(
        `INSERT INTO thread_nodes (
          id, session_id, agent_id, agent_name, title, status, progress,
          execution_spec, target_files_json, attachments_json, latest_line,
          log_snapshot, receipt_json, attempt, max_attempts, rework_reason,
          worktree_path, created_at, updated_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
      ).run(
        expectedId,
        sessionId,
        'codex',
        'Codex CLI',
        '检查重复预约',
        scenario,
        isReviewing ? 88 : 20,
        '测试场景',
        '[]',
        '[]',
        isReviewing ? '正在抓取 Diff 并进行质量验收...' : '按验收意见修改',
        'fixture-only',
        null,
        expectedAttempt,
        3,
        null,
        null,
        now,
        now,
      );
    } finally {
      db.close();
    }
    const readback = await kernel.api<{ session: BootstrapSession['activeSession'] }>('GET', `/api/sessions/${sessionId}`);
    if (readback.status !== 200) throw new Error(`${scenario} readback failed (${readback.status})`);
    const thr = readback.body?.session?.threads?.find((t) => t.id === expectedId);
    if (!thr || thr.agentId !== 'codex' || thr.status !== scenario || thr.attempt !== expectedAttempt) {
      throw new Error(`${scenario} readback mismatch: ${JSON.stringify(thr)}`);
    }
    return;
  }

  // Delivery receipt scenarios: AWAITING_MERGE, MERGED, CHECK_PERMISSION, MISSING_DEPENDENCY, INCOMPLETE_DIFF, WORKBENCH.
  const deliveryScenarios = ['AWAITING_MERGE', 'MERGED', 'CHECK_PERMISSION', 'MISSING_DEPENDENCY', 'INCOMPLETE_DIFF', 'WORKBENCH'];
  if (!deliveryScenarios.includes(scenario)) {
    throw new Error(`Unsupported Rust fixture scenario: ${scenario}`);
  }
  const effectiveScenario = scenario === 'WORKBENCH' ? 'AWAITING_MERGE' : scenario;

  const git = initGitRepo(workspace, gitEnv);
  const baseline = git('rev-parse', 'HEAD');
  const branch = 'agentoffice/run-demo';
  git('switch', '-q', '-c', branch);
  writeFileSync(path.join(workspace, 'api.txt'), 'ok');
  git('add', '.');
  git('commit', '-qm', 'candidate');
  const sha = git('rev-parse', 'HEAD');
  git('switch', '-q', 'main');
  if (effectiveScenario === 'MERGED') git('merge', '--ff-only', sha);
  if (effectiveScenario === 'AWAITING_MERGE') writeFileSync(path.join(workspace, 'notes.txt'), 'draft');

  // Set approved checks via HTTP PUT /api/routing-policy when required, then read the canonical policy object
  // from GET /api/routing-policy so `managedRun.policy` matches `recovery.rs:assert_policy` exactly.
  if (effectiveScenario !== 'CHECK_PERMISSION') {
    const putPolicy = await kernel.api('PUT', '/api/routing-policy', {
      approvedVerificationChecksByWorkspace: { [workspaceKey]: ['test'] },
    });
    if (putPolicy.status !== 200) {
      throw new Error(`PUT /api/routing-policy failed (${putPolicy.status}): ${JSON.stringify(putPolicy.body)}`);
    }
  }
  const gotPolicy = await kernel.api<{ policy?: Record<string, unknown> }>('GET', '/api/routing-policy');
  if (gotPolicy.status !== 200) {
    throw new Error(`GET /api/routing-policy failed (${gotPolicy.status}): ${JSON.stringify(gotPolicy.body)}`);
  }
  const policy = gotPolicy.body?.policy ?? gotPolicy.body;

  const goal = '避免最后一个名额被重复预约';
  const planId = 'plan_demo';
  const runId = `run_${planId}`;
  const passed = effectiveScenario === 'MERGED' || effectiveScenario === 'AWAITING_MERGE';
  const task = {
    id: 'api',
    title: '检查重复预约',
    executionSpec: '处理并发写入',
    agentId: 'codex',
    targetFiles: ['api.txt'],
    writeScope: ['api.txt'],
    role: 'implement',
    acceptanceCriteria: ['仅一个请求可成功'],
    dependsOn: [],
  };

  // SQLite writes #1/#2/#3 for delivery-card scenarios:
  // - Table `thread_nodes` (crates/kernel/sql/001_core.sql:33-54)
  // - Table `messages` (crates/kernel/sql/001_core.sql:15-28)
  // - Table `app_settings` key `orchestration_run:run_plan_demo` (crates/kernel/sql/001_core.sql:112-116)
  // Unreachable via HTTP + stub because:
  // (a) `verify-desk-browser.py:237` asserts `[data-delivery-run="run_plan_demo"]`, while HTTP plan creation
  //     always generates a random `plan_<uuid>` / `run_plan_<uuid>` ID;
  // (b) `MISSING_DEPENDENCY` and `INCOMPLETE_DIFF` require synthetic `blockReason`, `coverage.readable=false`,
  //     and `impact` payloads that cannot be driven through a minimal workspace stub.
  const db = openFixtureDb(kernel.dbPath);
  const userMsgId = 'msg_fixture_user';
  const planMsgId = 'msg_fixture_plan';
  const mainThreadId = 'thr_fixture_api';
  const extraThreads =
    effectiveScenario === 'INCOMPLETE_DIFF'
      ? [
          { id: 'thr_fixture_fe', agentId: 'codex', agentName: 'Codex CLI', title: '前端交付' },
          { id: 'thr_fixture_doc', agentId: 'gemini', agentName: 'Gemini CLI', title: '文档交付' },
        ]
      : [];
  try {
    // Space timestamps explicitly (1000ms apart) so chat ordering matches TS fixture deterministically:
    // user message -> plan approval card -> thread dispatch summary ("把活分给了 1 位成员").
    const baseTs = Date.now() - 5000;

    const insertMsg = db.prepare(
      `INSERT INTO messages (
        id, session_id, sender_id, sender_name, type, content,
        attachments_json, skill_used, plan_payload_json, linked_thread_id, timestamp
      ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
    );
    insertMsg.run(userMsgId, sessionId, 'user', '我', 'USER_TEXT', goal, '[]', null, null, null, baseTs);
    insertMsg.run(
      planMsgId,
      sessionId,
      session.supervisorAgentId,
      '主控',
      'PLAN_APPROVAL_CARD',
      '最后一席 · 验收并发预约',
      '[]',
      null,
      JSON.stringify({
        planId,
        runId,
        status: 'APPROVED',
        planMarkdown: '最后一席 · 验收并发预约',
        originalGoal: goal,
        originMessageId: userMsgId,
        revisionCount: 0,
        proposedTasks: [task],
        graphVersion: 1,
        remainingStages: [[{ ...task, id: 'ui', title: '同步按钮状态' }]],
        planningInfo: { source: 'cli', stage: 1, stageCount: 2, elapsedMs: 1, repair: false, attempts: [] },
      }),
      null,
      baseTs + 1000,
    );

    const insertThread = db.prepare(
      `INSERT INTO thread_nodes (
        id, session_id, agent_id, agent_name, title, status, progress,
        execution_spec, target_files_json, attachments_json, latest_line,
        log_snapshot, receipt_json, attempt, max_attempts, rework_reason,
        worktree_path, created_at, updated_at
      ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
    );
    insertThread.run(
      mainThreadId,
      sessionId,
      'codex',
      'Codex CLI',
      task.title,
      'DONE',
      100,
      task.executionSpec,
      JSON.stringify(task.targetFiles),
      '[]',
      '已回传',
      'DO_NOT_EXPORT',
      JSON.stringify({
        status: 'PASSED',
        durationMs: 1,
        filesChanged: 1,
        additions: 1,
        deletions: 0,
        summary: '已回传',
        files: [],
        verifiedAt: 100,
      }),
      1,
      3,
      null,
      null,
      baseTs + 2000,
      baseTs + 2000,
    );
    for (let i = 0; i < extraThreads.length; i++) {
      const extra = extraThreads[i];
      insertThread.run(
        extra.id,
        sessionId,
        extra.agentId,
        extra.agentName,
        extra.title,
        'DONE',
        100,
        '模拟展示',
        '[]',
        '[]',
        '已回传',
        '',
        null,
        1,
        3,
        null,
        null,
        baseTs + 2100 + i * 100,
        baseTs + 2100 + i * 100,
      );
    }

    const managedRun: Record<string, unknown> = {
      schemaVersion: 1,
      revision: 1,
      revisionCount: 0,
      supervisorId: session.supervisorAgentId,
      runId,
      planId,
      sessionId,
      workspace: workspaceKey,
      workspaceKey,
      repository: realpathSync.native(path.join(workspace, '.git')),
      originalBranch: 'refs/heads/main',
      goal,
      originMessageId: userMsgId,
      originalSha: baseline,
      allowAutoPublish: true,
      policy,
      tasks: [task],
      graphVersion: 1,
      remainingStages: [[{ ...task, id: 'ui', title: '同步按钮状态' }]],
      phase: passed ? (effectiveScenario === 'MERGED' ? 'PUBLISHED' : 'REVIEWED') : 'BLOCKED',
      calls: [
        {
          id: 'first',
          role: 'worker',
          task: 'api',
          attempt: 1,
          channel: 'cli',
          source: 'cli',
          model: 'demo-cli-v1',
          input: 1500,
          output: 350,
          status: 'completed',
        },
        {
          id: 'review1',
          role: 'review',
          attempt: 1,
          channel: 'api',
          source: 'api',
          model: 'demo-api-v1',
          input: 2000,
          output: 100,
          status: 'failed',
          rate: { asOf: '2025-01-01', currency: 'USD', inputPerMillion: 1, outputPerMillion: 2 },
        },
      ],
      preflight: { sha, manager: 'npm', scripts: ['test'], locks: ['package-lock.json'], eligible: false, note: '演示项目' },
      threadIds: [mainThreadId, ...extraThreads.map((t) => t.id)],
      taskThreads: { api: mainThreadId },
      candidateBranch: branch,
      candidateSha: sha,
      settled: true,
      attempts: [
        {
          id: 'first',
          taskId: 'api',
          threadId: mainThreadId,
          agentId: 'codex',
          input: baseline,
          before: baseline,
          after: sha,
          dependencies: {},
          path: workspaceKey,
          branch,
          startedAt: 1,
          exitedAt: 2,
          exitCode: 0,
          receipt: 'PASSED',
        },
      ],
      ...(effectiveScenario === 'INCOMPLETE_DIFF'
        ? {
            impact: [
              {
                sha: baseline,
                criterion: 'api:1',
                label: '并发预约仅一次成功',
                direct: ['api'],
                downstream: ['ui'],
                threads: [mainThreadId, extraThreads[1].id],
              },
            ],
            coverage: {
              sha,
              files: [{ name: 'src/booking.ts', bytes: 70000, binary: false, removed: false }],
              bytes: 70100,
              inventoryComplete: true,
              readable: false,
              expected: 3,
              blocks: [],
              constraints: ['api → ui'],
            },
          }
        : {}),
      ...(passed
        ? { publishIntent: sha, review: { sha, checks: ['test'], passed: true, reasons: ['已核对'] } }
        : { blockReason: effectiveScenario }),
    };

    db.prepare('INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?, ?, ?)').run(
      `orchestration_run:${runId}`,
      JSON.stringify(managedRun),
      baseTs + 3000,
    );
  } finally {
    db.close();
  }

  // HTTP readback verification for SQL-seeded delivery scenario records.
  const sessRes = await kernel.api<{ session: BootstrapSession['activeSession'] }>('GET', `/api/sessions/${sessionId}`);
  if (sessRes.status !== 200) throw new Error(`${scenario} session readback failed (${sessRes.status})`);
  const msgs = sessRes.body?.session?.messages ?? [];
  const thrs = sessRes.body?.session?.threads ?? [];
  const rbUser = msgs.find((m) => m.id === userMsgId && m.type === 'USER_TEXT');
  const rbPlan = msgs.find(
    (m) =>
      m.id === planMsgId &&
      m.type === 'PLAN_APPROVAL_CARD' &&
      m.planPayload?.planId === planId &&
      m.planPayload?.runId === runId &&
      m.planPayload?.status === 'APPROVED',
  );
  const rbMainThr = thrs.find((t) => t.id === mainThreadId && t.status === 'DONE');
  if (!rbUser || !rbPlan || !rbMainThr || thrs.length !== 1 + extraThreads.length) {
    throw new Error(`${scenario} session readback mismatch: msgs=${msgs.length}, thrs=${thrs.length}`);
  }
  if ((rbPlan.timestamp ?? 0) >= (rbMainThr.createdAt ?? 0)) {
    throw new Error(`${scenario} timestamp ordering mismatch: plan=${rbPlan.timestamp} >= thread=${rbMainThr.createdAt}`);
  }
  const delivRes = await kernel.api<{ deliveries: Array<{ runId: string; reason?: string; canCheck?: boolean; revision?: number }> }>(
    'GET',
    `/api/sessions/${sessionId}/recoveries`,
    undefined,
    { 'x-delivery-view': '1' },
  );
  if (delivRes.status !== 200) throw new Error(`${scenario} deliveries readback failed (${delivRes.status})`);
  const rbDeliv = delivRes.body?.deliveries?.find((d) => d.runId === runId);
  if (!rbDeliv || rbDeliv.reason !== effectiveScenario || rbDeliv.revision !== 1 || (effectiveScenario === 'AWAITING_MERGE' && rbDeliv.canCheck !== true)) {
    throw new Error(`${scenario} delivery readback mismatch for ${runId}: ${JSON.stringify(rbDeliv)}`);
  }

  if (scenario === 'WORKBENCH') {
    const secondDir = path.join(homeDir, '并行验证·长项目目录', 'last-seat');
    mkdirSync(secondDir, { recursive: true });
    const created = await kernel.api<{ session: BootstrapSession['activeSession'] }>('POST', '/api/sessions', {
      title: '说明评审',
      workspacePath: secondDir,
    });
    if (created.status !== 200 && created.status !== 201) {
      throw new Error(`WORKBENCH create second session failed (${created.status})`);
    }
    const otherId = created.body?.session?.session?.id;
    if (!otherId) throw new Error(`WORKBENCH second session missing id: ${JSON.stringify(created.body)}`);

    // SQLite write (table `messages`, DDL: crates/kernel/sql/001_core.sql:15-28):
    // Pending plan card with fixed `planId: 'plan_beta'` and empty proposedTasks on the second session.
    const db2 = openFixtureDb(kernel.dbPath);
    try {
      db2
        .prepare(
          `INSERT INTO messages (
            id, session_id, sender_id, sender_name, type, content,
            attachments_json, skill_used, plan_payload_json, linked_thread_id, timestamp
          ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
        )
        .run(
          'msg_fixture_plan_beta',
          otherId,
          'supervisor',
          '主控',
          'PLAN_APPROVAL_CARD',
          '验证二号方案',
          '[]',
          null,
          JSON.stringify({
            status: 'PENDING',
            planId: 'plan_beta',
            planMarkdown: '仅二号确认',
            proposedTasks: [],
            revisionCount: 0,
            feedbackHistory: [],
          }),
          null,
          Date.now(),
        );
    } finally {
      db2.close();
    }

    // HTTP readback verification of the second session's pending plan card.
    const rbOther = await kernel.api<{ session: BootstrapSession['activeSession'] }>('GET', `/api/sessions/${otherId}`);
    const hasBeta = rbOther.body?.session?.messages?.some(
      (m) => m.type === 'PLAN_APPROVAL_CARD' && m.planPayload?.planId === 'plan_beta' && m.planPayload?.status === 'PENDING',
    );
    if (rbOther.status !== 200 || !hasBeta) {
      throw new Error(`WORKBENCH second session readback failed (${rbOther.status})`);
    }

    await new Promise((r) => setTimeout(r, 15));
    const renamed = await kernel.api('PATCH', `/api/sessions/${sessionId}`, { title: '接口验收' });
    if (renamed.status !== 200) throw new Error(`WORKBENCH rename primary session failed (${renamed.status})`);
  }
}

export interface RunRustFixtureOptions {
  exitWhenStdinCloses?: boolean;
}

export async function runRustFixture(
  port: string | number,
  scenario: string,
  options: RunRustFixtureOptions = {},
): Promise<void> {
  const exitWhenStdinCloses = Boolean(options.exitWhenStdinCloses);
  // `native`: a folder may have a short name on Windows (`ABCDEF~1`, as in many a TEMP). Only this one writes it out, as the
  // kernel does, which compares the stored repository with what it finds.
  const home = realpathSync.native(homedir());
  if (!/^af-browser-/.test(path.basename(home)) || !port) {
    throw new Error('仅供隔离的浏览器测试调用');
  }
  const workspace = path.join(home, 'last-seat');
  mkdirSync(workspace, { recursive: true });

  // For WORKBENCH turn 0, seed a minimal pre-existing schema-v0 SQLite file before the Rust kernel
  // opens it so the kernel exercises its real P17 pre-upgrade backup (`history.db.schema-v0.bak`).
  if (scenario === 'WORKBENCH') {
    const dataDir = path.join(home, '.agenthub');
    mkdirSync(dataDir, { recursive: true });
    const preDbPath = path.join(dataDir, 'history.db');
    if (!existsSync(preDbPath)) {
      const preDb = new DatabaseSync(preDbPath);
      try {
        preDb.exec('PRAGMA user_version = 0; CREATE TABLE _af_pre_upgrade (id INTEGER); DROP TABLE _af_pre_upgrade;');
      } finally {
        preDb.close();
      }
    }
  }

  const installedClis =
    scenario === 'CROWD'
      ? CROWD_CLI_BINARIES.slice(0, Math.min(CROWD_CLI_BINARIES.length, readCrowdSize(home)))
      : scenario === 'STATES'
        ? ['claude', 'codex', 'gemini', 'qwen', 'kimi', 'cursor-agent', 'copilot']
        : ['EMPTY', 'INSIGHTS', 'HISTORY', 'RC', 'WORKBENCH_RESTART', 'PLUGINS'].includes(scenario)
          ? []
          : scenario === 'QUALITY' || scenario === 'QUALITY_PASS' || scenario === 'DIFF_HIGHLIGHT'
            ? ['claude', 'codex']
            : ['claude', 'codex', 'gemini'];
  const scriptedClis = scenario === 'CROWD' || scenario === 'STATES' || scenario === 'WORLD_FUNDED' || scenario === 'WORLD_RESTART' ? [] : installedClis;

  const kernel = await startRustFixtureKernel({
    homeDir: home,
    workspace,
    port,
    installedClis,
    scriptedClis,
  });

  let shutdownPromise: Promise<void> | undefined;
  let mcpChild: ChildProcess | undefined;
  const stopMcp = async () => {
    if (!mcpChild || mcpChild.exitCode !== null || mcpChild.signalCode !== null) return;
    const child = mcpChild;
    const exited = new Promise<void>((resolve) => child.once('exit', () => resolve()));
    try {
      child.stdin?.end();
    } catch {
      // ignore
    }
    const timer = setTimeout(() => {
      if (child.exitCode === null && child.signalCode === null) {
        try {
          child.kill('SIGKILL');
        } catch {
          // ignore
        }
      }
    }, 5000);
    await exited;
    clearTimeout(timer);
  };
  const shutdown = (exitCode: number) => {
    if (shutdownPromise) return shutdownPromise;
    shutdownPromise = (async () => {
      await stopMcp();
      await kernel.stop();
      if (exitWhenStdinCloses) {
        await new Promise<void>((resolve) => {
          process.stdout.write('AF_STOPPED\n', () => resolve());
        });
        process.exitCode = exitCode;
        return;
      }
      process.exit(exitCode);
    })();
    return shutdownPromise;
  };
  process.on('SIGTERM', () => {
    void shutdown(0);
  });
  process.on('SIGINT', () => {
    void shutdown(0);
  });

  let stdinHandledByReadline = false;
  try {
    const seed = await watchSeedErrors(kernel);
    try {
      await seedScenario(kernel, home, workspace, scenario, seed);
    } finally {
      seed.close();
    }
    writeFileSync(path.join(home, 'fixture-session'), kernel.token, { mode: 0o600, flag: 'wx' });
    if (scenario === 'CROWD' || scenario === 'HISTORY' || scenario === 'RC') {
      stdinHandledByReadline = true;
      let cachedSessionId = '';
      let seq = 0;
      const getSessionId = async () => {
        if (cachedSessionId) return cachedSessionId;
        const boot = await kernel.api<BootstrapSession>('GET', '/api/bootstrap');
        cachedSessionId = boot.body.activeSession.session.id;
        return cachedSessionId;
      };
      const insertSilentMessages = async (items: string[]) => {
        const sid = await getSessionId();
        const db = openFixtureDb(kernel.dbPath);
        const ids: string[] = [];
        try {
          const baseTs = Date.now();
          db.exec('BEGIN');
          const stmt = db.prepare(
            `INSERT INTO messages (
              id, session_id, sender_id, sender_name, type, content,
              attachments_json, skill_used, plan_payload_json, linked_thread_id, timestamp
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
          );
          for (let i = 0; i < items.length; i++) {
            const id = `msg_fixture_ctrl_${++seq}_${baseTs}`;
            ids.push(id);
            stmt.run(id, sid, 'user', '我', 'USER_TEXT', items[i], '[]', null, null, null, baseTs + i);
          }
          db.exec('COMMIT');
        } finally {
          db.close();
        }
        // HTTP readback verification for silent SQL inserts.
        const rb = await kernel.api<{ activeSession: { messages: Array<{ id: string; content: string }> } }>(
          'GET',
          '/api/bootstrap?timeline=1',
        );
        const lastId = ids.at(-1);
        const lastContent = items.at(-1);
        if (rb.status !== 200 || !rb.body?.activeSession?.messages?.some((m) => m.id === lastId && m.content === lastContent)) {
          throw new Error(`Control insert readback failed for ${lastContent}`);
        }
      };

      const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
      let chain = Promise.resolve();
      rl.on('line', (line) => {
        const trimmed = line.trim();
        if (!trimmed) return;
        chain = chain
          .then(async () => {
            const crowdMatch = /^CROWD\s+(\d+)$/.exec(trimmed);
            if (crowdMatch) {
              const n = syncCrowdStubs(path.join(home, 'bin'), Number(crowdMatch[1]));
              console.log(`CROWD_SYNCED ${n}`);
              return;
            }
            const singleMatch = /^INSERT_MESSAGE\s+(.+)$/.exec(trimmed);
            if (singleMatch) {
              await insertSilentMessages([singleMatch[1]]);
              console.log(`STORED ${singleMatch[1]}`);
              return;
            }
            const batchMatch = /^INSERT_MESSAGES\s+(\d+)\s+(\S+)$/.exec(trimmed);
            if (batchMatch) {
              const count = Number(batchMatch[1]);
              const prefix = batchMatch[2];
              const items = Array.from({ length: count }, (_, i) => `${prefix}${i + 1}`);
              await insertSilentMessages(items);
              console.log(`STORED_BATCH ${count}`);
            }
          })
          .catch((err) => {
            console.error(err);
            void shutdown(1);
          });
      });
      if (exitWhenStdinCloses) {
        rl.once('close', () => {
          chain = chain.then(() => shutdown(0));
        });
      }
    }
    if (scenario === 'PLUGINS') {
      stdinHandledByReadline = true;
      // Spawn a real isolated `--mcp-stdio` child process sharing the same temporary HOME/DB.
      const boot = await kernel.api<BootstrapSession>('GET', '/api/bootstrap');
      if (boot.status !== 200) throw new Error(`PLUGINS GET /api/bootstrap failed (${boot.status})`);
      const sid = boot.body.activeSession.session.id;
      const bin = resolveRustKernelBin();
      const mcpEnv = buildIsolatedEnv({
        homeDir: home,
        workspace,
        uiDist: path.resolve(REPO_ROOT, 'packages', 'ui', 'dist'),
        port: 0,
        pathDirs: prepareIsolatedBin(path.join(home, 'bin'), []),
      });
      mcpChild = spawn(bin, ['--mcp-stdio'], {
        cwd: workspace,
        env: mcpEnv,
        stdio: ['pipe', 'pipe', 'pipe'],
        windowsHide: true,
      });
      let mcpStderr = '';
      mcpChild.stderr?.on('data', (chunk: Buffer) => {
        mcpStderr = (mcpStderr + chunk.toString('utf8')).slice(-8000);
      });
      const pendingRpc = new Map<number, (msg: { result?: { isError?: boolean }; error?: unknown }) => void>();
      let rpcBuf = '';
      mcpChild.stdout?.on('data', (chunk: Buffer) => {
        rpcBuf += chunk.toString('utf8');
        let nl: number;
        while ((nl = rpcBuf.indexOf('\n')) >= 0) {
          const line = rpcBuf.slice(0, nl).trim();
          rpcBuf = rpcBuf.slice(nl + 1);
          if (!line) continue;
          try {
            const msg = JSON.parse(line) as { id?: number; result?: { isError?: boolean }; error?: unknown };
            if (typeof msg.id === 'number') {
              const fn = pendingRpc.get(msg.id);
              if (fn) {
                pendingRpc.delete(msg.id);
                fn(msg);
              }
            }
          } catch {
            // ignore non-JSON lines
          }
        }
      });
      let nextRpcId = 1;
      const rpc = (method: string, params: unknown) =>
        new Promise<{ result?: { isError?: boolean }; error?: unknown }>((resolve, reject) => {
          const id = nextRpcId++;
          const timer = setTimeout(() => {
            pendingRpc.delete(id);
            reject(new Error(`MCP ${method} timed out\n${mcpStderr}`));
          }, 30_000);
          pendingRpc.set(id, (msg) => {
            clearTimeout(timer);
            resolve(msg);
          });
          mcpChild!.stdin!.write(`${JSON.stringify({ jsonrpc: '2.0', id, method, params })}\n`);
        });
      await rpc('initialize', {
        protocolVersion: '2025-06-18',
        capabilities: {},
        clientInfo: { name: 'plugin-selftest', version: '1.0.0' },
      });
      mcpChild.stdin!.write(`${JSON.stringify({ jsonrpc: '2.0', method: 'notifications/initialized' })}\n`);

      const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
      let chain = Promise.resolve();
      rl.on('line', (line) => {
        if (!line.trim()) return;
        chain = chain
          .then(async () => {
            const resp = await rpc('tools/call', {
              name: 'search_conversation_history',
              arguments: { session_id: sid, query: 'private-search-needle' },
            });
            const denied = Boolean(resp.error || resp.result?.isError);
            console.log(denied ? 'PLUGIN_DENIED' : 'PLUGIN_OK');
          })
          .catch((err) => {
            console.error(err);
            void shutdown(1);
          });
      });
      if (exitWhenStdinCloses) {
        rl.once('close', () => {
          chain = chain.then(() => shutdown(0));
        });
      }
    }
    console.log('AF_READY');
    if (exitWhenStdinCloses && !stdinHandledByReadline) {
      const onStdinEnd = () => {
        void shutdown(0);
      };
      if (process.stdin.readableEnded || process.stdin.destroyed) {
        onStdinEnd();
      } else {
        process.stdin.once('end', onStdinEnd);
        process.stdin.once('close', onStdinEnd);
        process.stdin.resume();
      }
    }
  } catch (err) {
    await kernel.stop();
    throw err;
  }

  // Keep running until terminated (or until the Rust kernel exits on its own).
  await new Promise<void>((resolve) => {
    kernel.child.once('exit', () => resolve());
  });
  await shutdown(0);
}
