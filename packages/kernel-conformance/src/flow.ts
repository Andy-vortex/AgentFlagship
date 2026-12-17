import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, symlinkSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import type { TestContext } from 'node:test';
import { startKernel, type EventSocket, type Kernel, type ServerEvent, type StartOptions } from './kernel.js';

/** The supervisor CLI and the worker CLI the flow tests script. Other CLI names keep the plain stub. */
export const SUPERVISOR = 'claude';
export const WORKER = 'codex';

/** Deterministic, offline `test` script of the fixture project. */
export const TEST_SCRIPT = 'node -e "process.exit(0)"';

export interface PlanTask {
  id: string;
  role: 'design' | 'implement' | 'verify' | 'docs';
  agentId: string;
  title: string;
  executionSpec: string;
  targetFiles: string[];
  writeScope: string[];
  dependsOn: string[];
  acceptanceCriteria: string[];
}

export interface WorkerRule {
  match?: string;
  write?: Record<string, string>;
  lines?: string[];
  exit?: number;
  hang?: boolean;
  lineDelayMs?: number;
}

export interface Script {
  plan?: { markdown?: string; tasks?: PlanTask[]; fail?: boolean; hang?: boolean; delayMs?: number };
  reply?: { text: string };
  review?: { verdict: 'PASS' | 'NEEDS_REWORK' | 'BLOCKED' };
  workers?: WorkerRule[];
}

export function task(id: string, file: string, extra: Partial<PlanTask> = {}): PlanTask {
  return {
    id, role: 'implement', agentId: WORKER, title: '写入 ' + file, executionSpec: `在工作区根目录创建 ${file}，内容为一行文字。`,
    targetFiles: [file], writeScope: [file], dependsOn: [], acceptanceCriteria: [`${file} 存在且非空`], ...extra,
  };
}

/** A goal the kernel's complexity rating does not treat as small talk, so it asks the supervisor CLI for a plan. */
export const GOAL = '请在 src/feature.ts 与 docs/notes.md 中实现完整的功能模块并补充文档，拆分任务后交给成员实现，验证通过后合入。';

export interface FlowKernel extends Kernel {
  scriptFile: string;
  stubLog: string;
  setScript(script: Script): void;
  /** Lines the scripted stubs logged so far. */
  calls(): StubCall[];
  git(...args: string[]): string;
  /**
   * A route the contract does not list yet (the workspace-command consent routes at the base of this
   * branch); sent without schema validation.
   */
  raw(method: string, url: string, body?: unknown): Promise<{ status: number; body: WorkspaceCommandsBody }>;
}

/** One line of the stub log. */
export interface StubCall {
  name: string;
  role?: string;
  pid?: number;
  event?: string;
  candidateSha?: string;
  [key: string]: unknown;
}

export interface WorkspaceCommandRequest {
  id: string;
  status: string;
  contentHash: string;
  commands: Array<{ name: string; command: string }>;
}
/** Bodies of the workspace-command routes (not in openapi.yaml at the base of this branch). */
export interface WorkspaceCommandsBody {
  requests?: WorkspaceCommandRequest[];
  request?: WorkspaceCommandRequest;
  error?: string;
  code?: string;
}

/** Polls `read` until it returns a truthy value; fails after the deadline. Not a fixed sleep. */
export async function until<T>(read: () => T | undefined | Promise<T | undefined>, label: string, timeoutMs = 60_000): Promise<T> {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    const value = await read();
    if (value) return value;
    if (Date.now() > deadline) throw new Error('timed out waiting for ' + label);
    await new Promise(resolve => setTimeout(resolve, 50));
  }
}

/** Routing that dispatches each task to the member the plan names, with checks and CLI review allowed or not. */
export function policyFor(workspace: string, options: { checks?: boolean; review?: boolean; workerTimeoutSeconds?: number } = {}) {
  return {
    enabled: false,
    approvedVerificationChecksByWorkspace: { [workspace]: options.checks === false ? [] : ['test'] },
    cliReviewByWorkspace: { [workspace]: options.review !== false },
    ...(options.workerTimeoutSeconds !== undefined ? { workerTimeoutSeconds: options.workerTimeoutSeconds } : {}),
  };
}

/** Sends the goal and waits for the plan card the supervisor's answer turns into. */
export async function requestPlan(kernel: Kernel, events: EventSocket, sessionId: string, content = GOAL, timeoutMs = 60_000): Promise<ServerEvent> {
  const sent = await kernel.api('POST /api/sessions/{id}/messages', { params: { id: sessionId }, body: { content } });
  if (sent.status !== 201) throw new Error('message refused: ' + JSON.stringify(sent.body));
  const after = sent.body.message.timestamp as number;
  return events.waitFor('MESSAGE_UPDATED', e => e.message.type === 'PLAN_APPROVAL_CARD' && e.message.sessionId === sessionId &&
    e.message.planPayload?.originMessageId === sent.body.message.id && e.message.timestamp >= after - 5_000, timeoutMs);
}

/** Stops worker stubs that logged a start but no exit (a test that stops the kernel mid-run can leave them). */
export function killLeftoverStubs(stubLog: string, root: string): void {
  if (!existsSync(stubLog)) return;
  const lines = readFileSync(stubLog, 'utf8').split('\n').filter(Boolean).map(line => JSON.parse(line) as { event?: string; pid?: number });
  const exited = new Set(lines.filter(l => l.event === 'exit').map(l => l.pid));
  for (const pid of new Set(lines.filter(l => l.event === 'worker' && !exited.has(l.pid)).map(l => l.pid))) {
    if (!pid) continue;
    // On Linux, make sure the pid still belongs to a stub of this test before stopping it.
    if (process.platform === 'linux') {
      try { if (!readFileSync(`/proc/${pid}/cmdline`, 'utf8').includes(root)) continue; } catch { continue; }
    }
    try { process.kill(pid, 'SIGKILL'); } catch { /* already gone */ }
  }
}

function runGit(cwd: string, args: string[]): string {
  return execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
}

function findNpm(): string | undefined {
  for (const dir of [path.dirname(process.execPath), ...(process.env.PATH ?? '').split(path.delimiter)]) {
    for (const name of process.platform === 'win32' ? ['npm.cmd'] : ['npm']) {
      const candidate = path.join(dir, name);
      if (dir && existsSync(candidate)) return candidate;
    }
  }
  return undefined;
}

/**
 * Starts a kernel whose `claude` and `goose` run the scripted stub, on a workspace that is a real git
 * repository with one commit and a package.json whose `test` script is a trivial Node command.
 */
export async function startFlowKernel(t: TestContext | { after(fn: () => unknown): void }, options: StartOptions & { script?: Script } = {}): Promise<FlowKernel> {
  let scriptFile = '';
  let stubLog = '';
  const kernel = await startKernel(t, {
    ...options,
    scripted: [SUPERVISOR, WORKER],
    prepare(folders) {
      scriptFile = path.join(folders.root, 'script.json');
      stubLog = path.join(folders.root, 'stub-calls.log');
      if (!options.reuse) {
        writeFileSync(scriptFile, JSON.stringify(options.script ?? {}));
        const ws = folders.workspace;
        writeFileSync(path.join(ws, 'package.json'), JSON.stringify({ name: 'flow-fixture', private: true, scripts: { test: TEST_SCRIPT } }, null, 2) + '\n');
        runGit(ws, ['init', '-q', '-b', 'main']);
        runGit(ws, ['config', 'user.name', 'Fixture']);
        runGit(ws, ['config', 'user.email', 'fixture@example.invalid']);
        runGit(ws, ['config', 'commit.gpgsign', 'false']);
        runGit(ws, ['add', '.']);
        runGit(ws, ['commit', '-q', '-m', 'fixture']);
        // The kernel runs approved checks with `npm`, found on its PATH. The bin folder links it on POSIX;
        // on Windows the Node folder (with npm.cmd) is already on PATH.
        const npm = findNpm();
        if (npm && process.platform !== 'win32' && !existsSync(path.join(folders.bin, 'npm'))) symlinkSync(npm, path.join(folders.bin, 'npm'));
      }
      options.prepare?.(folders);
    },
  } as StartOptions);
  // Runs after the kernel stopped (cleanups run in reverse order of registration).
  t.after(() => killLeftoverStubs(stubLog, kernel.root));
  return Object.assign(kernel, {
    scriptFile, stubLog,
    setScript(script: Script) { writeFileSync(scriptFile, JSON.stringify(script)); },
    calls() {
      if (!existsSync(stubLog)) return [];
      return readFileSync(stubLog, 'utf8').split('\n').filter(Boolean).map(line => JSON.parse(line) as StubCall);
    },
    git: (...args: string[]) => runGit(kernel.workspace, args),
    async raw(method: string, url: string, body?: unknown) {
      const response = await fetch(kernel.base + url, {
        method, headers: { Authorization: 'Bearer ' + kernel.token, ...(body === undefined ? {} : { 'Content-Type': 'application/json' }) },
        body: body === undefined ? undefined : JSON.stringify(body),
      });
      return { status: response.status, body: await response.json() };
    },
  });
}
