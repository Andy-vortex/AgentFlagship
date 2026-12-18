import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test, { type TestContext } from 'node:test';
import type { AgentInfo, ProposedTask, RecoveryPreview, RecoveryRequest, WsServerEvent } from '@agent-office/shared';
import { initDatabase } from '../src/db/database.js';
import { KernelRepository } from '../src/db/repository.js';
import { RunIntegration } from '../src/pty/run-integration.js';
import { WorktreeManager } from '../src/pty/worktree-manager.js';
import { Orchestrator, type OrchestratorDeps } from '../src/supervisor/orchestrator.js';
import type { RunAttempt } from '../src/supervisor/run-evidence.js';
import { RunRecovery } from '../src/supervisor/run-recovery.js';
import { confirmWorkspaceCommands } from './support/confirm-commands.js';

const points = ['审批后未派发', '旧执行器退出未知', '候选已集成首项', '验收中', '快进后未记账'] as const;
type Point = typeof points[number];
const planId = 'plan_matrix';
const runId = `run_${planId}`;
const agents = (): AgentInfo[] => ['supervisor', 'worker'].map(id => ({
  id, name: id, displayName: id, installed: true, isSupervisor: id === 'supervisor', kind: 'cli', status: 'IDLE',
  progress: 0, modelId: 'test-free', executablePath: '/test-worker',
}));
function task(id: string, dependsOn: string[] = []): ProposedTask {
  return { id, title: id, agentId: 'worker', executionSpec: `交付 ${id}.txt`, targetFiles: [`${id}.txt`],
    writeScope: [`${id}.txt`], role: 'implement', acceptanceCriteria: [`核对 ${id}.txt 内容`], dependsOn };
}
function request(preview: RecoveryPreview, action: RecoveryRequest['action']): RecoveryRequest {
  return { action, revision: preview.revision, expectedSha: preview.expectedSha, idempotencyKey: `matrix-${action}` };
}

/** 在独立目录中构造真实提交和线程，只模拟中断时刻、外部执行器及复核模型。 */
async function interrupt(t: TestContext, point: Point) {
  confirmWorkspaceCommands(t);
  const root = realpathSync.native(mkdtempSync(join(tmpdir(), 'recovery-matrix-')));
  const workspace = join(root, 'workspace');
  const file = join(root, 'history.sqlite');
  const originalEnv = { HOME: process.env.HOME, USERPROFILE: process.env.USERPROFILE, TMPDIR: process.env.TMPDIR, TEMP: process.env.TEMP, TMP: process.env.TMP };
  let db = initDatabase(file);
  let repo = new KernelRepository(db);
  let service: Orchestrator | undefined;
  t.after(async () => {
    await service?.shutdown();
    db.close();
    for (const [key, value] of Object.entries(originalEnv)) {
      if (value === undefined) delete process.env[key]; else process.env[key] = value;
    }
    rmSync(root, { recursive: true, force: true });
  });
  process.env.HOME = process.env.USERPROFILE = process.env.TMPDIR = process.env.TEMP = process.env.TMP = root;
  mkdirSync(workspace);
  const git = (...args: string[]) => execFileSync('git', args, { cwd: workspace, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
  // Committed bytes, exactly: a checkout may convert line endings (core.autocrlf on Windows).
  const show = (spec: string) => execFileSync('git', ['show', spec], { cwd: workspace, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
  git('init', '-q', '-b', 'main');
  git('config', 'core.autocrlf', 'false');
  git('config', 'core.eol', 'lf');
  git('config', 'user.name', 'Tester');
  git('config', 'user.email', 'test@example.test');
  const tasks = point === '候选已集成首项' ? [task('api'), task('docs', ['api'])] : [task('api')];
  writeFileSync(join(workspace, 'package.json'), JSON.stringify({ name: 'matrix', scripts: { test: 'node check.cjs' } }));
  // The project's own check reads its checkout, which has CRLF files where Git converts line endings.
  writeFileSync(join(workspace, 'check.cjs'), tasks.map(({ id }) =>
    `require('node:assert/strict').equal(require('node:fs').readFileSync('${id}.txt','utf8').replace(/\\r\\n/g, '\\n'), '${id} verified\\n');`).join('\n'));
  git('add', '.');
  git('commit', '-qm', 'baseline');
  const baseline = git('rev-parse', 'HEAD');
  const sessionId = repo.createSession({}, workspace, 'supervisor').id;
  repo.saveModelRoutingPolicy({ approvedVerificationChecksByWorkspace: { [workspace]: ['test'] } });
  repo.persistPlanMessage({ sessionId, supervisorId: 'supervisor', supervisorName: '主控', plan: {
    runId, planId, status: 'APPROVED', revisionCount: 0, planMarkdown: '交付接口', proposedTasks: tasks,
    graphVersion: 1, remainingStages: [[task('next')]],
    planningInfo: { source: 'cli', stage: 1, stageCount: 2, attempts: [], elapsedMs: 1, repair: false },
  } });
  const snapshot = () => repo.getManagedRun(runId)!;
  const calls: string[] = [];
  const reviews: string[] = [];
  const manager = new WorktreeManager();
  const unknown = point === '旧执行器退出未知';
  const published = point === '快进后未记账';
  if (point !== '审批后未派发') {
    const candidate = await RunIntegration.open(workspace, runId);
    const taskThreads: Record<string, string> = {};
    for (const item of tasks) {
      const done = !unknown && item.id === 'api';
      const thread = repo.createThread({
        sessionId, title: item.title, agentId: item.agentId, agentName: 'worker', status: done ? 'DONE' : unknown ? 'RUNNING' : 'PENDING',
        progress: done ? 100 : 0, executionSpec: item.executionSpec, targetFiles: item.targetFiles, attachments: [],
        latestLine: done ? '已回传' : '待处理', logSnapshot: '', attempt: 1, maxAttempts: 3,
        receipt: done ? { status: 'PASSED', durationMs: 4, filesChanged: 1, additions: 1, deletions: 0,
          summary: '接口已交付', files: [], verifiedAt: 100 } : undefined,
      });
      taskThreads[item.id] = thread.id;
    }
    const work = await manager.prepareWorktree(workspace, sessionId, taskThreads.api, baseline);
    writeFileSync(join(work.executionPath, 'api.txt'), unknown ? '未提交的手工修改\n' : 'api verified\n');
    const attempt: RunAttempt = { id: 'first', taskId: 'api', threadId: taskThreads.api, agentId: 'worker',
      input: baseline, dependencies: {}, path: work.executionPath, branch: work.branchName!, startedAt: 1 };
    if (!unknown) {
      const delivery = await candidate.stage(work, baseline, { writeScope: ['api.txt'] });
      assert.ok(delivery.filesChanged);
      Object.assign(attempt, { exitedAt: 2, exitCode: 0, receipt: 'PASSED', before: baseline, after: delivery.sha });
    }
    const sha = candidate.sourceRef;
    repo.saveManagedRun(runId, {
      ...snapshot(), phase: published ? 'PUBLISHING' : point === '验收中' ? 'REVIEWING' : 'RUNNING',
      threadIds: Object.values(taskThreads), taskThreads, attempts: [attempt], creatingCandidate: false,
      candidateBranch: candidate.candidateBranch, candidatePath: candidate.executionPath, candidateSha: sha,
      ...(published ? { review: { sha, checks: ['test'], passed: true, reasons: ['已验收'] }, publishIntent: sha } : {}),
    });
    if (published) assert.equal((await candidate.publish(sha)).merged, true);
  }
  async function reopen() {
    await service?.shutdown();
    db.close();
    db = initDatabase(file);
    repo = new KernelRepository(db);
    repo.recoverManagedRuns();
    return repo;
  }
  async function start() {
    await reopen();
    let report!: () => void;
    const feedback = new Promise<void>(resolve => { report = resolve; });
    service = new Orchestrator({ repo, worktreeManager: new WorktreeManager(), scanner: { setAgentRuntimeOverlay() {} },
      getSupervisorMcpConfigPath: () => undefined, broadcast(event: WsServerEvent) {
        if (event.type === 'MESSAGE_ADDED' && event.message.type === 'EXECUTION_FEEDBACK') report();
      },
    } as unknown as OrchestratorDeps);
    Object.assign(service, {
      getAgents: agents, broadcastAgentsUpdated() {}, listPrerequisiteSkills: () => [],
      async executeCliWorker(runtime: { assistantOutput: string }, _agent: AgentInfo, thread: { title: string }, cwd: string) {
        calls.push(thread.title);
        writeFileSync(join(cwd, `${thread.title}.txt`), `${thread.title} verified\n`);
        runtime.assistantOutput = '已按指定范围完成文件写入并提供验证记录。';
        return 0;
      },
      getBatchReviewModel: () => async ({ prompt }: { prompt: string }) => {
        const sha = prompt.match(/"candidateSha"\s*:\s*"([a-f0-9]{40,64})"/)?.[1];
        assert.ok(sha);
        reviews.push(sha);
        return JSON.stringify({ verdict: 'PASS', candidateSha: sha, reasons: tasks.map(({ id }) => ({
          message: '文件内容及测试均通过核对', evidenceIds: ['diff', 'check:test'], taskIds: [id], criterionIds: [`${id}:1`],
        })) });
      },
    });
    await service.reconcileRuns();
    const current = service;
    const preview = async () => {
      const result = (await current.recoveryPreviews(sessionId)).find(item => item.runId === runId);
      assert.ok(result, JSON.stringify(snapshot()));
      return result;
    };
    return { service, feedback, preview, confirm: (req: RecoveryRequest) => current.confirmRecovery(sessionId, runId, req) };
  }
  return { workspace, sessionId, baseline, snapshot, reopen, start, calls, reviews, git, show, tasks,
    get repo() { return repo; }, messages: () => repo.listMessagesBySession(sessionId) };
}

// A hang guard, not a speed check. Measured on CI (300+ runs each): Windows median 7.6 s,
// p99 30.1 s, two runs cancelled at the old 30 s guard; macOS Intel max 22.8 s; Ubuntu max 6.2 s.
// Nothing in the kernel promises a recovery within 30 s.
const RECOVERY_TIMEOUT_MS = 120_000;
for (const point of points) {
  for (let repeat = 1; repeat <= 3; repeat++) {
    test(`${point} · 独立恢复 ${repeat}/3`, { timeout: RECOVERY_TIMEOUT_MS }, async t => {
      const f = await interrupt(t, point);
      const initial = f.snapshot();
      const history = () => f.git('reflog', 'show', '--format=%H', 'refs/heads/main');
      const originalHistory = history();
      const first = await f.start();
      assert.equal(history(), originalHistory);
      assert.deepEqual(f.calls, []);
      assert.deepEqual(f.reviews, []);
      if (point === '快进后未记账') {
        assert.equal(f.snapshot().phase, 'PUBLISHED');
        assert.equal(f.git('rev-parse', 'HEAD'), initial.candidateSha);
        await f.start();
        assert.equal(history(), originalHistory);
        assert.equal(f.messages().filter(m => m.type === 'EXECUTION_FEEDBACK').length, 1);
        const cards = f.messages().filter(m => m.planPayload?.previousPlanId === planId);
        assert.equal(cards.length, 1);
        assert.equal(cards[0].planPayload?.previousStageSha, initial.candidateSha);
        assert.deepEqual(f.calls, []);
        return;
      }
      const preview = await first.preview();
      assert.equal(preview.phase, 'INTERRUPTED');
      assert.equal(preview.expectedSha, initial.candidateSha ?? f.baseline);
      const resume = request(preview, 'resume');
      if (point === '旧执行器退出未知') {
        assert.equal(preview.tasks[0].status, 'blocked');
        assert.equal(preview.tasks[0].remaining, 2);
        assert.deepEqual(preview.tasks[0].files, ['api.txt']);
        assert.ok(!preview.actions.includes('resume'));
        await assert.rejects(first.confirm(resume));
        const end = request(preview, 'end');
        assert.equal((await first.confirm(end)).duplicate, false);
        const second = await f.start();
        assert.equal((await second.confirm(end)).duplicate, true);
        assert.equal(f.snapshot().cancelled, true);
        assert.equal(readFileSync(join(initial.attempts![0].path, 'api.txt'), 'utf8'), '未提交的手工修改\n');
        assert.equal(history(), originalHistory);
        assert.deepEqual(f.calls, []);
        return;
      }
      const expectedCalls = point === '审批后未派发' ? ['api'] : point === '候选已集成首项' ? ['docs'] : [];
      assert.ok(preview.actions.includes('resume'), JSON.stringify(preview));
      assert.equal(preview.tasks[0].status, point === '审批后未派发' ? 'pending' : 'reuse');
      const confirmed = await Promise.all([first.confirm(resume), first.confirm(resume)]);
      assert.deepEqual(confirmed.map(r => r.duplicate).sort(), [false, true]);
      await assert.rejects(first.confirm({ ...resume, idempotencyKey: 'stale' }));
      await first.feedback;
      assert.equal(f.snapshot().phase, 'REVIEWED', f.snapshot().summary);
      assert.equal(history(), originalHistory);
      assert.deepEqual(f.calls, expectedCalls);
      assert.equal(f.snapshot().attempts?.length, f.tasks.length);
      if (initial.attempts?.length) assert.deepEqual(f.snapshot().attempts?.[0], initial.attempts[0]);
      const reviewed = await first.preview();
      assert.deepEqual(f.reviews, [reviewed.expectedSha]);
      assert.ok(reviewed.actions.includes('publish'), JSON.stringify(reviewed));
      const publish = request(reviewed, 'publish');
      assert.equal((await first.confirm(publish)).duplicate, false);
      const second = await f.start();
      assert.equal((await second.confirm(publish)).duplicate, true);
      assert.equal(f.git('rev-parse', 'HEAD'), reviewed.expectedSha);
      assert.equal(history(), `${reviewed.expectedSha}\n${originalHistory}`);
      assert.equal(f.git('status', '--porcelain'), '');
      for (const { id } of f.tasks) {
        assert.equal(f.show(`${reviewed.expectedSha}:${id}.txt`), `${id} verified\n`);
        assert.equal(readFileSync(join(f.workspace, `${id}.txt`), 'utf8').replace(/\r\n/g, '\n'), `${id} verified\n`);
      }
      assert.deepEqual(f.calls, expectedCalls);
      assert.equal(f.messages().filter(m => m.planPayload?.previousPlanId === planId).length, 1);
    });
  }
}

for (const checkpoint of ['合入前','快进后未记账','下一张卡已创建'] as const) {
  for (let i=1; i<=10; i++) test('AF09 · '+checkpoint+' '+i+'/10', {timeout:30000}, async t => {
    const f = await interrupt(t, checkpoint === '合入前' ? '验收中' : '快进后未记账');
    const sha = f.snapshot().candidateSha!;
    if (checkpoint === '合入前') {
      f.repo.saveManagedRun(runId, {...f.snapshot(), phase:'PUBLISHING',publishIntent:sha,
        review:{sha,checks:['test'],passed:true,reasons:['独立验收完成']}});
    } else if (checkpoint === '下一张卡已创建') {
      await f.start();
      assert.equal(f.messages().filter(m=>m.planPayload?.previousPlanId===planId).length,1);
      // 模拟发卡事务已提交，最终 settled 标志未落盘。
      f.repo.saveManagedRun(runId, {...f.snapshot(),settled:false});
    }
    const history=()=>f.git('reflog','show','--format=%H','main');
    const before=history();
    const files=['package.json','check.cjs',...(checkpoint==='合入前'?[]:['api.txt'])];
    const content=()=>files.map(file=>readFileSync(join(f.workspace,file),'utf8'));
    const original=content();
    await f.start();
    await f.start();
    assert.equal(history(),before);
    assert.deepEqual(content(),original);
    const cards=f.messages().filter(m=>m.planPayload?.previousPlanId===planId);
    assert.equal(cards.length, checkpoint==='合入前'?0:1);
    if (cards.length) {
      assert.equal(cards[0].planPayload?.status,'PENDING');
      assert.equal(cards[0].planPayload?.previousStageSha,sha);
    }
    assert.equal(f.git('rev-parse','HEAD'),checkpoint==='合入前'?f.baseline:sha);
    assert.deepEqual([f.calls,f.reviews],[[],[]]);
    console.log('AF09', JSON.stringify({checkpoint,i,base:f.baseline,sha,target:f.git('rev-parse','HEAD'),
      cards:cards.length,workers:f.calls.length,reviews:f.reviews.length}));
  });
}

for (const variant of ['checks','candidate','attempt','branch','advanced','squash','revoked'] as const) {
  test('接续拒绝失效证据：'+variant, async t=>{
    const f=await interrupt(t,'快进后未记账');
    const run=f.snapshot();
    if (variant==='checks') f.repo.saveManagedRun(runId,{...run,review:{...run.review!,checks:[]}});
    if (variant==='candidate') f.repo.saveManagedRun(runId,{...run,review:{...run.review!,sha:f.baseline}});
    if (variant==='attempt') f.repo.saveManagedRun(runId,{...run,attempts:[]});
    if (variant==='branch') f.git('switch','-c','other');
    if (variant==='advanced') f.git('commit','--allow-empty','-m','new target');
    if (variant==='squash') {
      f.git('reset','--soft',f.baseline);
      f.git('commit','-m','same tree different SHA');
      assert.equal(f.git('rev-parse','HEAD^{tree}'),f.git('rev-parse',run.candidateSha!+'^{tree}'));
      assert.notEqual(f.git('rev-parse','HEAD'),run.candidateSha);
    }
    if (variant==='revoked') f.repo.saveModelRoutingPolicy({approvedVerificationChecksByWorkspace:{[f.workspace]:[]}});
    const head=f.git('rev-parse','HEAD');
    await f.start();
    assert.equal(f.git('rev-parse','HEAD'),head);
    assert.equal(f.snapshot().phase,'INTERRUPTED');
    assert.equal(f.messages().filter(m=>m.planPayload?.previousPlanId===planId).length,0);
    assert.deepEqual([f.calls,f.reviews],[[],[]]);
  });
}

test('续做后手工快进：未确认合入的记录须先显式核对，不因重启发卡',async t=>{
  const f=await interrupt(t,'快进后未记账');
  const run=f.snapshot();
  f.repo.saveManagedRun(runId,{...run,phase:'REVIEWED',resumed:true,settled:true,publishIntent:''});
  const {service}=await f.start();
  const cards=()=>f.messages().filter(m=>m.planPayload?.previousPlanId===planId);
  assert.equal(cards().length,0);
  await service.checkDelivery(f.sessionId,runId,{candidate:run.candidateSha,revision:f.snapshot().revision});
  assert.equal(cards().length,1);
  assert.equal(f.snapshot().publishIntent,run.candidateSha);
  assert.equal(f.snapshot().phase,'PUBLISHED');
  assert.deepEqual([f.calls,f.reviews],[[],[]]);
});
