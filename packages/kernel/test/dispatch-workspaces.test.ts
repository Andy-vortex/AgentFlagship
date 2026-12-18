import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import type { AgentInfo, ProposedTask, ThreadNode, WsServerEvent } from '@agent-office/shared';
import { initDatabase } from '../src/db/database.js';
import { KernelRepository } from '../src/db/repository.js';
import { sameGitPath } from '../src/pty/git-paths.js';
import { WorktreeManager } from '../src/pty/worktree-manager.js';
import { Orchestrator, type OrchestratorDeps } from '../src/supervisor/orchestrator.js';
import type { RunAttempt } from '../src/supervisor/run-evidence.js';
import { describeGitCall, gitCallsFor, recordGitCalls, type GitCall } from './support/git-calls.js';

function git(cwd: string, ...args: string[]): string {
  return execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
}

function createWorkspace(root: string, name: string): string {
  const cwd = path.join(root, name);
  mkdirSync(cwd);
  git(cwd, 'init', '-b', 'main');
  git(cwd, 'config', 'core.autocrlf', 'false');
  git(cwd, 'config', 'core.eol', 'lf');
  git(cwd, 'config', 'user.name', 'Dispatch Test');
  git(cwd, 'config', 'user.email', 'dispatch@example.test');
  git(cwd, 'commit', '--allow-empty', '-m', 'baseline');
  return cwd;
}

/** Failure detail only: what each attempt that missed the delivery condition reported, and its Git stderr. */
function describeFailedAttempts(repo: KernelRepository, runId: string, failed: RunAttempt[], calls: GitCall[]): string {
  const lines = [`${runId}: ${failed.length} attempt(s) not PASSED with a new commit`];
  for (const attempt of failed) {
    const thread = repo.getThreadById(attempt.threadId);
    lines.push(`  ${attempt.taskId} (attempt ${attempt.id}, thread ${attempt.threadId}, ${attempt.agentId}): ` +
      `receipt=${attempt.receipt ?? 'none'} exitCode=${attempt.exitCode ?? 'none'} before=${attempt.before ?? 'none'} ` +
      `after=${attempt.after ?? 'none'} fileCount=${attempt.fileCount ?? 'none'} files=${JSON.stringify(attempt.files ?? [])}` +
      `${attempt.invalidated ? ' invalidated' : ''}${attempt.rework ? ` rework=${attempt.rework}` : ''}`);
    lines.push(`    path=${attempt.path} branch=${attempt.branch}`);
    lines.push(`    thread: status=${thread?.status ?? 'missing'} attempt=${thread?.attempt ?? '?'}/${thread?.maxAttempts ?? '?'} ` +
      `latestLine=${JSON.stringify(thread?.latestLine ?? '')} reworkReason=${JSON.stringify(thread?.reworkReason ?? '')}`);
    if (thread?.receipt) {
      lines.push(`    thread receipt: status=${thread.receipt.status} summary=${JSON.stringify(thread.receipt.summary)}`);
    }
    const related = gitCallsFor(calls, { path: attempt.path, branch: attempt.branch })
      .filter((call) => call.stderr.trim() || call.code !== 0 || call.endedAt === undefined);
    lines.push(related.length ? '    git calls with stderr or a non-zero exit for this attempt:' : '    no git call for this attempt wrote stderr or failed');
    lines.push(...related.slice(-10).map(describeGitCall));
  }
  const failedCalls = calls.filter((call) => call.code !== 0 || call.signal || call.endedAt === undefined);
  lines.push(`  all git calls in this test that failed or had not exited (${failedCalls.length} of ${calls.length}):`);
  lines.push(...failedCalls.slice(0, 40).map(describeGitCall));
  return lines.join('\n');
}

test('真实 Git 调度三个会话各 12 项，共享仓库最多 3 项、全局 6 项、同一成员 1 项', { timeout: 90_000 }, async (t) => {
  const root = realpathSync.native(mkdtempSync(path.join(os.tmpdir(), 'dispatch-workspaces-')));
  const previous = { HOME: process.env.HOME, USERPROFILE: process.env.USERPROFILE, TMPDIR: process.env.TMPDIR, TEMP: process.env.TEMP, TMP: process.env.TMP };
  process.env.HOME = process.env.USERPROFILE = process.env.TMPDIR = process.env.TEMP = process.env.TMP = root;
  // Filled in once the service exists; the hook below may run before that if setup fails.
  const cleanup: { stopService?: () => Promise<void> } = {};
  const db = initDatabase(path.join(root, 'runs.sqlite'));
  const gitCalls = recordGitCalls();
  // One hook, in order: stop the service and close the database before their files are removed
  // (Windows refuses to delete files that are still open).
  t.after(async () => {
    try {
      await cleanup.stopService?.();
    } finally {
      gitCalls.restore();
      if (db.isOpen) db.close();
      for (const [key, value] of Object.entries(previous)) {
        if (value === undefined) delete process.env[key];
        else process.env[key] = value;
      }
      // Retries only cover a virus scanner or indexer briefly holding a file on Windows.
      rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
    }
  });
  const repo = new KernelRepository(db);
  const shared = createWorkspace(root, 'shared');
  const other = createWorkspace(root, 'other');
  const sessions = [shared, shared, other].map((cwd) => repo.createSession({}, cwd, 'supervisor'));
  const workers = Array.from({ length: 8 }, (_, i) => `worker${i}`);
  const getAgents = (): AgentInfo[] => [...workers, 'supervisor'].map((id) => ({
    id, name: id, displayName: id, installed: true, isSupervisor: id === 'supervisor', kind: 'cli',
    status: 'IDLE', progress: 0, modelId: 'test-free', executablePath: '/unit-test-cli',
  }));
  const feedback = new Set<string>();
  let complete!: () => void;
  const reported = new Promise<void>((resolve) => { complete = resolve; });
  const active = new Map<string, { worker: string; repository: string }>();
  const samples: Array<Array<{ worker: string; repository: string }>> = [];
  function broadcast(event: WsServerEvent) {
    if (event.type === 'THREAD_UPDATED' && ['DONE', 'FAILED'].includes(event.thread.status)) {
      active.delete(event.thread.id);
    }
    if (event.type === 'MESSAGE_ADDED' && event.message.type === 'EXECUTION_FEEDBACK') {
      feedback.add(event.message.sessionId);
      if (feedback.size === sessions.length) complete();
    }
  }
  const service = new Orchestrator({
    repo, worktreeManager: new WorktreeManager(), scanner: { setAgentRuntimeOverlay() {} },
    broadcast, getSupervisorMcpConfigPath: () => undefined,
  } as unknown as OrchestratorDeps);
  cleanup.stopService = () => service.shutdown();

  // 首批六个执行器全部就绪后再释放，避免机器快慢影响并发峰值。一直计数到真实集成完成。
  let release!: () => void;
  const firstWave = new Promise<void>((resolve) => { release = resolve; });
  const starts: string[] = [];
  const worktrees = new Set<string>();
  Object.assign(service, {
    getAgents, broadcastAgentsUpdated() {}, listPrerequisiteSkills: () => [],
    async executeCliWorker(runtime: { assistantOutput: string }, agent: AgentInfo, thread: ThreadNode, cwd: string) {
      const repository = git(cwd, 'rev-parse', '--path-format=absolute', '--git-common-dir');
      starts.push(thread.title);
      worktrees.add(realpathSync.native(cwd));
      active.set(thread.id, { worker: agent.id, repository });
      samples.push([...active.values()]);
      if (starts.length === 6) release();
      await firstWave;
      writeFileSync(path.join(cwd, `${thread.title}.txt`), `delivered ${thread.title}\n`);
      runtime.assistantOutput = `已完成实际文件写入，交付 ${thread.title}.txt。`;
      return 0;
    },
  });
  const runs = await Promise.all(sessions.map(async ({ id: sessionId }, i) => {
    const tasks = Array.from({ length: 12 }, (_, j): ProposedTask => {
      const id = `s${i}-task${j}`;
      const file = `${id}.txt`;
      return { id, agentId: 'worker0', title: id, role: 'implement', executionSpec: `创建 ${file}`,
        targetFiles: [file], writeScope: [file], dependsOn: [], acceptanceCriteria: [`交付 ${file}`] };
    });
    const plan = await service.proposeExecutionPlan({ sessionId, planMarkdown: '并行交付', proposedTasks: tasks });
    await service.approvePlan(sessionId, { planId: plan.planId });
    return { runId: `run_${plan.planId}`, tasks };
  }));
  await reported;
  assert.deepEqual(starts.sort(), runs.flatMap(({ tasks }) => tasks.map((task) => task.id)).sort());
  assert.equal(worktrees.size, 36);
  assert.equal(active.size, 0);
  assert.equal(Math.max(...samples.map((sample) => sample.length)), 6);
  for (const sample of samples) assert.equal(new Set(sample.map((entry) => entry.worker)).size, sample.length);
  for (const cwd of [shared, other]) {
    const peak = Math.max(...samples.map((sample) => sample.filter((entry) => sameGitPath(entry.repository, path.join(cwd, '.git'))).length));
    assert.equal(peak, 3);
    assert.equal(git(cwd, 'rev-list', '--count', 'HEAD'), '1');
    assert.equal(git(cwd, 'status', '--porcelain'), '');
  }
  for (const { runId, tasks } of runs) {
    const snapshot = repo.getManagedRun(runId)!;
    assert.equal(snapshot.attempts?.length, 12);
    const delivered = (entry: RunAttempt) => entry.receipt === 'PASSED' && entry.before !== entry.after;
    const failed = snapshot.attempts?.filter((entry) => !delivered(entry)) ?? [];
    assert.ok(snapshot.attempts?.every((entry) => entry.receipt === 'PASSED' && entry.before !== entry.after),
      describeFailedAttempts(repo, runId, failed, gitCalls.calls));
    assert.ok(snapshot.candidateSha);
    const files = git(snapshot.workspace, 'ls-tree', '-r', '--name-only', snapshot.candidateSha).split('\n');
    assert.deepEqual(files.sort(), tasks.map((task) => `${task.id}.txt`).sort());
  }
});
