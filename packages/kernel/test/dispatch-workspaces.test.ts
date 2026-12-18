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

test('真实 Git 调度三个会话各 12 项，共享仓库最多 3 项、全局 6 项、同一成员 1 项', { timeout: 90_000 }, async (t) => {
  const root = realpathSync.native(mkdtempSync(path.join(os.tmpdir(), 'dispatch-workspaces-')));
  const previous = { HOME: process.env.HOME, USERPROFILE: process.env.USERPROFILE, TMPDIR: process.env.TMPDIR, TEMP: process.env.TEMP, TMP: process.env.TMP };
  process.env.HOME = process.env.USERPROFILE = process.env.TMPDIR = process.env.TEMP = process.env.TMP = root;
  let stopService: (() => Promise<void>) | undefined;
  const db = initDatabase(path.join(root, 'runs.sqlite'));
  // One hook, in order: stop the service and close the database before their files are removed
  // (Windows refuses to delete files that are still open).
  t.after(async () => {
    try {
      await stopService?.();
    } finally {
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
  stopService = () => service.shutdown();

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
    assert.ok(snapshot.attempts?.every((entry) => entry.receipt === 'PASSED' && entry.before !== entry.after));
    assert.ok(snapshot.candidateSha);
    const files = git(snapshot.workspace, 'ls-tree', '-r', '--name-only', snapshot.candidateSha).split('\n');
    assert.deepEqual(files.sort(), tasks.map((task) => `${task.id}.txt`).sort());
  }
});
