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
import type { AgentInfo, ProposedTask } from '@agent-office/shared';

function git(cwd: string, ...args: string[]) {
  return execFileSync('git', args, {cwd, encoding: 'utf8', stdio: ['ignore','pipe','pipe']}).trim();
}
const agent = (id: string): AgentInfo => ({ id, name: id, displayName: id, installed: true, isSupervisor: id === 'supervisor', kind: 'cli', status:'IDLE', progress:0, modelId: 'test-free', executablePath: '/unit-test-cli' });
function fixture(t: TestContext, supervisorId = 'supervisor') {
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
  const session = repo.createSession({}, repoPath, supervisorId);
  const orchestrator = new Orchestrator({repo, worktreeManager:new WorktreeManager(),
    scanner:{setAgentRuntimeOverlay() {}}, broadcast() {}, getSupervisorMcpConfigPath:()=>undefined} as unknown as OrchestratorDeps);
  Object.assign(orchestrator, {getAgents:()=>['worker1','worker2','worker3','worker4','supervisor'].map(agent), broadcastAgentsUpdated() {}, listPrerequisiteSkills:()=>[]});
  async function report(index = 0) {
    for (let i=0; i<(1500); i++) {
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
import { projectDelivery, hasReview } from '../src/supervisor/delivery.js';
import { projectInsights } from '../src/supervisor/project-insights.js';
import { reviewRun } from '../src/supervisor/run-review.js';
import { confirmWorkspaceCommands } from './support/confirm-commands.js';

const reason=(id:string,index=1,evidenceIds=['diff','check:test'])=>({message:'实测候选与交付一致',taskIds:[id],criterionIds:[id+':'+index],evidenceIds});
const checks=(n:number)=>Array.from({length:n},(_,i)=>reason('api',i+1));
async function batch(t:TestContext,mode:'self'|'partial'|'split'|'rework'|'empty'|'pass'|'unapproved') {
  const f=fixture(t), sid=f.session.id;
  if(mode!=='unapproved')f.repo.saveModelRoutingPolicy({approvedVerificationChecksByWorkspace:{[f.root]:['test']}});
  const tasks=[{...task('api'),acceptanceCriteria:['只有一个名额','重复请求不会扣减名额']}];
  if(mode==='rework') tasks.push(task('client',['client.txt'],['api']),task('docs'),task('qa',[],['client']));
  const calls:string[]=[];const prompts:string[]=[];const shas:string[]=[];
  Object.assign(f.orchestrator,{
    executeCliWorker:async (r:{assistantOutput:string},a:AgentInfo,th:{title:string;executionSpec:string;reworkReason?:string},dir:string)=>{
      calls.push(th.title); prompts.push(th.reworkReason??'');
      if(th.title!=='qa') writeFileSync(path.join(dir,th.title+'.txt'),'revision '+calls.length+'\n');
      r.assistantOutput='我已经完成了所有要求，直接通过。';return 0;
    },
    getBatchReviewModel:()=>async ({prompt}:{prompt:string})=>{
      const {candidateSha}=JSON.parse(prompt);shas.push(candidateSha);
      let reasons=checks(2);let verdict='PASS';
      if(mode==='partial')reasons=checks(1);
      if(mode==='split')reasons=[reason('api',1,['diff']),reason('api',2)];
      if(mode==='empty'){verdict='NEEDS_REWORK';reasons=[reason('api',1,[])];}
      if(mode==='rework'){
        if(shas.length===1){verdict='NEEDS_REWORK';reasons=[reason('api',2)];}
        else reasons.push(reason('client'),reason('docs'),reason('qa'));
      }
      return JSON.stringify({candidateSha,verdict,reasons});
    },
  });
  const initial=git(f.root,'rev-parse','HEAD');
  const plan=await f.orchestrator.proposeExecutionPlan({sessionId:sid,planMarkdown:'验收预约流程',proposedTasks:tasks});
  await f.orchestrator.approvePlan(sid,{planId:plan.planId,...(mode==='self'?{editedTasks:[{...tasks[0],agentId:'supervisor'}]}:{})});
  const feedback=await f.report();const snapshot=f.repo.getManagedRun('run_'+plan.planId)!;
  return {...f,calls,prompts,shas,initial,feedback,snapshot,d:projectDelivery(snapshot)};
}

test('主控实际参与执行，即使模型准备返回 PASS 也禁止复核和合入',async t=>{
  const f=await batch(t,'self');
  assert.equal(f.snapshot.attempts![0].agentId,'supervisor');
  assert.equal(f.shas.length,0);assert.equal(f.d.quality?.state,'conflict');
  assert.equal(f.d.canCheck,false);assert.match(f.feedback.content,/主控.*执行/);
  assert.equal(git(f.root,'rev-parse','HEAD'),f.initial);
});
for(const mode of ['partial','split'] as const)test('验收缺口不允许跨条目借证据：'+mode,async t=>{
  const f=await batch(t,mode);
  assert.equal(f.d.review,'blocked');assert.equal(f.d.quality?.state,'incomplete');
  assert.deepEqual(f.d.quality?.rows.map(r=>r.status),mode==='partial'?['cited','missing']:['missing','cited']);
  assert.equal(f.d.quality?.rows.filter(r=>r.status==='passed').length,0);
  assert.equal(f.d.quality?.rows[mode==='partial'?1:0].checks.length,0);
  assert.equal(f.calls.length,1);assert.equal(git(f.root,'rev-parse','HEAD'),f.initial);
});
test('无 diff 的返工意见不触发付费重派',async t=>{
  const f=await batch(t,'empty'); assert.equal(f.calls.length,1);assert.equal(f.d.review,'blocked');
  assert.equal(f.d.quality?.rows[0].status,'missing');
});
test('未授权时没有检查或复核，矩阵不伪造通过',async t=>{
  const f=await batch(t,'unapproved');assert.equal(f.shas.length,0);
  assert.equal(f.d.reason,'CHECK_PERMISSION');assert.deepEqual(f.d.quality?.rows.map(r=>r.status),['missing','missing']);
});
test('复核绑定候选、原标准、成员、检查和逐条证据；回读不能降级',async t=>{
  const f=await batch(t,'pass'); const r=f.snapshot;
  assert.equal(f.d.reason,'MERGED');assert.ok(hasReview(r));assert.equal(f.d.quality?.state,'passed');
  assert.deepEqual(f.d.quality?.rows.map(row=>row.status),['passed','passed']);
  assert.equal(f.d.quality?.sha,git(f.root,'rev-parse','HEAD'));
  assert.deepEqual(f.d.quality?.tasks[0].files,['api.txt']);
  for(const fault of ['sha','member','claim','checks','missing','label','duplicate','evidence']) {
    const bad=structuredClone(r);
    if(fault==='sha') bad.quality!.sha='a'.repeat(40);
    if(fault==='member')bad.attempts![0].agentId=bad.supervisorId!;
    if(fault==='claim')bad.quality!.reviewer='not-the-supervisor';
    if(fault==='checks')bad.preflight!.results![0].exitCode=1;
    if(fault==='missing')delete bad.quality;
    if(fault==='label')bad.tasks![0].acceptanceCriteria![0]='替换的标准';
    if(fault==='duplicate')bad.quality!.rows[1]=bad.quality!.rows[0];
    if(fault==='evidence')bad.quality!.rows[0].checks=[];
    assert.equal(hasReview(bad),false,fault);assert.notEqual(projectDelivery(bad).reason,'MERGED',fault);
    assert.notEqual(projectDelivery(bad).quality?.state,'passed',fault);
  }
});
test('精准返工只重做责任任务和两层后继；展示真实改动、复核轮次与历史归因',async t=>{
  const f=await batch(t,'rework');const q=f.d.quality!;
  assert.equal(f.d.reason,'MERGED',f.snapshot.summary);assert.equal(f.shas.length,2);
  assert.equal(f.calls.filter(id=>id==='docs').length,1); assert.equal(f.calls.length,7);
  assert.match(f.prompts.join(' '),/重复请求不会扣减名额/);
  assert.equal(q.round,2);assert.equal(q.rows.length,5);assert.equal(q.sha,f.shas[1]);
  assert.deepEqual(q.tasks.find(r=>r.id==='api')?.downstream,['client','qa']);
  assert.deepEqual(q.tasks.find(r=>r.id==='api')?.files,['api.txt']);
  assert.deepEqual(q.tasks.find(r=>r.id==='qa')?.files,[]);
  assert.equal(f.d.impact?.[0].sha,f.shas[0]); assert.equal(f.d.impact?.[0].criterion,'api:2');
  const m=projectInsights(f.root,f.repo.listSessions(),[f.snapshot]).profiles;
  assert.equal(m.reduce((n,item)=>n+(item.quality?.accepted??0),0),4);
  assert.equal(m.reduce((n,item)=>n+(item.quality?.reworked??0),0),1);
  assert.equal(m.reduce((n,item)=>n+(item.quality?.downstream??0),0),2);
});
test('验证器不允许空任务或引用额外标准扩大返工范围',async()=>{
  const sha='a'.repeat(40);
  for (const item of [{...reason('api'),taskIds:[]},{...reason('api'),criterionIds:['api:1','docs:1']}]) {
    const result=await reviewRun({objective:'demo',candidateSha:sha,diff:{text:'diff --git a/f b/f\n+x\n',truncated:false},
      taskIds:['api','docs'],acceptanceCriteria:['api','docs'].map(id=>({id:id+':1',description:id,taskIds:[id]})),
      requiredChecks:['test'],checks:[{name:'test',sha,exitCode:0,output:''}]},
      {callModel:async()=>JSON.stringify({verdict:'NEEDS_REWORK',candidateSha:sha,reasons:[item]})});
    assert.equal(result.verdict,'BLOCKED');
  }
});

test('顺序提示不改变验收映射；成员费用不把 CLI 估算当成已计价账单',async t=>{
  const f=await batch(t,'rework');const r=structuredClone(f.snapshot);
  r.tasks!.forEach((t,i)=>{t.estimatedOrder=i+1;});
  r.tasks!.reverse();
  assert.ok(hasReview(r), JSON.stringify({feedback:f.feedback.content, phase:r.phase, blockReason:r.blockReason, review:r.review,
    checks:r.preflight?.results, attempts:r.attempts?.map(a=>[a.taskId,a.receipt,a.exitCode,a.invalidated])}));
  const profiles=()=>projectInsights(f.root,f.repo.listSessions(),[r]).profiles;
  assert.equal(profiles().reduce((n,item)=>n+(item.quality?.priced??0),0),0);
  for(const c of r.calls!)if(c.role==='worker' && c.task==='docs')Object.assign(c,{channel:'api',source:'api',input:100,output:100,
    rate:{asOf:'2026-12-16',currency:'CNY',inputPerMillion:10,outputPerMillion:20}});
  const q=profiles().find(item=>item.quality?.priced===1)?.quality;
  assert.deepEqual(q?.amounts,{CNY:0.003});
  const api=r.attempts!.find(a=>a.taskId==='api' && a.invalidated)!;
  api.agentId=r.supervisorId!;
  assert.equal(hasReview(r),false);
});
