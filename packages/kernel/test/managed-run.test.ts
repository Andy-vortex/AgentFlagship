import { previewTeam, teamCatalog } from '../src/supervisor/team.js';
import {createHash} from 'node:crypto';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test, { type TestContext } from 'node:test';
import { initDatabase } from '../src/db/database.js';
import { KernelRepository } from '../src/db/repository.js';
import { Orchestrator, type OrchestratorDeps } from '../src/supervisor/orchestrator.js';
import { WorktreeManager } from '../src/pty/worktree-manager.js';
import { defaultNpmCache } from '../src/supervisor/preflight.js';
import { npmCommand } from '../src/supervisor/run-review.js';
import type { AgentInfo, ProposedTask } from '@agent-office/shared';

function git(cwd: string, ...args: string[]) {
  return execFileSync('git', args, {cwd, encoding: 'utf8', stdio: ['ignore','pipe','pipe']}).trim();
}
const agent = (id: string): AgentInfo => ({ id, name: id, displayName: id, installed: true, isSupervisor: id === 'supervisor', kind: 'cli', status:'IDLE', progress:0, modelId: 'test-free', executablePath: '/unit-test-cli' });
/**
 * `reportWithinMs`: wait for feedback until this long after the fixture was made, then fail
 * with the thread states. Pass it with a test timeout a little longer, so a stuck run names its
 * step before the runner cancels the test. Without it, keep the old poll count.
 */
function fixture(t: TestContext, supervisorId = 'supervisor', reportWithinMs?: number) {
  confirmWorkspaceCommands(t);
  const deadline = reportWithinMs === undefined ? undefined : Date.now() + reportWithinMs;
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
  const session = repo.createSession({}, repoPath, supervisorId);
  const orchestrator = new Orchestrator({repo, worktreeManager:new WorktreeManager(),
    scanner:{setAgentRuntimeOverlay() {}}, broadcast() {}, getSupervisorMcpConfigPath:()=>undefined} as unknown as OrchestratorDeps);
  Object.assign(orchestrator, {getAgents:()=>['worker1','worker2','worker3','worker4','supervisor'].map(agent), broadcastAgentsUpdated() {}, listPrerequisiteSkills:()=>[]});
  async function report(index = 0) {
    for (let i=0; deadline === undefined ? i<(supervisorId === 'claude' ? 12000 : 1500) : Date.now()<deadline; i++) {
      const message=repo.listMessagesBySession(session.id).filter(m=>m.type==='EXECUTION_FEEDBACK')[index];
      if (message) return message;
      await new Promise(r=>setTimeout(r,20));
    }
    assert.fail('feedback '+index+' not received: '+JSON.stringify(repo.listThreadsBySession(session.id).map(th=>[th.title, th.status, th.latestLine])));
  }
  t.after(async () => {
    await orchestrator.shutdown(); db.close();
    if (oldHome === undefined) delete process.env.HOME; else process.env.HOME = oldHome;
    if (oldUserProfile === undefined) delete process.env.USERPROFILE; else process.env.USERPROFILE = oldUserProfile;
    rmSync(cwd,{force:true,recursive:true,maxRetries:5,retryDelay:200});
  });
  return {root:repoPath, repo, session, orchestrator, report};
}
const task=(id:string,writeScope: string[] = [`${id}.txt`],dependsOn:string[] = []): ProposedTask=>({id,agentId:'worker1',title:id, executionSpec: writeScope.length ? 'Create requested files' : 'Check prerequisite output', targetFiles:writeScope, writeScope, role:writeScope.length?'implement':'verify', acceptanceCriteria:[`Finish ${id}`], dependsOn});

test('real worktrees respect worker limits and verify a dependency commit; no approval leaves a candidate only', async t=>{
  const f=fixture(t);
  const initial=git(f.root,'rev-parse','HEAD');
  let running=0, maximum=0; const used=new Set<string>();
  // Git checkout time varies across runners. The first three workers must
  // actually overlap; a slower machine must not shorten the observation window.
  let release!: () => void;
  const firstWave = new Promise<void>(resolve => { release = resolve; });
  let timedOut = false;
  const timeout = setTimeout(() => { timedOut = true; release(); }, 15_000);
  t.after(() => clearTimeout(timeout));
  let dependencyVisible = false;
  Object.assign(f.orchestrator,{executeCliWorker: async (runtime: {assistantOutput:string}, a: AgentInfo, th:{title:string}, dir:string) => {
    assert.equal(used.has(a.id),false); used.add(a.id); running++; maximum=Math.max(running,maximum);
    if (running === 3) { clearTimeout(timeout); release(); }
    await firstWave;
    if(th.title==='verify') dependencyVisible=existsSync(path.join(dir,'api.txt'));
    else writeFileSync(path.join(dir,`${th.title}.txt`),`artifact for ${th.title}\n`);
    runtime.assistantOutput = `执行完成，已交付 ${th.title}，有可核对输出。`;
    used.delete(a.id); running--; return 0;
  }});
  const plan=await f.orchestrator.proposeExecutionPlan({sessionId:f.session.id,planMarkdown:'协作计划',proposedTasks:[task('api'),task('docs'),task('ui'),task('stats'),task('verify',[],['api'])]});
  await f.orchestrator.approvePlan(f.session.id,{planId:plan.planId});
  const report=await f.report();
  assert.equal(timedOut, false, "the first wave did not reach three workers");
  assert.equal(maximum,3);
  assert.ok(dependencyVisible);
  assert.match(report.content,/未授权自动验证，未合入/);
  assert.equal(report.senderId,'system');
  assert.equal(git(f.root,'rev-parse','HEAD'),initial);
  assert.equal(f.repo.getSessionById(f.session.id)?.planStatus,'IDLE');
});

test('publishes only after actual project checks and a structured reviewer PASS', async t=>{
  const f=fixture(t);
  f.repo.saveModelRoutingPolicy({approvedVerificationChecksByWorkspace:{[f.root]:['test']}});
  Object.assign(f.orchestrator,{
    executeCliWorker: async (runtime: {assistantOutput:string}, _a: AgentInfo, _th:unknown, dir:string) => {
      writeFileSync(path.join(dir,'api.txt'),'approved candidate\n'); runtime.assistantOutput='已完成实际实现，产物在 api.txt。'; return 0;
    },
    getBatchReviewModel: () => async ({prompt}:{prompt: string}) => {
      const sha=prompt.match(/"candidateSha"\s*:\s*"([a-f0-9]{40})"/)?.[1];
      return JSON.stringify({verdict:'PASS',candidateSha:sha,reasons:[{message:'已核对候选与验证结果',evidenceIds:['diff','check:test'],taskIds:['api'],criterionIds:['api:1']}]});
    },
  });
  const plan=await f.orchestrator.proposeExecutionPlan({sessionId:f.session.id,planMarkdown:'实现 API',proposedTasks:[task('api')]});
  await f.orchestrator.approvePlan(f.session.id,{planId:plan.planId});
  const report=await f.report();
  assert.match(report.content,/主控验收通过，已合入/);
  assert.ok(existsSync(path.join(f.root,'api.txt')));
  assert.equal(f.repo.getSessionById(f.session.id)?.planStatus,'COMPLETED');
  const head = git(f.root,'rev-parse','HEAD');
  Object.assign(f.orchestrator,{executeCliWorker: async (runtime:{assistantOutput:string})=>{
    runtime.assistantOutput='已完成第二轮，已合入。'; return 0;
  }});
  const next = await f.orchestrator.proposeExecutionPlan({sessionId:f.session.id,planMarkdown:'第二轮',proposedTasks:[task('docs')]});
  await f.orchestrator.approvePlan(f.session.id,{planId:next.planId});
  const failed = await f.report(1);
  assert.notEqual(failed.linkedThreadId,report.linkedThreadId);
  assert.match(failed.content,/docs/);
  assert.doesNotMatch(failed.content,/主控验收通过|已合入|check:test|已核对候选|api.txt/);
  assert.equal(git(f.root,'rev-parse','HEAD'),head);
});

test('reopens only the task cited by the supervisor and reviews the changed SHA again', async t=>{
  const f=fixture(t);
  f.repo.saveModelRoutingPolicy({approvedVerificationChecksByWorkspace:{[f.root]:['test']}});
  const calls=new Map<string,number>(); const reviewed: string[]=[];
  Object.assign(f.orchestrator,{
    executeCliWorker:async (runtime:{assistantOutput:string}, _a:AgentInfo, th:{title:string}, dir:string) => {
      const count=(calls.get(th.title) ?? 0)+1; calls.set(th.title,count);
      writeFileSync(path.join(dir,`${th.title}.txt`),`Revision ${count} for ${th.title}\n`);
      runtime.assistantOutput='已交付结果、核查改动范围及可核对的验证信息。'; return 0;
    },
    getBatchReviewModel:()=>async ({prompt}:{prompt:string})=>{
      const sha=prompt.match(/"candidateSha"\s*:\s*"([a-f0-9]{40})"/)?.[1]; assert.ok(sha); reviewed.push(sha);
      const reason=(taskId:string)=>({message:'基于候选差异和测试记录',evidenceIds:['diff','check:test'],taskIds:[taskId],criterionIds:[`${taskId}:1`]});
      return JSON.stringify({verdict:reviewed.length===1?'NEEDS_REWORK':'PASS',candidateSha:sha,reasons:reviewed.length===1?[reason('api')]:['api','docs','client'].map(reason)});
    },
  });
  const plan=await f.orchestrator.proposeExecutionPlan({sessionId:f.session.id,planMarkdown:'协作实施',proposedTasks:[task('api'),task('docs'),task('client',['client.txt'],['api'])]});
  await f.orchestrator.approvePlan(f.session.id,{planId:plan.planId});
  const report=await f.report();
  assert.match(report.content,/主控验收通过，已合入/);
  assert.deepEqual([calls.get('api'),calls.get('docs')],[2,1]);
  assert.equal(new Set(reviewed).size,2);
  const snapshot=f.repo.getManagedRun(`run_${plan.planId}`)!;
  assert.equal(snapshot.attempts?.length,5);
  const usage=projectDelivery(snapshot).usage!;
  assert.equal(usage.rows.length,7);
  assert.deepEqual(usage.rows.filter(c=>c.role==='review').map(c=>c.attempt),[1,2]);
  assert.deepEqual(usage.rows.filter(c=>c.task==='api').map(c=>c.attempt),[1,2]);
  assert.equal(snapshot.attempts?.find(a=>a.taskId==='api')?.invalidated,true);
  assert.equal(snapshot.review?.sha,reviewed[1]);
  assert.equal(snapshot.publishIntent,reviewed[1]);
  assert.ok(snapshot.attempts?.every(a=>a.exitedAt && a.before && a.after && a.receipt));
  assert.equal(calls.get('client'),2);
  assert.deepEqual(snapshot.impact?.[0].downstream,['client']);
  assert.deepEqual(snapshot.impact?.[0].direct,['api']);
  assert.equal(snapshot.impact?.[0].sha,reviewed[0]);
  assert.deepEqual(snapshot.preflight?.results,[{name:'test',exitCode:0,status:'passed'}]);
  console.log('AF17',JSON.stringify({reviewed,calls:[...calls],impact:snapshot.impact}));
  assert.ok(snapshot.feedbackId);
  assert.ok(snapshot.settled);
});

test('Claude 复核只接受本工作区明确授权，撤销后不再发送候选', async t => {
  const f = fixture(t);
  const cli = agent('claude');
  let calls = 0;
  Object.assign(f.orchestrator, {
    getAgents: () => [cli],
    tryRunCliPlanner: async (member: AgentInfo, prompt: string, cwd: string, _level: string, _model: unknown, _session: unknown, hooks: {toolFree:boolean; systemPrompt:string}) => {
      assert.equal(member.id, 'claude');
      assert.notEqual(cwd, f.root);
      assert.equal(hooks.toolFree, true);
      assert.equal(hooks.systemPrompt, 'instructions');
      assert.equal(prompt, 'candidate');
      calls++;
      return 'review';
    },
  });
  const choose = () => f.orchestrator['getBatchReviewModel']({} as never, {
    supervisorId:'claude', workspaceKey:f.root, policy:f.repo.getModelRoutingPolicy(),
  } as never);
  const request = {system:'instructions', prompt:'candidate', signal:new AbortController().signal};
  assert.equal(choose(), undefined);
  f.repo.saveModelRoutingPolicy({cliReviewByWorkspace:{[f.root]:true}});
  const review = choose();
  assert.ok(review);
  assert.equal(await review(request), 'review');
  f.repo.saveModelRoutingPolicy({cliReviewByWorkspace:{}});
  await assert.rejects(review(request));
  assert.equal(calls,1);
});

test('合成仓库中 Codex 返回文本，Claude 复核候选后合入', {skip: !process.env.AGENT_TEST_CLAUDE_PATH || !process.env.AGENT_TEST_CODEX_PATH}, async t => {
  const home = process.env.HOME!;
  const f = fixture(t, 'claude');
  const tempHome = process.env.HOME!;
  const cli = {...agent('claude'), isSupervisor:true, executablePath:process.env.AGENT_TEST_CLAUDE_PATH!};
  const planner = f.orchestrator['tryRunCliPlanner'].bind(f.orchestrator);
  f.repo.saveModelRoutingPolicy({approvedVerificationChecksByWorkspace:{[f.root]:['test']},cliReviewByWorkspace:{[f.root]:true}});
  Object.assign(f.orchestrator, {
    getAgents: () => [{...agent('codex'),executablePath:process.env.AGENT_TEST_CODEX_PATH!},cli],
    tryRunCliPlanner: async (...args: Parameters<typeof planner>) => {
      process.env.HOME = home;
      try { return await planner(...args); } finally { process.env.HOME = tempHome; }
    },
    executeCliWorker: async (runtime:{assistantOutput:string}, _a:AgentInfo, _th:unknown, dir:string) => {
      const output = execFileSync(process.env.AGENT_TEST_CODEX_PATH!, ['exec','--ephemeral','--sandbox','read-only','--skip-git-repo-check','--ignore-user-config','Output only the literal text HELLO_API. Do not use tools.'], {cwd:dir, env:{...process.env,HOME:home},encoding:'utf8',timeout:60000,stdio:['ignore','pipe','ignore']}).trim();
      assert.equal(output,'HELLO_API');
      writeFileSync(path.join(dir,'api.txt'),output+'\n');
      runtime.assistantOutput='已生成 api.txt，内容为 HELLO_API。'; return 0;
    },
  });
  const plan=await f.orchestrator.proposeExecutionPlan({sessionId:f.session.id,planMarkdown:'写入 api.txt',proposedTasks:[{...task('api'),executionSpec:'在 api.txt 写入 HELLO_API',acceptanceCriteria:['api.txt 包含 HELLO_API']}]});
  const card=f.repo.findMessageByPlanId(f.session.id,plan.planId)!;
  const ctx=f.orchestrator.teamContext(f.session.id,plan.planId);
  const {stamp,template}=previewTeam(ctx,teamCatalog(ctx).builtins[0].template);
  assert.equal(template.members[0].id,'codex');
  await f.orchestrator.approvePlan(f.session.id,{planId:plan.planId,messageId:card.id,revisionCount:0,teamChoice:{stamp,template}});
  assert.match((await f.report()).content,/主控验收通过，已合入/);
  assert.equal(git(f.root,'show','HEAD:api.txt'),'HELLO_API');
  const run=f.repo.getManagedRun('run_'+plan.planId)!;
  assert.equal(run.team?.template.mode,'solo');
  assert.equal(run.team?.reviewer,'claude');
  assert.equal(run.attempts?.[0].agentId,'codex');
});

function afterRestart(f: ReturnType<typeof fixture>) {
  f.repo.recoverManagedRuns();
  const service = new Orchestrator({repo:f.repo,worktreeManager:new WorktreeManager(),
    scanner:{setAgentRuntimeOverlay() {}},broadcast() {},getSupervisorMcpConfigPath:()=>undefined} as unknown as OrchestratorDeps);
  Object.assign(service,{getAgents:()=>['worker1','worker2','worker3','supervisor'].map(agent),broadcastAgentsUpdated(){},listPrerequisiteSkills:()=>[]});
  return service;
}

test('重启只补等待项，双窗口只派一次，复核后须单独确认合入',async t=>{
  const f=fixture(t);
  const id=f.session.id;
  f.repo.saveModelRoutingPolicy({approvedVerificationChecksByWorkspace:{[f.root]:['test']}});
  const calls:string[]=[];
  const worker=async (r:{assistantOutput:string},_:AgentInfo,th:{title:string},dir:string)=>{
    calls.push(th.title);
    writeFileSync(path.join(dir,`${th.title}.txt`),'verified\n'); r.assistantOutput='已完成文件实际写入并提供检查记录。'; return 0;
  };
  Object.assign(f.orchestrator,{executeCliWorker:worker});
  const tasks=[task('api'),task('docs',['docs.txt'],['api'])];
  const plan=await f.orchestrator.proposeExecutionPlan({sessionId:id,planMarkdown:'协作',proposedTasks:tasks});
  await f.orchestrator.approvePlan(id,{planId:plan.planId,editedTasks:[tasks[0],{...tasks[1],agentId:'offline'}]});
  const runId=`run_${plan.planId}`;
  for(let i=0;i<200 && !f.repo.listThreadsBySession(id).some(th=>th.latestLine?.includes('等待指定成员'));i++) await new Promise(r=>setTimeout(r,20));
  assert.deepEqual(calls,['api']);
  await f.orchestrator.shutdown();
  const service=afterRestart(f);
  Object.assign(service,{executeCliWorker:worker,getBatchReviewModel:()=>async ({prompt}:{prompt:string})=>{
    const sha=prompt.match(/"candidateSha"\s*:\s*"([a-f0-9]{40})"/)?.[1];
    return JSON.stringify({verdict:'PASS',candidateSha:sha,reasons:tasks.map(t=>({message:'已核对候选和测试记录',evidenceIds:['diff','check:test'],taskIds:[t.id],criterionIds:[`${t.id}:1`]}))});
  }});
  const preview=async()=> (await service.recoveryPreviews(id)).find(p=>p.runId===runId)!;
  const before=await preview();
  assert.equal(before.tasks[0].status,'reuse');
  assert.ok(before.actions.includes('reassign'));
  const change={action:'reassign' as const,taskId:'docs',agentId:'worker2',expectedSha:before.expectedSha,revision:before.revision,idempotencyKey:'switch-worker'};
  await assert.rejects(service.confirmRecovery(id,runId,{...change,agentId:'missing'}));
  await service.confirmRecovery(id,runId,change);
  const next=await preview();
  assert.ok(next.actions.includes('resume'),JSON.stringify(next));
  const req={action:'resume' as const,revision:next.revision,expectedSha:next.expectedSha,idempotencyKey:'resume-task'};
  const results=await Promise.all([service.confirmRecovery(id,runId,req),service.confirmRecovery(id,runId,req)]);
  assert.deepEqual(results.map(r=>r.duplicate).sort(),[false,true]);
  await assert.rejects(service.confirmRecovery(id,runId,{...req,idempotencyKey:'stale-window'}));
  await f.report();
  assert.deepEqual(calls,['api','docs']);
  assert.equal(existsSync(path.join(f.root,'docs.txt')),false);
  const reviewed=await preview();
  assert.ok(reviewed.actions.includes('publish'),JSON.stringify(reviewed));
  const publish={action:'publish' as const,revision:reviewed.revision,expectedSha:reviewed.expectedSha,idempotencyKey:'publish-once'};
  writeFileSync(path.join(f.root,'user.txt'),'keep');
  await assert.rejects(service.confirmRecovery(id,runId,publish));
  assert.ok(existsSync(path.join(f.root,'user.txt')));
  rmSync(path.join(f.root,'user.txt'));
  await service.confirmRecovery(id,runId,publish);
  assert.equal(git(f.root,'rev-parse','HEAD'),reviewed.expectedSha);
  assert.equal(f.repo.getManagedRun(runId)?.phase,'PUBLISHED');
  assert.equal((await service.confirmRecovery(id,runId,publish)).duplicate,true);
  await service.shutdown();
});

import { projectDelivery, liveDelivery } from '../src/supervisor/delivery.js';
import { readFileSync, unlinkSync } from 'node:fs';

// Hang guards only; no assertion here is about speed. The slowest case, prepare, runs
// npm pack/cache add, a clone, npm ci and the checks twice. Measured on CI (100+ runs each):
// macOS Intel median 10.5 s, p99 22.5 s, max 30.1 s (hit the old 30 s guard); Windows max
// 20.8 s; Ubuntu max 5.6 s. The kernel gives each of these steps 90-120 s, and the same flow in
// delivery-stress.test.ts has a 120 s guard.
const HANDOFF_TIMEOUT_MS = 120_000;
const HANDOFF_REPORT_MS = HANDOFF_TIMEOUT_MS - 10_000;
for (const [scenario, reason] of [
  ['normal','MERGED'], ['unauthorized','CHECK_PERMISSION'], ['draft','AWAITING_MERGE'],
  ['missing','MISSING_DEPENDENCY'], ['prepare','MISSING_DEPENDENCY'], ['oversize','INCOMPLETE_DIFF'], ['assertion','REWORK'],
] as const) {
  test('交接单 · 两阶段 ' + scenario, {timeout:HANDOFF_TIMEOUT_MS}, async t => {
    const started = performance.now();
    const elapsed = () => Math.round(performance.now() - started);
    const f = fixture(t, 'supervisor', HANDOFF_REPORT_MS);
    const {repo,orchestrator,root,session:{id:sessionId}} = f;
    if (['prepare','missing','assertion'].includes(scenario)) {
      writeFileSync(path.join(root,'package.json'), JSON.stringify({name:'example', scripts:{test:'node check.cjs'},
        devDependencies:{'af-fixture-only':'1.0.0'}}));
      writeFileSync(path.join(root,'check.cjs'), scenario !== 'assertion'
        ? "require('af-fixture-only')" : "require('node:assert/strict').equal(2,3)");
      if (scenario === 'prepare') {
        const dir = path.join(os.homedir(),'pack');
        mkdirSync(dir);
        writeFileSync(path.join(dir,'package.json'),JSON.stringify({name:'af-fixture-only',version:'1.0.0'}));
        writeFileSync(path.join(dir,'index.js'),'module.exports = true;');
        // Cache the package where the kernel's offline preparation looks for it.
        const npm = (...args:string[])=>{
          const command = npmCommand(args);
          return execFileSync(command.file,command.args,{cwd:dir,encoding:'utf8',windowsVerbatimArguments:command.windowsVerbatimArguments,env:{
            PATH:process.env.PATH, HOME:os.homedir(), USERPROFILE:os.homedir(), npm_config_cache:defaultNpmCache(),
            npm_config_offline:'true',npm_config_ignore_scripts:'true'}});
        };
        npm('pack','--silent');
        const tar = 'af-fixture-only-1.0.0.tgz';
        npm('cache','add','./'+tar);
        const integrity = 'sha512-'+createHash('sha512').update(readFileSync(path.join(dir,tar))).digest('base64');
        writeFileSync(path.join(root,'package-lock.json'),JSON.stringify({lockfileVersion:3,packages:{
          '':{name:'example',devDependencies:{'af-fixture-only':'1.0.0'}},
          'node_modules/af-fixture-only':{version:'1.0.0',integrity,resolved:'https://registry.npmjs.org/af-fixture-only/-/'+tar}
        }}));
        git(root,'add','package-lock.json');
      }
      git(root,'commit','-am','prepare checks');
    }
    const base = git(root,'rev-parse','HEAD');
    const draft = path.join(root,'draft.txt');
    if (scenario === 'draft') writeFileSync(draft,'未保存\n');
    if (scenario !== 'unauthorized') repo.saveModelRoutingPolicy({approvedVerificationChecksByWorkspace:{[root]:['test']}});
    let writes=0, reviews=0;
    Object.assign(orchestrator,{
      executeCliWorker: async (runtime:{assistantOutput:string}, _a:AgentInfo, _t:unknown, dir:string) => {
        writes++;
        writeFileSync(path.join(dir,'api.txt'),scenario === 'oversize' ? 'new data\n'.repeat(8100) : 'ok\n');
        runtime.assistantOutput='已完成实际实现，产物在 api.txt。';return 0;
      },
      getBatchReviewModel: () => async ({prompt}:{prompt:string}) => {
        reviews++;
        return JSON.stringify({verdict:'PASS',candidateSha:JSON.parse(prompt).candidateSha,
          reasons:[{message:'已核对候选与验证结果',evidenceIds:['diff','check:test'],taskIds:['api'],criterionIds:['api:1']}]});
      },
    });
    const plan=await orchestrator.proposeExecutionPlan({sessionId,planMarkdown:'保密样本需求',proposedTasks:[task('api')],
      graphVersion:1,planningInfo:{source:'cli',stage:1,stageCount:2,elapsedMs:1,repair:false,attempts:[]},
      remainingStages:[[task('docs',['docs.txt'],['api'])]]});
    const setupMs = elapsed();
    await orchestrator.approvePlan(sessionId,{planId:plan.planId});
    await f.report();
    const firstStageMs = elapsed() - setupMs;
    const runId='run_'+plan.planId;
    const get=()=>repo.getManagedRun(runId)!;
    const cards=()=>repo.listMessagesBySession(sessionId).filter(m=>m.planPayload?.previousPlanId===plan.planId);
    const receipt=projectDelivery(get());
    const sha=get().candidateSha!;
    assert.equal(receipt.reason, reason,JSON.stringify({receipt,summary:get().summary}));
    assert.equal(receipt.execution,'returned');
    assert.ok(!JSON.stringify(receipt).includes(root) && !JSON.stringify(receipt).includes('保密样本需求'));
    assert.equal(repo.listThreadsBySession(sessionId)[0].status,'DONE');
    assert.notEqual(sha,base);
    const target=git(root,'rev-parse','HEAD');
    assert.equal(target,scenario==='normal'?sha:base);
    assert.equal(cards().length,scenario==='normal'?1:0);
    assert.equal(writes,1);
    assert.equal(reviews,['normal','draft'].includes(scenario)?1:0);
    console.log('AF01',JSON.stringify({scenario,reason,base,sha,target,writes,reviews,receipt}));
    if (scenario === 'oversize' && process.env.AF_SHADOW_DIFF !== '0') {
      assert.equal(receipt.coverage?.blocks.length,3);
      assert.ok(receipt.coverage?.blocks.every(b=>b.sha===sha && b.files?.[0]===0));
      assert.equal(receipt.coverage?.readable,false);
    }
    if (scenario === 'prepare') {
      const preview = (await orchestrator.recoveryPreviews(sessionId))[0];
      assert.ok(preview?.actions.includes('prepare'),JSON.stringify({preview,plan:receipt.preflight,summary:get().summary}));
      const request = {action:'prepare',revision:preview.revision,expectedSha:sha,idempotencyKey:'offline-test'};
      await assert.rejects(orchestrator.confirmRecovery(sessionId,runId,{...request,expectedSha:base}));
      const prepareFrom = elapsed();
      await orchestrator.confirmRecovery(sessionId,runId,request);
      await f.report(1);
      const prepareMs = elapsed() - prepareFrom;
      assert.equal(get().phase,'REVIEWED',JSON.stringify([get().summary,get().preflight]));
      assert.equal(get().review?.sha,sha);
      assert.equal(git(root,'rev-parse','HEAD'),base);
      assert.equal(existsSync(path.join(root,'node_modules')),false);
      assert.equal(existsSync(path.join(get().candidatePath!,'node_modules')),false);
      assert.deepEqual([writes,reviews],[1,1]);
      assert.equal((await orchestrator.confirmRecovery(sessionId,runId,request)).duplicate,true);
      const entries=projectDelivery(get()).usage!.rows;
      assert.deepEqual(entries.map(e=>e.role),['worker','review']);
      console.log('AF13',JSON.stringify({sha,phase:get().phase,writes,reviews,checks:get().preflight?.results}));
      // Where the time went, so a slow runner can be told from a slow step.
      console.log('AF13_MS',JSON.stringify({setup:setupMs,firstStage:firstStageMs,prepare:prepareMs,total:elapsed()}));
    }
    if (scenario !== 'draft') return;
    const check=()=>orchestrator.checkDelivery(sessionId,runId,{revision:receipt.revision,candidate:sha});
    assert.equal((await liveDelivery(get())).reason,'AWAITING_MERGE','a draft alone is not drift');
    git(root,'commit','--allow-empty','-qm','target moved');
    const drift=await liveDelivery(get());
    assert.equal(drift.reason,'TARGET_CHANGED');
    assert.equal(drift.integration,'none'); assert.equal(drift.review,'blocked');
    assert.ok(!drift.canCheck && !drift.quality && !drift.verified.length && drift.attention);
    assert.equal(get().phase,'REVIEWED','do not overwrite previous evidence');
    git(root,'reset','--soft',base);

    await assert.rejects(check,/草稿/);
    assert.equal(readFileSync(draft,'utf8'),'未保存\n');
    unlinkSync(draft);
    await assert.rejects(check,/基线/);
    git(root,'merge','--ff-only',sha);
    assert.equal((await liveDelivery(get())).reason,'AWAITING_MERGE','allow exact manual fast-forward check');
    const history=git(root,'reflog','show','--format=%H','main');
    repo.saveModelRoutingPolicy({approvedVerificationChecksByWorkspace:{[root]:[]}});
    await assert.rejects(check,/撤销/);
    repo.saveModelRoutingPolicy({approvedVerificationChecksByWorkspace:{[root]:['test']}});
    const verified = await Promise.all([check(),check()]);
    assert.deepEqual(verified.map(v=>v.duplicate).sort(),[false,true]);
    assert.equal((await check()).duplicate,true);
    assert.equal(cards().length,1);
    assert.equal(cards()[0].planPayload?.status,'PENDING');
    assert.equal(cards()[0].planPayload?.previousStageSha,sha);
    assert.equal(get().phase,'PUBLISHED');
    assert.equal(git(root,'reflog','show','--format=%H','main'),history);
    assert.deepEqual([writes,reviews],[1,1]);
  });
}

// On Windows a folder cannot be removed while a process works in it, so shutdown
// must not return while a member's delivery is still being read back.
test('shutdown returns only after a delivery read-back already under way has stopped',async t=>{
  const f=fixture(t);
  const events:string[]=[];
  let reading!:()=>void;
  const started=new Promise<void>(resolve=>{reading=resolve;});
  const collect=(f.orchestrator as unknown as {collectExecutionReceipt:(...args:unknown[])=>Promise<unknown>}).collectExecutionReceipt.bind(f.orchestrator);
  Object.assign(f.orchestrator,{
    executeCliWorker:async (rt:{assistantOutput:string},_:AgentInfo,th:{title:string},dir:string)=>{
      writeFileSync(path.join(dir,th.title+'.txt'),'done');
      rt.assistantOutput='已写入指定文件并完成核对。';
      return 0;
    },
    collectExecutionReceipt:async (...args:unknown[])=>{
      reading();
      await new Promise(r=>setTimeout(r,300));
      try { return await collect(...args); } finally { events.push('read-back stopped'); }
    },
  });
  const plan=await f.orchestrator.proposeExecutionPlan({sessionId:f.session.id,planMarkdown:'关闭时回读',proposedTasks:[task('api')]});
  await f.orchestrator.approvePlan(f.session.id,{planId:plan.planId});
  await started;
  await f.orchestrator.shutdown();
  events.push('shutdown returned');
  assert.deepEqual(events,['read-back stopped','shutdown returned']);
});

test('AF12: a named member without a writer adapter waits for a decision',async t=>{
  const {orchestrator:service,repo,session:{id}}=fixture(t);
  let calls=0;
  Object.assign(service,{
    getAgents:()=>['goose','codex','supervisor'].map(agent),
    executeCliWorker:async()=>{ calls++;return 0; },
  });
  const plan=await service.proposeExecutionPlan({sessionId:id,planMarkdown:'指定成员',proposedTasks:[{...task('api'),agentId:'codex'}]});
  await service.approvePlan(id,{planId:plan.planId,editedTasks:[{...task('api'),agentId:'goose'}]});
  for(let i=0;i<100 && !repo.listThreadsBySession(id)[0]?.latestLine?.includes('未适配');i++)
    await new Promise(r=>setTimeout(r,20));
  assert.match(repo.listThreadsBySession(id)[0].latestLine!,/等待指定成员 goose.*未适配/);
  const preview=(await service.recoveryPreviews(id))[0];
  assert.equal(calls,0);
  assert.ok(preview.actions.includes('reassign'),JSON.stringify(preview));
  assert.deepEqual(preview.suggestion?.alternatives.map(a=>a.id),['codex']);
});

import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { confirmWorkspaceCommands } from './support/confirm-commands.js';

const orders=[[1,3,6],[3,6,1],[6,1,3]];
for (const limit of orders[Number(process.env.AF_LOAD_ROTATION)] ?? orders[0]) test('AF15 scheduler · 12 independent outputs, limit '+limit,{timeout:45000},async t=>{
  const f=fixture(t);
  const {repo,root,session:{id},orchestrator}=f;
  repo.saveModelRoutingPolicy({workerConcurrency:limit});
  const members=Array.from({length:6},(_,i)=>'worker'+(i+1));
  const tasks=Array.from({length:12},(_,i)=>task('item'+i));
  const dirs=new Set<string>(), busy=new Set<string>();
  const calls:string[]=[];
  let peak=0, rss=process.memoryUsage.rss();
  const sample=setInterval(()=>{rss=Math.max(rss,process.memoryUsage.rss());},25);
  // Worktree creation is serialized per repository, so on a slow runner the first workers start
  // further apart than one short worker runs, and the overlap seen would depend on that timing.
  // The first `limit` workers therefore hold until `limit` of them run at once. A scheduler that
  // runs fewer at a time never gets there: the guard opens the gate and the test fails below.
  let waiting=0, waveTimedOut=false, open!:()=>void;
  const wave=new Promise<void>(resolve=>{open=resolve;});
  const guard=setTimeout(()=>{waveTimedOut=true;open();},15_000);
  t.after(()=>clearTimeout(guard));
  // Real child process + Git; deterministic work replaces the model, not the scheduler.
  Object.assign(orchestrator,{
    getAgents:()=>[...members,'supervisor'].map(agent),
    executeCliWorker:async (runtime:{assistantOutput:string},a:AgentInfo,th:{title:string},dir:string)=>{
      assert.ok(!busy.has(a.id)); busy.add(a.id);
      peak=Math.max(peak,busy.size);
      assert.ok(busy.size<=limit);
      dirs.add(dir); calls.push(th.title);
      try{
        if (waiting<limit) { waiting++; if (busy.size===limit) { clearTimeout(guard); open(); } await wave; }
        await promisify(execFile)(process.execPath,['-e',
          "setTimeout(()=>require('node:fs').writeFileSync(process.argv[1]+'.txt',process.argv[1]),300)",th.title],{cwd:dir,timeout:5000});
        runtime.assistantOutput='已写入指定文件并完成独立工作树检查。';
        return 0;
      } finally {busy.delete(a.id);}
    }
  });
  const plan=await orchestrator.proposeExecutionPlan({sessionId:id,planMarkdown:'并发调度试验',proposedTasks:tasks});
  const base=git(root,'rev-parse','HEAD');
  const cpu=process.cpuUsage(),start=performance.now();
  try {
    await orchestrator.approvePlan(id,{planId:plan.planId});
    await f.report();
  } finally { clearInterval(sample); }
  const elapsedMs=Math.round(performance.now()-start);
  const consumed=process.cpuUsage(cpu);
  const run=repo.getManagedRun('run_'+plan.planId)!;
  assert.equal(projectDelivery(run).completed,12,run.summary);
  assert.equal(run.calls?.length,12);
  assert.equal(dirs.size,12);
  assert.equal(new Set(calls).size,12);
  assert.equal(waveTimedOut,false,`the first ${limit} workers never ran at the same time`);
  assert.ok(peak>=Math.min(2,limit) && peak<=limit);
  assert.equal(git(root,'rev-parse','HEAD'),base);
  for(const job of tasks) assert.equal(git(root,'show',run.candidateSha+':'+job.id+'.txt'),job.id);
  console.log('AF15_SCHEDULER',JSON.stringify({limit,peak,elapsedMs,outputs:12,isolated:dirs.size,base,candidate:run.candidateSha,
    hostCpuMs:Math.round((consumed.user+consumed.system)/1000),hostPeakRssMiB:Math.round(rss/1048576)}));
});

test('AF15 scheduler · overlapping writes are serialized and downstream sees first version',async t=>{
  const f=fixture(t);
  const calls:string[]=[];
  let active=0;
  Object.assign(f.orchestrator,{executeCliWorker:async (runtime:{assistantOutput:string},_:AgentInfo,th:{title:string},dir:string)=>{
    calls.push(th.title);
    assert.equal(++active,1);
    const file=path.join(dir,'api.txt');
    if (th.title==='second') assert.equal(readFileSync(file,'utf8'),'first');
    writeFileSync(file,th.title);
    runtime.assistantOutput='已按本次范围更新文件并验证上一个输入版本。';
    active--;
    return 0;
  }});
  const plan=await f.orchestrator.proposeExecutionPlan({sessionId:f.session.id,planMarkdown:'同一文件',
    proposedTasks:[task('first',['api.txt']),task('second',['api.txt'])]});
  await f.orchestrator.approvePlan(f.session.id,{planId:plan.planId});
  await f.report();
  const snapshot=f.repo.getManagedRun('run_'+plan.planId)!;
  assert.deepEqual(calls,['first','second']);
  assert.equal(projectDelivery(snapshot).completed,2);
  assert.equal(git(f.root,'show',snapshot.candidateSha+':api.txt'),'second');
});

test('AF15 scheduler · worker exception blocks dependants but independent output survives',async t=>{
  const f=fixture(t);
  const calls:string[]=[];
  Object.assign(f.orchestrator,{executeCliWorker:async (runtime:{assistantOutput:string},_:AgentInfo,th:{title:string},dir:string)=>{
    calls.push(th.title);
    if(th.title==='api') throw new Error('controlled exit');
    writeFileSync(path.join(dir,th.title+'.txt'),'kept');
    runtime.assistantOutput='独立工作已写入，已完成检查。';
    return 0;
  }});
  const plan=await f.orchestrator.proposeExecutionPlan({sessionId:f.session.id,planMarkdown:'部分失败',
    proposedTasks:[task('api'),task('client',['client.txt'],['api']),task('docs')]});
  await f.orchestrator.approvePlan(f.session.id,{planId:plan.planId});
  await f.report();
  const run=f.repo.getManagedRun('run_'+plan.planId)!;
  assert.equal(run.phase,'BLOCKED');
  assert.deepEqual(calls.sort(),['api','docs']);
  assert.equal(run.calls?.find(c=>c.task==='api')?.status,'failed');
  assert.equal(git(f.root,'show',run.candidateSha+':docs.txt'),'kept');
  assert.equal(git(f.root,'rev-parse','HEAD'),run.originalSha);
});

// Real Git and SQLite, controlled workers. A failed file must never reach the reviewer.
for (const fault of ['missing','blank','syntax','json','stale','other'] as const) {
  test('自愈：回读拒绝 '+fault+'，同任务改好后才进入候选',async t=>{
    const f=fixture(t);
    const file=fault==='json'?'entry.json':'entry.cjs';
    if(fault==='stale') {
      writeFileSync(path.join(f.root,file),'module.exports=0;');
      git(f.root,'add',file); git(f.root,'commit','-m','old file');
    }
    const api=task('mod',[file,'note.txt']);
    let calls=0; const hints:string[]=[];
    Object.assign(f.orchestrator,{executeCliWorker:async (rt:{assistantOutput:string},_:AgentInfo,th:{reworkReason?:string},dir:string)=>{
      calls++; hints.push(th.reworkReason || '');
      rt.assistantOutput='我已经写好了所有文件，请核对本次交付。';
      if(fault!=='other'||calls>1) writeFileSync(path.join(dir,'note.txt'),'report');
      if(calls>1) writeFileSync(path.join(dir,file),fault==='json'?'{"v":1}':'module.exports=1;');
      else if(fault==='syntax') writeFileSync(path.join(dir,file),'module.exports=1;\\n');
      else if(fault==='blank') writeFileSync(path.join(dir,file),' \n');
      else if(fault==='json') writeFileSync(path.join(dir,file),'{"v":');
      else if(fault==='other') writeFileSync(path.join(dir,file),'module.exports=1;');
      return 0;
    }});
    const p=await f.orchestrator.proposeExecutionPlan({sessionId:f.session.id,planMarkdown:'交付两份文件',proposedTasks:[api]});
    await f.orchestrator.approvePlan(f.session.id,{planId:p.planId}); await f.report();
    const r=f.repo.getManagedRun('run_'+p.planId)!;
    assert.equal(calls,2);assert.deepEqual(r.attempts!.map(x=>x.receipt),['NEEDS_REWORK','PASSED']);
    assert.equal(r.attempts![0].after,undefined);assert.ok(hints[1].includes(fault==='other'?'note.txt':file));
    if(fault==='syntax')assert.match(hints[1],/entry\.cjs:1:\d+/);
    assert.equal(git(f.root,'show',r.candidateSha+':'+file),fault==='json'?'{"v":1}':'module.exports=1;');
    assert.equal(git(f.root,'status','--porcelain'),'');
  });
}

for (const recover of [true,false]) test('自愈预算：'+(recover?'第五次可成功':'连续失败六次停机'),async t=>{
  const f=fixture(t);let count=0;
  Object.assign(f.orchestrator,{executeCliWorker:async(rt:{assistantOutput:string},_:AgentInfo,th:{attempt:number},cwd:string)=>{
    assert.equal(th.attempt,++count);rt.assistantOutput='已处理这个文件，请核对实际交付。';
    if (recover && count===5) writeFileSync(path.join(cwd,'api.txt'),'ready');
    return 0;
  }});
  const p=await f.orchestrator.proposeExecutionPlan({sessionId:f.session.id,planMarkdown:'实现 API',proposedTasks:[task('api')]});
  await f.orchestrator.approvePlan(f.session.id,{planId:p.planId});const result=await f.report();
  const run=f.repo.getManagedRun('run_'+p.planId)!;
  assert.equal(count,recover?5:6);assert.equal(run.attempts!.length,count);assert.equal(run.calls!.length,count);
  assert.equal(run.attempts!.at(-1)?.receipt,recover?'PASSED':'FAILED');
  if (!recover) assert.match(result.content,/6\/6/);
  assert.equal(git(f.root,'status','--porcelain'),'');
});

test('自愈诊断：真实测试失败定位到唯一交付文件；重验新提交，不召回无关任务',async t=>{
  const f=fixture(t);const reasons:string[]=[];let docs=0;let reviews=0;
  writeFileSync(path.join(f.root,'check.cjs'),"require('./api.cjs')();");git(f.root,'commit','-am','trusted test');
  f.repo.saveModelRoutingPolicy({approvedVerificationChecksByWorkspace:{[f.root]:['test']}});
  Object.assign(f.orchestrator,{
    executeCliWorker:async(rt:{assistantOutput:string},_:AgentInfo,th:{title:string;reworkReason?:string},dir:string)=>{
      rt.assistantOutput='已经更新所需内容，实际变更见候选。';
      if(th.title==='docs') {docs++;writeFileSync(path.join(dir,'docs.txt'),'docs');}
      else {reasons.push(th.reworkReason||'');writeFileSync(path.join(dir,'api.cjs'),reasons.length===1?"module.exports=()=>{\n throw new TypeError('PRIVATE_OUTPUT');\n};":"module.exports=()=>true;");}
      return 0;
    },
    getBatchReviewModel:()=>async({prompt}:{prompt:string})=>{
      reviews++;return JSON.stringify({verdict:'PASS',candidateSha:JSON.parse(prompt).candidateSha,reasons:['api','docs'].map(id=>({message:'引用检查结果',taskIds:[id],criterionIds:[id+':1'],evidenceIds:['diff','check:test']}))});
    },
  });
  const p=await f.orchestrator.proposeExecutionPlan({sessionId:f.session.id,planMarkdown:'开发模块',proposedTasks:[task('api',['api.cjs']),task('docs')]});
  await f.orchestrator.approvePlan(f.session.id,{planId:p.planId});await f.report();
  const r=f.repo.getManagedRun('run_'+p.planId)!;
  assert.equal(reasons.length,2);assert.match(reasons[1],/api\.cjs:2/);assert.match(reasons[1],/TypeError/);assert.match(reasons[1],/test.*退出码 1/);assert.doesNotMatch(reasons[1],/PRIVATE_OUTPUT|\/Users|\/tmp/);
  assert.equal(docs,1);assert.equal(reviews,1);assert.equal(r.phase,'PUBLISHED');assert.equal(r.review?.sha,git(f.root,'rev-parse','HEAD'));
});

test('复核只接收结构化检查，不附带成员输出中的命令或本机路径',async t=>{
  const f=fixture(t);let sent='';
  f.repo.saveModelRoutingPolicy({approvedVerificationChecksByWorkspace:{[f.root]:['test']}});
  Object.assign(f.orchestrator,{
    executeCliWorker:async(rt:{assistantOutput:string},_:AgentInfo,_th:unknown,dir:string)=>{
      rt.assistantOutput='文件已生成，手工查看命令 cat /Users/person/PATH_MARKER';
      writeFileSync(path.join(dir,'api.txt'),'reviewed');return 0;
    },
    getBatchReviewModel:()=>async({prompt}:{prompt:string})=>{
      sent=prompt;return JSON.stringify({verdict:'PASS',candidateSha:JSON.parse(prompt).candidateSha,reasons:[{message:'核对实现',taskIds:['api'],criterionIds:['api:1'],evidenceIds:['diff','check:test']}]});
    },
  });
  const p=await f.orchestrator.proposeExecutionPlan({sessionId:f.session.id,planMarkdown:'实现模块',proposedTasks:[task('api')]});
  await f.orchestrator.approvePlan(f.session.id,{planId:p.planId});await f.report();
  assert.match(sent,/check:test/);assert.doesNotMatch(sent,/PATH_MARKER|\/Users\/person/);
});

test('自愈边界：直接派工进程崩溃后保留现场，不自动清理重试',async t=>{
  const f=fixture(t);let calls=0;
  Object.assign(f.orchestrator,{executeCliWorker:async(rt:any,_a:AgentInfo,_t:unknown,dir:string)=>{
    calls++;writeFileSync(path.join(dir,'api.txt'),'partial');rt.awaitingExit=true;rt.onClosed(17);return 17;
  }});
  await (f.orchestrator as any).dispatchProposedTasks(f.session.id,[task('api')],'direct');await f.report();
  assert.equal(calls,1);assert.equal(readFileSync(path.join(f.repo.listThreadsBySession(f.session.id)[0].worktreePath!,'api.txt'),'utf8'),'partial');
});

test('自愈边界：多文件返工只改问题文件，保留未变的已交付产物',async t=>{
  const f=fixture(t);let calls=0;let reviews=0;
  f.repo.saveModelRoutingPolicy({approvedVerificationChecksByWorkspace:{[f.root]:['test']}});
  Object.assign(f.orchestrator,{
    executeCliWorker:async(rt:{assistantOutput:string},_a:AgentInfo,_t:unknown,dir:string)=>{
      calls++; if(calls===1)writeFileSync(path.join(dir,'kept.txt'),'original');
      writeFileSync(path.join(dir,'api.txt'),'round '+calls);rt.assistantOutput='按本次验收要求写入文件，已检查。';return 0;
    },
    getBatchReviewModel:()=>async({prompt}:{prompt:string})=>JSON.stringify({verdict:++reviews===1?'NEEDS_REWORK':'PASS',candidateSha:JSON.parse(prompt).candidateSha,reasons:[{message:'检查 API',taskIds:['api'],criterionIds:['api:1'],evidenceIds:['diff','check:test']}]})
  });
  const p=await f.orchestrator.proposeExecutionPlan({sessionId:f.session.id,planMarkdown:'修订',proposedTasks:[task('api',['api.txt','kept.txt'])]});
  await f.orchestrator.approvePlan(f.session.id,{planId:p.planId});await f.report();assert.equal(calls,2);assert.equal(reviews,2);assert.equal(git(f.root,'show','HEAD:kept.txt'),'original');
});

test('自愈边界：不得把类型检查缺依赖当成可重写的实现问题',async()=>{
  const {repairReasons}=await import('../src/supervisor/repair.js');
  const reasons=repairReasons([{name:'typecheck',exitCode:2,sha:'abc',output:"api.ts(1,8): error TS2307: Cannot find module 'library'"}],'abc',[
    {taskId:'api',receipt:'PASSED',after:'abc',files:['api.ts']} as any],[task('api',['api.ts'])],'/work');
  assert.deepEqual(reasons,[]);
});

test('自愈定位：Windows 堆栈中的检出目录可写作短名或长名、任一分隔符和盘符大小写，其他目录不算',async()=>{
  const {checkoutPrefix}=await import('../src/supervisor/repair.js');
  const prefix=new RegExp('^'+checkoutPrefix('C:\\Users\\RUNNER~1\\Temp\\co','win32',()=>'C:\\Users\\runneradmin\\Temp\\co'));
  for (const seen of ['C:\\Users\\runneradmin\\Temp\\co\\','c:\\Users\\RUNNER~1\\Temp\\co\\','C:/Users/runneradmin/Temp/co/'])
    assert.match(seen,prefix,seen);
  for (const other of ['C:\\Users\\runneradmin\\Temp\\co2\\','D:\\Users\\runneradmin\\Temp\\co\\','C:\\Users\\runneradmin\\Temp\\co.txt'])
    assert.doesNotMatch(other,prefix,other);
  assert.match('/work/tree/',new RegExp('^'+checkoutPrefix('/work/tree','linux',p=>p)));
  assert.doesNotMatch('C:\\work\\tree\\',new RegExp('^'+checkoutPrefix('/work/tree','linux',p=>p)));
});

test('派工阶段：漏写后仍交当前阶段，已交付的复核修订才更新候选', async t=>{
  const f=fixture(t);const prompts:string[]=[];let reviews=0;
  Object.assign((f.orchestrator as any).deps,{uploadManager:{formatAttachmentsForCli:()=>''}});
  Object.assign(f.orchestrator,{buildSessionMemoryBlock:()=>''});
  f.repo.saveModelRoutingPolicy({approvedVerificationChecksByWorkspace:{[f.root]:['test']}});
  Object.assign(f.orchestrator,{
    executeCliWorker:async(rt:{assistantOutput:string},_:AgentInfo,th:any,dir:string)=>{
      const prompt=(f.orchestrator as any).buildWorkerPromptParts(th,'low','','','');prompts.push(prompt.prompt);
      rt.assistantOutput='已经核对本阶段要求并给出交付说明。';
      if(prompts.length>1) writeFileSync(path.join(dir,'api.txt'),'rev '+prompts.length);return 0;
    },
    getBatchReviewModel:()=>async({prompt}:{prompt:string})=>JSON.stringify({verdict:++reviews===1?'NEEDS_REWORK':'PASS',candidateSha:JSON.parse(prompt).candidateSha,reasons:[{message:'需要修订',taskIds:['api'],criterionIds:['api:1'],evidenceIds:['diff','check:test']}]})
  });
  const p=await f.orchestrator.proposeExecutionPlan({sessionId:f.session.id,planMarkdown:'完成最终版',proposedTasks:[task('api')]});
  await f.orchestrator.approvePlan(f.session.id,{planId:p.planId});await f.report();
  assert.equal(prompts.length,3);
  assert.match(prompts[0],/当前阶段首次交付/);assert.match(prompts[0],/先写入.*再回复/);
  assert.match(prompts[1],/本阶段补交/);assert.match(prompts[1],/api.txt 未落盘/);
  assert.doesNotMatch(prompts[1],/上次返工纠偏要求/);assert.match(prompts[2],/候选修订/);assert.match(prompts[2],/需要修订/);
});
