import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import type { TestContext } from 'node:test';
import type { AgentInfo, ProposedTask, RecoveryPreview } from '@agent-office/shared';
import { initDatabase } from '../../src/db/database.js';
import { KernelRepository } from '../../src/db/repository.js';
import { Orchestrator, type OrchestratorDeps } from '../../src/supervisor/orchestrator.js';
import { WorktreeManager } from '../../src/pty/worktree-manager.js';
import { confirmWorkspaceCommands } from './confirm-commands.js';

export function task(id: string, files = [id + '.txt'], dependsOn: string[] = []): ProposedTask {
  return { id, title: id, agentId: 'worker1', targetFiles: files, writeScope: files, dependsOn,
    role: 'implement', executionSpec: '交付 ' + files.join(', '), acceptanceCriteria: ['核对 ' + id] };
}

export async function waitFor<T>(read: () => T | undefined, label: string) {
  const limit = performance.now() + 90_000;
  do {
    const value = read();
    if (value) return value;
    await delay(20);
  } while (performance.now() < limit);
  throw new Error('等待超时：' + label);
}

export function request(p: RecoveryPreview, action: 'resume' | 'prepare' | 'publish' | 'reassign') {
  return { action, expectedSha: p.expectedSha, revision: p.revision, idempotencyKey: action + '-' + p.revision };
}

// One real repository, database and worktree manager per run. The only model adapters are local fixtures.
// Unless told otherwise, the user confirms the workspace commands when first shown.
export function lab(t: TestContext, checks: ('test' | 'typecheck' | 'build')[] = ['test'], options: { confirmCommands?: boolean } = {}) {
  if (options.confirmCommands !== false) confirmWorkspaceCommands(t);
  const root = realpathSync.native(mkdtempSync(join(tmpdir(), 'af-delivery-')));
  const prev = { HOME: process.env.HOME, USERPROFILE: process.env.USERPROFILE, TMPDIR: process.env.TMPDIR, TEMP: process.env.TEMP, TMP: process.env.TMP };
  const dir = join(root, 'repo');
  const dbPath = join(root, 'state.sqlite');
  let db = initDatabase(dbPath);
  let repo = new KernelRepository(db);
  let service: Orchestrator;
  t.after(async () => {
    try { await service?.shutdown(); } finally {
      if (db.isOpen) db.close();
      for (const [key, value] of Object.entries(prev)) {
        if (value === undefined) delete process.env[key]; else process.env[key] = value;
      }
      rmSync(root, { recursive: true, force: true });
    }
  });
  process.env.HOME = process.env.USERPROFILE = process.env.TMPDIR = process.env.TEMP = process.env.TMP = root;
  mkdirSync(dir);
  const git = (...args: string[]) => execFileSync('git', args, { cwd: dir, encoding: 'utf8', stdio: ['ignore','pipe','pipe'] }).trim();
  // Committed bytes, exactly: a checkout may convert line endings (core.autocrlf on Windows).
  const show = (spec: string) => execFileSync('git', ['show', spec], { cwd: dir, encoding: 'utf8', stdio: ['ignore','pipe','pipe'] });
  git('init', '-q', '-b', 'main');
  git('config', 'core.autocrlf', 'false');
  git('config', 'core.eol', 'lf');
  git('config', 'user.name', 'Fixture'); git('config', 'user.email', 'local@example.invalid');
  const session = repo.createSession({}, dir, 'supervisor').id;
  repo.saveModelRoutingPolicy({ approvedVerificationChecksByWorkspace: { [dir]: checks } });
  const calls: string[] = [], reviews: string[] = [];
  let planId: string, runId: string, tasks: ProposedTask[];
  const adapters = {
    deliver(name: string, cwd: string, _attempt: number) { writeFileSync(join(cwd, name + '.txt'), name + ' verified\n'); },
    rework(_sha: string, _attempt: number): string | undefined { return undefined; },
  };
  function boot() {
    service = new Orchestrator({repo, worktreeManager: new WorktreeManager(), scanner: {setAgentRuntimeOverlay() {}},
      getSupervisorMcpConfigPath: () => undefined, broadcast() {}} as unknown as OrchestratorDeps);
    Object.assign(service, {
      getAgents: () => ['supervisor','worker1','worker2','worker3'].map((id): AgentInfo => ({id, name:id,
        displayName:id, installed:true, isSupervisor:id==='supervisor', kind:'cli', status:'IDLE', progress:0,
        modelId:'test-free', executablePath:'/unit-test-cli'})),
      broadcastAgentsUpdated() {}, listPrerequisiteSkills: () => [],
      async executeCliWorker(runtime: {assistantOutput:string}, _agent: AgentInfo, th: {title:string}, cwd: string) {
        calls.push(th.title);
        adapters.deliver(th.title,cwd,calls.filter(id=>id===th.title).length);
        runtime.assistantOutput='已完成指定文件的实际写入，候选交由项目检查验收。';
        return 0;
      },
      getBatchReviewModel: () => async ({prompt}: {prompt:string}) => {
        const sha: string = JSON.parse(prompt).candidateSha;
        assert.match(sha,/^[a-f0-9]{40,64}$/);
        reviews.push(sha);
        const redo = adapters.rework(sha,reviews.length);
        return JSON.stringify({ verdict:redo?'NEEDS_REWORK':'PASS', candidateSha:sha,
          reasons:(redo?[redo]:tasks.map(t=>t.id)).map(id=>({message:'按提交逐项核对结果与契约',
            evidenceIds:['diff',...checks.map(c=>'check:'+c)],taskIds:[id],criterionIds:[id+':1']})) });
      },
    });
  }
  boot();
  const snapshot = () => repo.getManagedRun(runId)!;
  const messages = () => repo.listMessagesBySession(session);
  return {
    root, dir, session, git, show, adapters, calls, reviews, snapshot, get service(){return service;}, get database(){return db;}, get repo(){return repo;},
    async begin(proposedTasks: ProposedTask[], waiting = false) {
      tasks = proposedTasks;
      git('add','.'); git('commit','-qm','baseline');
      const plan = await service.proposeExecutionPlan({sessionId:session, planMarkdown:'交付演练', proposedTasks,
        graphVersion:1, remainingStages:[[task('next')]],
        planningInfo:{source:'cli',stage:1,stageCount:2,elapsedMs:1,repair:false,attempts:[]}});
      planId = plan.planId; runId = 'run_' + planId;
      const editedTasks = waiting ? proposedTasks.map(t=>t.id==='docs'?{...t,agentId:'offline'}:t) : undefined;
      await service.approvePlan(session,{planId,editedTasks});
      return git('rev-parse','HEAD');
    },
    async restart() {
      await service.shutdown(); db.close();
      db = initDatabase(dbPath); repo = new KernelRepository(db); repo.recoverManagedRuns();
      boot(); await service.reconcileRuns();
    },
    feedback: (i=0) => waitFor(()=>messages().filter(m=>m.type==='EXECUTION_FEEDBACK')[i],'执行反馈'),
    cards: () => messages().filter(m=>m.planPayload?.previousPlanId===planId),
    async preview() {
      const p = (await service.recoveryPreviews(session)).find(p=>p.runId===runId);
      assert.ok(p, snapshot().phase + ' ' + snapshot().summary); return p;
    },
    confirm: (req: unknown) => service.confirmRecovery(session,runId,req),
    check: (req: unknown) => service.checkDelivery(session,runId,req),
  };
}
