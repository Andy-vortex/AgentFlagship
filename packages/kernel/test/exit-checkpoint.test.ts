import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync, existsSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test, { type TestContext } from 'node:test';
import { initDatabase } from '../src/db/database.js';
import { KernelRepository } from '../src/db/repository.js';
import { Orchestrator, type OrchestratorDeps } from '../src/supervisor/orchestrator.js';
import { WorktreeManager } from '../src/pty/worktree-manager.js';
import type { AgentInfo, ProposedTask } from '@agent-office/shared';

import { PtyManager } from '../src/pty/pty-manager.js';
import type { RecoveryPreview, RecoveryAction } from '@agent-office/shared';
import { confirmWorkspaceCommands } from './support/confirm-commands.js';

type Runtime = { assistantOutput: string; awaitingExit: boolean; onClosed(code: number): void; abortedByUser?: boolean };
function git(cwd: string, ...args: string[]) {
  return execFileSync('git', args, {cwd, encoding: 'utf8', stdio: ['ignore','pipe','pipe']}).trim();
}
const agent = (id: string): AgentInfo => ({ id, name: id, displayName: id, installed: true, isSupervisor: id === 'supervisor', kind: 'cli', status:'IDLE', progress:0, modelId: 'test-free', executablePath: '/unit-test-cli' });
function fixture(t: TestContext) {
  confirmWorkspaceCommands(t);
  const root = mkdtempSync(path.join(os.tmpdir(), 'agentflagship-managed-'));
  const cwd = realpathSync.native(root);
  const oldHome = process.env.HOME, oldUserProfile = process.env.USERPROFILE;
  process.env.HOME = process.env.USERPROFILE = cwd;
  const repoPath = path.join(cwd, 'repo'); mkdirSync(repoPath);
  git(repoPath,'init','-b','main'); git(repoPath,'config','core.autocrlf','false'); git(repoPath,'config','core.eol','lf'); git(repoPath,'config','user.name','Fixture'); git(repoPath,'config','user.email','fixture@example.test');
  writeFileSync(path.join(repoPath,'package.json'), JSON.stringify({name:'fixture',scripts:{test:'node check.cjs'}}));
  writeFileSync(path.join(repoPath,'check.cjs'), "if (!require('fs').existsSync('api.txt')) process.exit(3);\n");
  git(repoPath,'add','.'); git(repoPath,'commit','-m','fixture');
  const db = initDatabase(':memory:');
  const repo = new KernelRepository(db);
  const session = repo.createSession({}, repoPath, 'supervisor');
  const orchestrator = new Orchestrator({repo, worktreeManager:new WorktreeManager(),
    scanner:{setAgentRuntimeOverlay() {}}, broadcast() {}, getSupervisorMcpConfigPath:()=>undefined} as unknown as OrchestratorDeps);
  Object.assign(orchestrator, {getAgents:()=>['worker1','worker2','worker3','worker4','supervisor'].map(agent), broadcastAgentsUpdated() {}, listPrerequisiteSkills:()=>[]});
  async function report(index = 0) {
    for (let i=0; i<1500; i++) {
      const message=repo.listMessagesBySession(session.id).filter(m=>m.type==='EXECUTION_FEEDBACK')[index];
      if (message) return message;
      await new Promise(r=>setTimeout(r,20));
    }
    assert.fail(JSON.stringify(repo.listThreadsBySession(session.id).map(th=>[th.title, th.status, th.latestLine])));
  }
  t.after(async () => {
    await orchestrator.shutdown(); db.close();
    if (oldHome === undefined) delete process.env.HOME; else process.env.HOME = oldHome;
    if (oldUserProfile === undefined) delete process.env.USERPROFILE; else process.env.USERPROFILE = oldUserProfile;
    rmSync(cwd,{force:true,recursive:true});
  });
  return {root:repoPath, repo, session, orchestrator, report};
}
const task=(id:string,writeScope: string[] = [`${id}.txt`],dependsOn:string[] = []): ProposedTask=>({id,agentId:'worker1',title:id, executionSpec: writeScope.length ? 'Create requested files' : 'Check prerequisite output', targetFiles:writeScope, writeScope, role:writeScope.length?'implement':'verify', acceptanceCriteria:[`Finish ${id}`], dependsOn});
function afterRestart(f: ReturnType<typeof fixture>) {
  f.repo.recoverManagedRuns();
  const service = new Orchestrator({repo:f.repo,worktreeManager:new WorktreeManager(),
    scanner:{setAgentRuntimeOverlay() {}},broadcast() {},getSupervisorMcpConfigPath:()=>undefined} as unknown as OrchestratorDeps);
  Object.assign(service,{getAgents:()=>['worker1','worker2','worker3','supervisor'].map(agent),broadcastAgentsUpdated(){},listPrerequisiteSkills:()=>[]});
  return service;
}
// 在真实隔离目录中启动可控的本机子进程，走内核的退出通知，不访问模型服务。
function fail(runtime: Runtime, dir: string, file: string) {
  runtime.awaitingExit = true;
  return new Promise<number>((resolve, reject) => {
    void new PtyManager().spawnProcess({command:process.execPath, cwd:dir,
      args:['-e',"require('fs').writeFileSync(process.argv[1], 'UNVERIFIED_DRAFT'); process.exit(17)", file],
      onData:()=>{}, onClosed: runtime.onClosed, onExit:resolve}).catch(reject);
  });
}
const request = (p:RecoveryPreview, action:RecoveryAction) => ({action, revision:p.revision, expectedSha:p.expectedSha,
  idempotencyKey:action + '-' + p.revision});
async function start(f:ReturnType<typeof fixture>, proposedTasks = [task('api')]) {
  const sessionId=f.session.id;
  const plan=await f.orchestrator.proposeExecutionPlan({sessionId,planMarkdown:'断点回归',proposedTasks});
  await f.orchestrator.approvePlan(sessionId,{planId:plan.planId});
  await f.report();
  return `run_${plan.planId}`;
}

test('退出 17：复用已核对交付，重启后明确改派、单次续做、单独确认合入', async t=>{
  const f=fixture(t), sid=f.session.id;
  f.repo.saveModelRoutingPolicy({approvedVerificationChecksByWorkspace:{[f.root]:['test']}});
  const tasks=[task('api'),task('docs',['docs.txt'],['api']),task('verify',[],['docs'])];
  const calls:string[]=[];
  let contract='';
  const worker=async (r:Runtime,a:AgentInfo,th:{title:string;executionSpec:string},dir:string)=>{
    calls.push(th.title+':'+a.id);
    if (th.title==='docs') {
      if (a.id==='worker1') return fail(r,dir,'docs.txt');
      contract=th.executionSpec;
      assert.equal(existsSync(path.join(dir,'docs.txt')),false);
      assert.equal(readFileSync(path.join(dir,'api.txt'),'utf8'),'verified');
    }
    if (th.title!=='verify') writeFileSync(path.join(dir,th.title+'.txt'),'verified');
    else assert.equal(readFileSync(path.join(dir,'docs.txt'),'utf8'),'verified');
    r.assistantOutput='已执行检查并核对提交的产物。'; return 0;
  };
  Object.assign(f.orchestrator,{executeCliWorker:worker});
  const runId=await start(f,tasks);
  assert.deepEqual(calls,['api:worker1','docs:worker1']);
  const run=f.repo.getManagedRun(runId)!;
  assert.equal(run.phase,'INTERRUPTED');
  const [first]=await f.orchestrator.recoveryPreviews(sid);
  assert.deepEqual(first.tasks.map(r=>r.status),['reuse','retry','waiting']);
  assert.deepEqual(first.tasks[1].checkpoint,{agentId:'worker1',exitCode:17});
  assert.equal(first.suggestion?.kind,'exit');
  assert.deepEqual(first.suggestion?.affected,['docs','verify']);
  assert.deepEqual(first.suggestion?.preserved,['api']);
  assert.equal(first.tasks[1].remaining,2);
  assert.equal(existsSync(path.join(run.candidatePath!,'docs.txt')),false);
  const draft=path.join(first.tasks[1].worktree!,'docs.txt');
  assert.equal(readFileSync(draft,'utf8'),'UNVERIFIED_DRAFT');
  assert.deepEqual(f.repo.getManagedRun(runId),run);
  await f.orchestrator.shutdown();
  const service=afterRestart(f);
  Object.assign(service,{executeCliWorker:worker,getBatchReviewModel:()=>async ({prompt}:{prompt:string})=>{
    const candidateSha=prompt.match(/"candidateSha"\s*:\s*"([a-f0-9]{40})"/)?.[1];
    return JSON.stringify({verdict:'PASS',candidateSha,reasons:tasks.map(t=>({message:'已核对候选和测试记录',evidenceIds:['diff','check:test'],taskIds:[t.id],criterionIds:[t.id+':1']}))});
  }});
  const preview=async()=> (await service.recoveryPreviews(sid))[0];
  const change={...request(await preview(),'reassign'),taskId:'docs',agentId:'worker2'};
  await assert.rejects(service.confirmRecovery(sid,runId,{...change,agentId:'supervisor'}));
  await service.confirmRecovery(sid,runId,change);
  assert.equal((await service.confirmRecovery(sid,runId,change)).duplicate,true);
  assert.equal(calls.length,2);
  const next=await preview();
  assert.equal(next.tasks[1].agentId,'worker2');
  assert.ok(!next.actions.includes('reassign'));
  await assert.rejects(service.confirmRecovery(sid,runId,request(first,'resume')));
  const resume=request(next,'resume');
  const res=await Promise.all([service.confirmRecovery(sid,runId,resume),service.confirmRecovery(sid,runId,resume)]);
  assert.deepEqual(res.map(r=>r.duplicate).sort(),[false,true]);
  await f.report(1);
  assert.deepEqual(calls,['api:worker1','docs:worker1','docs:worker2','verify:worker1']);
  assert.match(contract,/\[断点交接\].*worker1.*17.*2\/3/);
  assert.ok(contract.includes(first.tasks[0].sha!));
  assert.ok(!contract.includes('UNVERIFIED_DRAFT') && !contract.includes(first.tasks[1].worktree!));
  assert.equal(readFileSync(draft,'utf8'),'UNVERIFIED_DRAFT');
  assert.equal(existsSync(path.join(f.root,'docs.txt')),false);
  const ready=await preview();
  assert.ok(ready.actions.includes('publish'),JSON.stringify(ready));
  await service.confirmRecovery(sid,runId,request(ready,'publish'));
  assert.equal(git(f.root,'show','HEAD:docs.txt'),'verified');
  await service.shutdown();
});

test('首项即失败：每次确认只消耗一次，第三次后保留三个现场，禁止再派', async t=>{
  const f=fixture(t), sid=f.session.id;
  Object.assign(f.orchestrator,{executeCliWorker:(r:Runtime,_a:AgentInfo,_th:unknown,dir:string)=>fail(r,dir,'api.txt')});
  const runId=await start(f);
  for(let i=1;i<=3;i++) {
    const run=f.repo.getManagedRun(runId)!;
    assert.equal(run.attempts?.length,i);
    assert.equal(run.candidateSha,run.originalSha);
    assert.equal(new Set(run.attempts!.map(a=>a.path)).size,i);
    for (const a of run.attempts!) assert.equal(readFileSync(path.join(a.path,'api.txt'),'utf8'),'UNVERIFIED_DRAFT');
    const [p]=await f.orchestrator.recoveryPreviews(sid);
    assert.equal(p.tasks[0].remaining,3-i);
    if (i===3) {
      assert.deepEqual(p.actions,['end']);
      await assert.rejects(f.orchestrator.confirmRecovery(sid,runId,request(p,'resume')));
      await f.orchestrator.confirmRecovery(sid,runId,request(p,'end'));
      assert.deepEqual(await f.orchestrator.recoveryPreviews(sid),[]);
    } else {
      await f.orchestrator.confirmRecovery(sid,runId,request(p,'resume'));
      await f.report(i);
    }
  }
});

test('按退出时路由限制费用：配置升档、余额耗尽、忙碌成员均不可改派，撤权与候选漂移拦截过期确认', async t=>{
  const f=fixture(t), sid=f.session.id;
  f.repo.saveModelRoutingPolicy({approvedVerificationChecksByWorkspace:{[f.root]:['test']}});
  Object.assign(f.orchestrator,{executeCliWorker:(r:Runtime,_a:AgentInfo,_th:unknown,dir:string)=>fail(r,dir,'api.txt')});
  const runId=await start(f);
  const preview=async()=> (await f.orchestrator.recoveryPreviews(sid))[0];
  const original=await preview();
  const agents=[{...agent('worker1'),modelId:'opus'},agent('worker2'),{...agent('costly'),modelId:'opus'},
    {...agent('empty'),quota:{source:'cli-config',remainingTokens:0,modelId:'test-free'}},
    {...agent('busy'),status:'RUNNING'},agent('supervisor')];
  Object.assign(f.orchestrator,{getAgents:()=>agents});
  const p=await preview();
  assert.ok(!p.actions.includes('resume'));
  assert.deepEqual(p.suggestion?.alternatives.map(a=>a.id),['worker2']);
  const via=(agentId:string)=>({...request(p,'reassign'),taskId:'api',agentId});
  await assert.rejects(f.orchestrator.confirmRecovery(sid,runId,request(original,'resume')));
  await assert.rejects(f.orchestrator.confirmRecovery(sid,runId,via('costly')));
  agents[1].modelId='opus';
  await assert.rejects(f.orchestrator.confirmRecovery(sid,runId,via('worker2')));
  agents[1].modelId='test-free';
  const dirty=path.join(f.repo.getManagedRun(runId)!.candidatePath!,'foreign.txt');
  writeFileSync(dirty,'keep');
  assert.deepEqual((await preview()).actions,['end']);
  await assert.rejects(f.orchestrator.confirmRecovery(sid,runId,via('worker2')));
  assert.equal(readFileSync(dirty,'utf8'),'keep'); rmSync(dirty);
  f.repo.saveModelRoutingPolicy({approvedVerificationChecksByWorkspace:{}});
  assert.deepEqual((await preview()).actions,['end']);
  await assert.rejects(f.orchestrator.confirmRecovery(sid,runId,via('worker2')));
  assert.equal(f.repo.getManagedRun(runId)?.attempts?.length,1);
});

test('二次中断：已确认但尚未开工的新线程不重复计费，映射不一致则停止', async t=>{
  const f=fixture(t), sid=f.session.id;
  Object.assign(f.orchestrator,{executeCliWorker:(r:Runtime,_a:AgentInfo,_th:unknown,dir:string)=>fail(r,dir,'api.txt')});
  const runId=await start(f);
  const [first]=await f.orchestrator.recoveryPreviews(sid);
  Object.assign(f.orchestrator,{scheduleManagedRuns(){}});
  await f.orchestrator.confirmRecovery(sid,runId,request(first,'resume'));
  const queued=f.repo.getManagedRun(runId)!;
  assert.notEqual(queued.taskThreads!.api,queued.attempts![0].threadId);
  await f.orchestrator.shutdown();
  const service=afterRestart(f);
  const [p]=await service.recoveryPreviews(sid);
  assert.equal(p.tasks[0].remaining,2);
  assert.equal(p.tasks[0].checkpoint?.exitCode,17);
  assert.ok(p.actions.includes('resume'),JSON.stringify(p));
  const updated=f.repo.getManagedRun(runId)!;
  updated.attempts![0].checkpoint!.pendingThreadId='unknown';
  f.repo.saveManagedRun(runId,updated);
  assert.deepEqual((await service.recoveryPreviews(sid))[0].actions,['end']);
  await service.shutdown();
});

for (const mode of ['unknown','mismatch','cancelled'] as const) {
  test('不得生成可操作断点：'+mode,async t=>{
    const f=fixture(t);
    Object.assign(f.orchestrator,{executeCliWorker:async(r:Runtime)=>{
      r.awaitingExit=true;
      if (mode==='cancelled') r.abortedByUser=true;
      if (mode!=='unknown') r.onClosed(17);
      return mode==='mismatch'?0:17;
    }});
    const runId=await start(f);
    const run=f.repo.getManagedRun(runId)!;
    assert.equal(run.phase,'BLOCKED');
    assert.equal(run.attempts?.length,1);
    assert.ok(!run.attempts![0].checkpoint);
    assert.deepEqual(await f.orchestrator.recoveryPreviews(f.session.id),[]);
  });
}
