import { execFileSync } from 'node:child_process';
import { cpSync, existsSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import type { TestContext } from 'node:test';
import { startKernel, STUB_CLI_NAMES, type EventSocket, type Kernel, type ServerEvent, type StartOptions } from './kernel.js';
import { killByIdentity, type ProcessIdentity } from './process.js';
import { kernelLogTail, removeFolder, step, stepSync } from './steps.js';

export {
  assertDescendantDead,
  captureProcessIdentity,
  isProbeFileQuiet,
  isSameProcessAlive,
  killByIdentity,
  probeFileSize,
  spawnOutsider,
  waitForProcessGone,
  type OutsiderHandle,
  type ProcessIdentity,
} from './process.js';
export { kernelLogTail };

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

export type WorkerSpawnKind =
  | 'same-group'
  | 'setsid'
  | 'double-fork'
  | 'detached-win'
  | 'new-console-win'
  | 'cmd-start-b-win'
  | 'sudo';

export interface WorkerSpawnRule {
  name: string;
  kind: WorkerSpawnKind;
  ignore?: Array<'SIGHUP' | 'SIGTERM' | 'SIGINT'>;
  writeEveryMs?: number;
  cwd?: 'worktree' | 'root';
}

export interface WorkerRule {
  match?: string;
  write?: Record<string, string>;
  lines?: string[];
  exit?: number;
  hang?: boolean;
  /** Words on its input at which a hanging worker is done and exits 0. */
  leaveAt?: string;
  lineDelayMs?: number;
  /** Descendant processes to spawn before printing lines or exiting (design 7.1). */
  spawn?: WorkerSpawnRule[];
  /** Relative path under test root (or absolute path) to wait for before exiting. */
  waitForFile?: string;
  /** Names of environment variables the worker stub logs ({ event: 'env' }) with their values, null when unset. */
  env?: string[];
  /** The n-th call this rule answers runs with attempts[n] laid over the rule (see scripted-cli.mjs). */
  attempts?: Array<Omit<WorkerRule, 'match' | 'attempts'>>;
}

export type ReviewVerdict = 'PASS' | 'NEEDS_REWORK' | 'BLOCKED';

export interface Script {
  plan?: { markdown?: string; tasks?: PlanTask[]; fail?: boolean; hang?: boolean; delayMs?: number };
  reply?: { text: string };
  /** `verdicts`: the n-th batch review answers verdicts[n], the last one repeating (see scripted-cli.mjs). */
  review?: { verdict?: ReviewVerdict; verdicts?: ReviewVerdict[] };
  workers?: WorkerRule[];
  /** Opt-in answer of a codex, opencode or grok supervisor, in that CLI's own format (see scripted-cli.mjs). */
  supervisorCli?: SupervisorCliReply;
}

/** How a supervisor CLI other than claude answers. Every field is optional. */
export interface SupervisorCliReply {
  /** The answer; defaults to `reply.text`, then to the stub's default answer. */
  text?: string;
  /** Model name the CLI reports (codex prints it in its header); defaults to `-m`, then `stub-<cli>-model`. */
  model?: string;
  inputTokens?: number;
  outputTokens?: number;
  /** Reasoning printed besides the answer, which a cleaner must leave out; '' prints none. */
  thought?: string;
  exit?: number;
  delayMs?: number;
}

/** Options of startFlowKernel besides StartOptions. */
export interface FlowOptions {
  script?: Script;
  /** More CLI names that run the scripted stub besides claude and codex, e.g. ['opencode', 'grok'] for workers or supervisors. */
  scriptedClis?: readonly string[];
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
}

/** One line of the stub log. */
export interface StubCall {
  name: string;
  /** Of a `worker` line: the model the command line names, or null. */
  model?: string | null;
  role?: string;
  /** Not unique within a log: Windows reuses the pid of an ended process. Match lines by `callId`. */
  pid?: number;
  /** One value per stub process, the same in AF_STUB_LOG and AF_STUB_PROMPT_LOG. */
  callId?: string;
  event?: string;
  candidateSha?: string;
  [key: string]: unknown;
}

/** One `event: 'spawned'` record logged by stubs/probe-child.mjs. */
export interface SpawnedCall extends StubCall {
  event: 'spawned';
  name: string;
  kind: WorkerSpawnKind;
  pid: number;
  ppid: number;
  pgid?: number;
  sid?: number;
  startTime: string | null;
  startedAt: number;
  probeFile: string;
  cwd: string;
  workerPid: number;
  workerPpid: number;
  intermediatePid?: number;
}

/** Filters `event === 'spawned'` records from `kernel.calls()`. */
export function spawnedCalls(kernel: FlowKernel, name?: string): SpawnedCall[] {
  return kernel.calls().filter(
    (c): c is SpawnedCall => c.event === 'spawned' && (name === undefined || c.name === name),
  );
}

/** Converts a `SpawnedCall` record to a `ProcessIdentity`. */
export function identityOf(call: Pick<SpawnedCall, 'pid' | 'startTime'>): ProcessIdentity {
  return { pid: call.pid, startToken: call.startTime ?? undefined };
}

/** Polls `read` until it returns a truthy value; fails after the deadline. Not a fixed sleep. */
export async function until<T>(read: () => T | undefined | Promise<T | undefined>, label: string, timeoutMs = 60_000): Promise<T> {
  // The name of a step stays one line; a label may carry a log tail.
  return step(label.split('\n', 1)[0], async () => {
    const deadline = Date.now() + timeoutMs;
    for (;;) {
      const value = await read();
      if (value) return value;
      if (Date.now() > deadline) throw new Error('timed out waiting for ' + label);
      await new Promise(resolve => setTimeout(resolve, 50));
    }
  });
}

/** Routing that dispatches each task to the member the plan names, with checks and CLI review allowed or not. */
export function policyFor(
  workspace: string,
  options: { checks?: boolean; review?: boolean; workerTimeoutSeconds?: number; workerConcurrency?: number } = {},
) {
  return {
    enabled: false,
    approvedVerificationChecksByWorkspace: { [workspace]: options.checks === false ? [] : ['test'] },
    cliReviewByWorkspace: { [workspace]: options.review !== false },
    ...(options.workerTimeoutSeconds !== undefined ? { workerTimeoutSeconds: options.workerTimeoutSeconds } : {}),
    ...(options.workerConcurrency !== undefined ? { workerConcurrency: options.workerConcurrency } : {}),
  };
}

/** The plan card event as far as the flow tests read it; the rest stays unknown. */
export interface PlanCardEvent extends ServerEvent {
  message: {
    id: string; type: string; sessionId: string; timestamp: number; content: string;
    planPayload: { planId: string; status: string; originMessageId?: string; [key: string]: unknown };
    [key: string]: unknown;
  };
}

/** Leaves only the supervisor and `keep` installed (keep: file names in the bin folder). */
export function onlyMembers(bin: string, keep: readonly string[]): void {
  for (const name of STUB_CLI_NAMES) {
    if (name === SUPERVISOR || keep.includes(name)) continue;
    rmSync(process.platform === 'win32' ? path.join(bin, name + '.cmd') : path.join(bin, name));
  }
}

/** Sends the goal and waits for the plan card the supervisor's answer turns into. */
export async function requestPlan(kernel: Kernel, events: EventSocket<PlanCardEvent>, sessionId: string, content = GOAL, timeoutMs = 60_000): Promise<PlanCardEvent> {
  const sent = await kernel.api<{ message: { id: string; timestamp: number } }>('POST /api/sessions/{id}/messages', { params: { id: sessionId }, body: { content } });
  if (sent.status !== 201) throw new Error('message refused: ' + JSON.stringify(sent.body));
  const after = sent.body.message.timestamp;
  return events.waitFor('MESSAGE_UPDATED', e => e.message.type === 'PLAN_APPROVAL_CARD' && e.message.sessionId === sessionId &&
    e.message.planPayload?.originMessageId === sent.body.message.id && e.message.timestamp >= after - 5_000, timeoutMs);
}

/**
 * Stops worker stubs that logged a start but no exit, and any spawned descendants recorded in
 * `stubLog`, verifying process identity before sending SIGKILL (design 7.1).
 */
export function killLeftoverStubs(stubLog: string, root: string): void {
  if (!existsSync(stubLog)) return;
  const lines = readFileSync(stubLog, 'utf8')
    .split('\n')
    .filter(Boolean)
    .map(line => {
      try {
        return JSON.parse(line) as { event?: string; pid?: number; callId?: string; startTime?: string | null; kind?: string };
      } catch {
        return {};
      }
    });
  // By call, not by pid: Windows gives the pid of a worker that exited to a later one, which would
  // then count as exited too and be left running.
  const exited = new Set(lines.filter(l => l.event === 'exit').map(l => l.callId));
  for (const pid of new Set(lines.filter(l => l.event === 'worker' && !exited.has(l.callId)).map(l => l.pid))) {
    if (!pid) continue;
    killByIdentity({ pid, marker: root });
  }
  const seenSpawned = new Set<string>();
  for (const entry of lines) {
    // One process is a pid and its start time; a reused pid is another process.
    const key = `${entry.pid} ${entry.startTime ?? ''}`;
    if (entry.event !== 'spawned' || !entry.pid || seenSpawned.has(key)) continue;
    seenSpawned.add(key);
    killByIdentity(
      { pid: entry.pid, startToken: entry.startTime ?? undefined, marker: root },
      { sudo: entry.kind === 'sudo' },
    );
  }
}

/**
 * Formats diagnostic context for timeout/assertion failures on platforms that cannot be run
 * locally: the scripted stub calls recorded so far plus the tail of the kernel log.
 */
export function flowDiagnostics(kernel: FlowKernel, logLines = 40): string {
  let callsText: string;
  try {
    const calls = kernel.calls();
    callsText = calls.length ? calls.map(c => JSON.stringify(c)).join('\n') : '(none)';
  } catch (err) {
    callsText = `(failed to read stub calls: ${String(err)})`;
  }
  return `\nstub calls:\n${callsText}${kernelLogTail(kernel, logLines)}`;
}

/**
 * Wraps a `waitFor` / `until` promise so timeout failures include both the stub call log and
 * the kernel log tail, without changing the underlying timeout or assertion.
 */
export async function withFlowDiagnostics<T>(kernel: FlowKernel, wait: () => Promise<T>): Promise<T> {
  try {
    return await wait();
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    throw new Error(message + flowDiagnostics(kernel), { cause: error });
  }
}

function runGit(cwd: string, args: string[]): string {
  return stepSync('git ' + args[0], () => execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim());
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
export async function startFlowKernel(t: TestContext | { after(fn: () => unknown): void }, options: StartOptions & FlowOptions = {}): Promise<FlowKernel> {
  let scriptFile = '';
  let stubLog = '';
  const kernel = await startKernel(t, {
    ...options,
    scripted: [SUPERVISOR, WORKER, ...(options.scriptedClis ?? [])],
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
  });
}

/** The run's delivery receipt (GET /api/sessions/{id}/recoveries, delivery view) as it is now, or undefined while the run has none. */
export async function receiptOf(kernel: Kernel, sessionId: string, runId: string): Promise<DeliveryReceipt | undefined> {
  const view = await kernel.api<{ deliveries?: DeliveryReceipt[] }>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId }, headers: { 'X-Delivery-View': '1' } });
  return view.body.deliveries?.find(d => d.runId === runId);
}

/** Reasons of a receipt while its run still works. */
export const WORKING_REASONS: readonly string[] = ['ACTIVE', 'RETURNED'];

/**
 * Polls the run's receipt until its reason is one of `accept` (or `accept` returns true for it);
 * fails after the deadline with the last receipt and the kernel's log.
 */
export async function waitForDelivery(kernel: Kernel, sessionId: string, runId: string, accept: readonly string[] | ((d: DeliveryReceipt) => boolean),
  timeoutMs = 180_000): Promise<DeliveryReceipt> {
  const ok = typeof accept === 'function' ? accept : (d: DeliveryReceipt) => accept.includes(d.reason);
  let last: DeliveryReceipt | undefined;
  try {
    return await until(async () => {
      last = await receiptOf(kernel, sessionId, runId);
      return last && ok(last) ? last : undefined;
    }, `the receipt of ${runId}${typeof accept === 'function' ? '' : ' to say ' + accept.join(' or ')}`, timeoutMs);
  } catch (error) {
    throw new Error((error as Error).message + '; last receipt: ' + JSON.stringify(last ?? null) + kernelLogTail(kernel), { cause: error });
  }
}

/** What the card of `planId` shows now, as its approval brings it back; nothing when no card waits for the user. */
export async function shownOn(kernel: Kernel, sessionId: string, planId: string, messageId?: string, chosen?: Record<string, unknown>): Promise<string | undefined> {
  const card = await kernel.api<{ digest?: string }>('GET /api/sessions/{id}/plan/{planId}/card', { params: { id: sessionId, planId }, query: { ...(messageId ? { messageId } : {}), ...(chosen ? { chosen: JSON.stringify(chosen) } : {}) } });
  return card.status === 200 ? card.body.digest : undefined;
}

/** The user's click on a card they have just looked at. */
export async function approveAsShown(kernel: Kernel, sessionId: string, body: Record<string, unknown>) {
  const shown = await shownOn(kernel, sessionId, String(body.planId), body.messageId as string | undefined, body);
  return kernel.api<{ ok?: boolean; error: string; code?: string }>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId }, body: { ...body, ...(shown ? { shown } : {}) } });
}

/** What an entry of the recovery list showed for `action`, as the UI brings it back; nothing where there is nothing to bring. */
export function seenOn(preview: object, action: string, agentId?: unknown): { shown?: string } {
  const { shown, suggestion } = preview as { shown?: string; suggestion?: { alternatives?: Array<{ id: string; shown?: string }> } };
  const seen = action === 'reassign' ? suggestion?.alternatives?.find(a => a.id === agentId)?.shown
    : action === 'resume' || action === 'publish' || action === 'overwrite' ? shown : undefined;
  return seen ? { shown: seen } : {};
}

/** Sends the goal, approves the plan card the supervisor answers with and returns the run id. */
export async function approveNextPlan(kernel: Kernel, events: EventSocket<PlanCardEvent>, sessionId: string, content = GOAL): Promise<string> {
  const card = await requestPlan(kernel, events, sessionId, content);
  const planId = card.message.planPayload.planId;
  const approved = await approveAsShown(kernel, sessionId, { planId, messageId: card.message.id, revisionCount: card.message.planPayload.revisionCount });
  if (approved.status !== 200) throw new Error('plan approval refused: ' + JSON.stringify(approved.body));
  return 'run_' + planId;
}

/** A delivery receipt as the flow helpers read it; the rest stays unknown. */
export interface DeliveryReceipt { runId: string; reason: string; integration: string; review?: string; revision?: number; [key: string]: unknown }

/** The delivery receipt of `runId` once `match` holds for it (GET /api/sessions/{id}/recoveries, delivery view). */
export function deliveryOf(kernel: Kernel, sessionId: string, runId: string, match: (d: DeliveryReceipt) => boolean, timeoutMs = 120_000): Promise<DeliveryReceipt> {
  return until(async () => {
    const view = await kernel.api<{ deliveries: DeliveryReceipt[] }>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId }, headers: { 'X-Delivery-View': '1' } });
    return view.body.deliveries.find(d => d.runId === runId && match(d));
  }, 'delivery receipt of ' + runId + kernelLogTail(kernel), timeoutMs);
}

/** Sends the goal, approves the plan card it turns into and returns the run id. */
export async function planAndApprove(kernel: Kernel, events: EventSocket<PlanCardEvent>, sessionId: string, content = GOAL): Promise<string> {
  const card = await requestPlan(kernel, events, sessionId, content);
  const planId = card.message.planPayload.planId;
  const approved = await approveAsShown(kernel, sessionId, { planId, messageId: card.message.id, revisionCount: card.message.planPayload.revisionCount });
  if (approved.status !== 200) throw new Error('plan approval refused: ' + JSON.stringify(approved.body));
  return 'run_' + planId;
}

/**
 * The first run on a fresh workspace stops before the fixture's `test` script runs and asks for
 * consent (flow-run.test.ts). This runs the current script's plan to that point, approves the
 * command, and returns the run id of that unmerged run (its receipt reason is CHECK_PERMISSION).
 */
export async function grantTestCommand(kernel: Kernel, events: EventSocket<PlanCardEvent>, sessionId: string): Promise<string> {
  const runId = await approveNextPlan(kernel, events, sessionId);
  await waitForDelivery(kernel, sessionId, runId, ['CHECK_PERMISSION']);
  const commands = await kernel.api<{ requests?: Array<{ id: string; status: string; contentHash: string }> }>('GET /api/workspace-commands', { query: { workspacePath: kernel.workspace } });
  const pending = (commands.body.requests ?? []).find(r => r.status === 'pending');
  if (!pending) throw new Error('no workspace command waits for consent: ' + JSON.stringify(commands.body));
  const decided = await kernel.api('POST /api/workspace-commands/{id}/decision', { params: { id: pending.id }, body: { decision: 'approve', contentHash: pending.contentHash } });
  if (decided.status !== 200) throw new Error('consent refused: ' + JSON.stringify(decided.body));
  return runId;
}

/** A flow kernel on a copied data folder (startFlowKernelOnCopy). */
export interface CopiedFlowKernel extends FlowKernel {
  /** Starts another kernel on the same copy (after this one stopped): a restart. */
  restart(): Promise<FlowKernel>;
}

/**
 * Starts a flow kernel on a copy of a stopped kernel's folders, so a test gets data of its own that
 * an earlier fixture produced. After the test every kernel started on the copy is stopped and the
 * copy removed. Paths the copied database stores (the workspace of its sessions) still point into
 * the original folders.
 */
export async function startFlowKernelOnCopy(t: TestContext | { after(fn: () => unknown): void }, from: { root: string; home: string; workspace: string },
  options: StartOptions & FlowOptions = {}): Promise<CopiedFlowKernel> {
  const root = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'af-conformance-')));
  const started: FlowKernel[] = [];
  // Registered before any kernel starts, so the copy is removed even when the start fails; the
  // kernels of the copy are stopped first (stop() of an ended kernel only returns its exit code).
  t.after(async () => {
    for (const kernel of started) await kernel.stop();
    removeFolder(root);
  });
  cpSync(from.root, root, { recursive: true, verbatimSymlinks: true });
  const inCopy = (p: string) => path.join(root, path.relative(from.root, p));
  const reuse = { root, home: inCopy(from.home), workspace: inCopy(from.workspace) };
  const start = async () => {
    const kernel = await startFlowKernel(t, { ...options, reuse });
    started.push(kernel);
    return kernel;
  };
  return Object.assign(await start(), { restart: start });
}

export interface MergedRuns {
  /** The first run: its worker ran, it stopped at CHECK_PERMISSION. */
  gatedRun: string;
  gated: DeliveryReceipt;
  /** The second run, after the command was approved: reviewed and merged. */
  mergedRun: string;
  merged: DeliveryReceipt;
  /** The final BATCH_REVIEW_UPDATED status of the merged run. */
  review: string;
}

/**
 * Runs the scripted plan through to a merge on a workspace from startFlowKernel, whose package.json
 * `test` command nobody approved yet (as flow-run.test.ts does step by step): the first run stops at
 * CHECK_PERMISSION after its workers ran, the pending command is approved, and a second run is
 * reviewed and merged. Needs the routing policy of policyFor() (checks and review on).
 */
export async function runToMerge(kernel: Kernel, events: EventSocket<PlanCardEvent>, sessionId: string, content = GOAL): Promise<MergedRuns> {
  const gatedRun = await planAndApprove(kernel, events, sessionId, content);
  const gated = await deliveryOf(kernel, sessionId, gatedRun, d => d.reason === 'CHECK_PERMISSION');
  const commands = await kernel.api<{ requests?: Array<{ id: string; status: string; contentHash: string }> }>('GET /api/workspace-commands', { query: { workspacePath: kernel.workspace } });
  const pending = (commands.body.requests ?? []).filter(r => r.status === 'pending');
  if (pending.length !== 1) throw new Error('expected one pending workspace command: ' + JSON.stringify(commands.body));
  const decided = await kernel.api<unknown>('POST /api/workspace-commands/{id}/decision', { params: { id: pending[0].id }, body: { decision: 'approve', contentHash: pending[0].contentHash } });
  if (decided.status !== 200) throw new Error('approving the command failed: ' + JSON.stringify(decided.body));
  const mergedRun = await planAndApprove(kernel, events, sessionId, content);
  const review = (await events.waitFor('BATCH_REVIEW_UPDATED', e => e.runId === mergedRun && e.status !== 'REVIEWING', 120_000)).status as string;
  const merged = await deliveryOf(kernel, sessionId, mergedRun, d => d.reason === 'MERGED');
  return { gatedRun, gated, mergedRun, merged, review };
}
