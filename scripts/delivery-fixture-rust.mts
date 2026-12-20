// Rust-kernel browser fixture runner (default backend for scripts/delivery-fixture.mts).
// Starts the real `agentflagship-kernel` binary in an isolated temporary home directory,
// seeds scenarios primarily via HTTP + scripted CLI stubs (reusing packages/kernel-conformance),
// and falls back to direct SQLite writes (node:sqlite) only for states unreachable via HTTP + stubs.
import { execFileSync, spawn, type ChildProcess } from 'node:child_process';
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
  const candidate = path.join(repoRoot, 'target', 'release', exe);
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
  const dirs = [binDir];
  if (process.platform === 'win32') {
    dirs.push(path.dirname(process.execPath));
    if (git) dirs.push(path.dirname(git));
    const sysRoot = process.env.SystemRoot ?? process.env.SYSTEMROOT ?? 'C:\\Windows';
    dirs.push(path.join(sysRoot, 'System32'));
  } else {
    const nodeLink = path.join(binDir, 'node');
    if (!existsSync(nodeLink)) symlinkSync(process.execPath, nodeLink);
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

async function pollUntil<T>(fn: () => Promise<T | undefined>, timeoutMs: number, label: string): Promise<T> {
  const end = Date.now() + timeoutMs;
  for (;;) {
    const value = await fn();
    if (value !== undefined) return value;
    if (Date.now() > end) throw new Error(`Timed out waiting for ${label}`);
    await new Promise((r) => setTimeout(r, 80));
  }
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

function openFixtureDb(dbPath: string): DatabaseSync {
  const db = new DatabaseSync(dbPath);
  db.exec('PRAGMA busy_timeout = 5000;');
  return db;
}

async function seedScenario(
  kernel: RunningRustKernel,
  homeDir: string,
  workspace: string,
  scenario: string,
): Promise<void> {
  if (scenario === 'EMPTY' || scenario === 'CROWD') return;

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

  if (scenario === 'ADVICE') {
    // Seeded 100% via HTTP + scripted supervisor CLI stub (zero SQL).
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
      content: '/plan 接口和帮助文档分别交付',
    });
    if (sent.status < 200 || sent.status >= 300) throw new Error(`ADVICE message failed (${sent.status}): ${JSON.stringify(sent.body)}`);
    await pollUntil(async () => {
      const res = await kernel.api<{ session: BootstrapSession['activeSession'] }>('GET', `/api/sessions/${sessionId}`);
      const card = res.body?.session?.messages?.find(
        (m) => m.type === 'PLAN_APPROVAL_CARD' && m.planPayload?.status === 'PENDING' && (m.planPayload?.proposedTasks?.length ?? 0) > 0,
      );
      return card ? true : undefined;
    }, 15_000, 'ADVICE pending plan card');
    return;
  }

  if (scenario === 'DESK_FAILURE') {
    // Seeded 100% via HTTP + scripted worker CLI stub (zero SQL): `@gemini` direct dispatch
    // whose scripted CLI exits 1, putting the gemini thread in FAILED without creating a plan card.
    initGitRepo(workspace, gitEnv);
    writeScript(homeDir, {
      workers: [{ match: '复核预约接口', lines: ['未成功退出'], exit: 1, lineDelayMs: 1 }],
    });
    const sent = await kernel.api('POST', `/api/sessions/${sessionId}/messages`, {
      content: '@gemini 复核预约接口',
    });
    if (sent.status < 200 || sent.status >= 300) throw new Error(`DESK_FAILURE message failed (${sent.status}): ${JSON.stringify(sent.body)}`);
    await pollUntil(async () => {
      const res = await kernel.api<{ session: BootstrapSession['activeSession'] }>('GET', `/api/sessions/${sessionId}`);
      const failed = res.body?.session?.threads?.find((t) => t.agentId === 'gemini' && t.status === 'FAILED');
      return failed ? true : undefined;
    }, 20_000, 'DESK_FAILURE failed gemini thread');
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

  // Delivery receipt scenarios: AWAITING_MERGE, MERGED, CHECK_PERMISSION, MISSING_DEPENDENCY, INCOMPLETE_DIFF.
  const deliveryScenarios = ['AWAITING_MERGE', 'MERGED', 'CHECK_PERMISSION', 'MISSING_DEPENDENCY', 'INCOMPLETE_DIFF'];
  if (!deliveryScenarios.includes(scenario)) {
    throw new Error(`Unsupported Rust fixture scenario in F1a: ${scenario}`);
  }

  const git = initGitRepo(workspace, gitEnv);
  const baseline = git('rev-parse', 'HEAD');
  const branch = 'agentoffice/run-demo';
  git('switch', '-q', '-c', branch);
  writeFileSync(path.join(workspace, 'api.txt'), 'ok');
  git('add', '.');
  git('commit', '-qm', 'candidate');
  const sha = git('rev-parse', 'HEAD');
  git('switch', '-q', 'main');
  if (scenario === 'MERGED') git('merge', '--ff-only', sha);
  if (scenario === 'AWAITING_MERGE') writeFileSync(path.join(workspace, 'notes.txt'), 'draft');

  // Set approved checks via HTTP PUT /api/routing-policy when required.
  if (scenario !== 'CHECK_PERMISSION') {
    const putPolicy = await kernel.api('PUT', '/api/routing-policy', {
      approvedVerificationChecksByWorkspace: { [workspaceKey]: ['test'] },
    });
    if (putPolicy.status !== 200) {
      throw new Error(`PUT /api/routing-policy failed (${putPolicy.status}): ${JSON.stringify(putPolicy.body)}`);
    }
  }

  const goal = '避免最后一个名额被重复预约';
  const planId = 'plan_demo';
  const runId = `run_${planId}`;
  const passed = scenario === 'MERGED' || scenario === 'AWAITING_MERGE';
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
  const policy =
    scenario === 'CHECK_PERMISSION'
      ? { approvedVerificationChecksByWorkspace: {} }
      : { approvedVerificationChecksByWorkspace: { [workspaceKey]: ['test'] } };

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
    scenario === 'INCOMPLETE_DIFF'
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
      runId,
      planId,
      sessionId,
      workspace: workspaceKey,
      workspaceKey,
      repository: realpathSync(path.join(workspace, '.git')),
      originalBranch: 'refs/heads/main',
      goal,
      originMessageId: userMsgId,
      originalSha: baseline,
      policy,
      tasks: [task],
      graphVersion: 1,
      remainingStages: [[{ ...task, id: 'ui', title: '同步按钮状态' }]],
      phase: passed ? (scenario === 'MERGED' ? 'PUBLISHED' : 'REVIEWED') : 'BLOCKED',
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
      ...(scenario === 'INCOMPLETE_DIFF'
        ? {
            impact: [
              {
                sha: baseline,
                criterion: 'api:1',
                label: '并发预约仅一次成功',
                direct: ['api'],
                downstream: ['ui'],
                threads: [mainThreadId, extraThreads[0].id],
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
        : { blockReason: scenario }),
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
  const delivRes = await kernel.api<{ deliveries: Array<{ runId: string; state?: string; status?: string }> }>(
    'GET',
    `/api/sessions/${sessionId}/recoveries`,
    undefined,
    { 'x-delivery-view': '1' },
  );
  if (delivRes.status !== 200) throw new Error(`${scenario} deliveries readback failed (${delivRes.status})`);
  const rbDeliv = delivRes.body?.deliveries?.find((d) => d.runId === runId);
  if (!rbDeliv) {
    throw new Error(`${scenario} delivery readback missing ${runId}: ${JSON.stringify(delivRes.body)}`);
  }
}

export async function runRustFixture(port: string, scenario: string): Promise<void> {
  const home = realpathSync(homedir());
  if (!/^af-browser-/.test(path.basename(home)) || !port) {
    throw new Error('仅供隔离的浏览器测试调用');
  }
  const workspace = path.join(home, 'last-seat');
  mkdirSync(workspace, { recursive: true });

  const installedClis =
    scenario === 'CROWD'
      ? CROWD_CLI_BINARIES.slice(0, Math.min(CROWD_CLI_BINARIES.length, readCrowdSize(home)))
      : ['EMPTY', 'INSIGHTS', 'QUALITY', 'QUALITY_PASS', 'RELAY'].includes(scenario)
        ? []
        : ['claude', 'codex', 'gemini'];
  const scriptedClis = scenario === 'CROWD' ? [] : installedClis;

  const kernel = await startRustFixtureKernel({
    homeDir: home,
    workspace,
    port,
    installedClis,
    scriptedClis,
  });

  let stopping = false;
  const shutdown = async (exitCode: number) => {
    if (stopping) return;
    stopping = true;
    await kernel.stop();
    process.exit(exitCode);
  };
  process.on('SIGTERM', () => {
    void shutdown(0);
  });
  process.on('SIGINT', () => {
    void shutdown(0);
  });

  try {
    await seedScenario(kernel, home, workspace, scenario);
    writeFileSync(path.join(home, 'fixture-session'), kernel.token, { mode: 0o600, flag: 'wx' });
    if (scenario === 'CROWD') {
      const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
      rl.on('line', (line) => {
        const trimmed = line.trim();
        if (!trimmed) return;
        const m = /^CROWD\s+(\d+)$/.exec(trimmed);
        if (m) {
          const n = syncCrowdStubs(path.join(home, 'bin'), Number(m[1]));
          console.log(`CROWD_SYNCED ${n}`);
        }
      });
    }
    console.log('AF_READY');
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
