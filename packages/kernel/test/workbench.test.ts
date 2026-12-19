import test, { type TestContext } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { AgentInfo, CallEntry } from '@agent-office/shared';
import { initDatabase, getDatabaseSchemaVersion } from '../src/db/database.js';
import { KernelRepository } from '../src/db/repository.js';
import { ProjectWorkbench, actionSchema } from '../src/db/workbench.js';
import { snapshotBeforeWorkbench } from '../src/db/workbench-backup.js';
import { Orchestrator, type OrchestratorDeps } from '../src/supervisor/orchestrator.js';
import { WorktreeManager } from '../src/pty/worktree-manager.js';
import { lab, request, task, waitFor } from './support/delivery-lab.js';
import { confirmWorkspaceCommands } from './support/confirm-commands.js';

function fixture(t: TestContext) {
  confirmWorkspaceCommands(t);
  const root = realpathSync.native(mkdtempSync(join(tmpdir(),'af-tabs-')));
  const path = join(root,'history.db');
  const db = initDatabase(path);
  const repo = new KernelRepository(db);
  const board = new ProjectWorkbench(db,repo);
  const a = repo.createSession({},join(root,'alpha','repo'),'supervisor');
  const b = repo.createSession({},join(root,'beta','repo'),'supervisor');
  const focus = (sessionId:string) => board.change({ type:'focus', sessionId });
  t.after(() => { if (db.isOpen) db.close(); rmSync(root,{recursive:true,force:true}); });
  return { root,path,db,repo,board,a,b,focus };
}

test('v5 snapshot includes committed WAL; layout, drafts and last session survive restart without a migration',async t=>{
  const { path,db,repo,board,a,b,focus } = fixture(t);
  const a2=repo.createSession({},a.workspacePath,'supervisor');
  const message=repo.addMessage({sessionId:a.id,senderId:'user',type:'SYSTEM_EVENT',content:'history',attachments:[]});
  await snapshotBeforeWorkbench(path);
  const file=path+'.pre-1.7.0.bak';
  const bytes=readFileSync(file);
  focus(a.id); focus(a2.id); focus(b.id); focus(a.id);
  board.saveDraft(a.id,{text:'A',attachmentIds:[],revision:0});
  board.saveDraft(b.id,{text:'B',attachmentIds:[],revision:0});
  const saved=board.overview();
  assert.equal(saved.tabs.length,2); assert.equal(saved.activeSessionId,a.id);
  assert.equal(saved.projects.find(p=>p.path===a.workspacePath)?.sessions,2);
  await snapshotBeforeWorkbench(path);
  assert.deepEqual(readFileSync(file),bytes);
  db.close();
  const restored=initDatabase(path);
  const reader=new ProjectWorkbench(restored,new KernelRepository(restored));
  assert.equal(getDatabaseSchemaVersion(restored),6);
  assert.deepEqual(reader.overview(),saved);
  assert.equal(reader.draft(b.id).text,'B'); assert.equal(reader.draft(a.id).text,'A');
  restored.close();
  const rollback=initDatabase(file);
  assert.equal(getDatabaseSchemaVersion(rollback),6);
  assert.equal(new KernelRepository(rollback).getMessageById(message.id)?.content,'history');
  assert.equal(rollback.prepare("SELECT count(*) AS n FROM app_settings WHERE key LIKE 'workbench:%'").get()?.n,0);
  rollback.close();
});

test('close is non-destructive; drafts reject foreign attachments, stale writes and vanished sessions',t=>{
  const { repo,board,a,b,focus }=fixture(t);
  focus(a.id); focus(b.id);
  assert.throws(()=>board.change({type:'close',path:b.workspacePath}),/切换/);
  assert.throws(()=>focus('gone'),/不存在/);
  assert.equal(actionSchema.safeParse({type:'focus',sessionId:a.id,path:b.workspacePath}).success,false);
  repo.saveAttachment({id:'img',sessionId:a.id,kind:'image',localPath:'file',filename:'img',originalName:'img',mimeType:'image/png',size:4,url:'/img',createdAt:Date.now()});
  const patch={revision:0,text:'only A',attachmentIds:['img']};
  assert.throws(()=>board.saveDraft(b.id,patch),/附件/);
  assert.equal(board.saveDraft(a.id,patch).revision,1);
  assert.throws(()=>board.saveDraft(a.id,patch),/更新/);
  assert.deepEqual(board.change({ type:'close',path:a.workspacePath }).tabs,[b.workspacePath]);
  assert.equal(board.overview().projects.length,2);
  assert.equal(board.draft(a.id).attachments[0]?.sessionId,a.id);
  assert.equal(board.draft(b.id).text,'');
  repo.deleteSession(b.id); board.forget(b.id);
  assert.equal(board.active()?.id,a.id);
  assert.throws(()=>board.saveDraft(b.id,patch),/不存在/);
});

test('usage scoped by session + path; repeated call ids, mismatched runs, missing rates and plan cards',t=>{
  const {repo,board,a,b}=fixture(t);
  const call:CallEntry={id:'same',role:'worker',model:'test',channel:'cli',attempt:1,source:'cli',status:'completed',input:20,output:4};
  for(const [id,s] of [['r1',a],['r2',a],['r3',b],['orphan',a]] as const) {
    repo.saveManagedRun(id,{sessionId:s.id,workspace:id==='orphan'?b.workspacePath:s.workspacePath,threadIds:[],phase:'ENDED',goal:'x',
      calls:s===a?[call,{...call,input:25}]:[{...call,source:'estimated',input:17,output:undefined}]});
  }
  for(const s of [a,b]) for(const type of ['PLAN_APPROVAL_CARD','SUPERVISOR_PLAN'] as const) {
    repo.addMessage({sessionId:s.id,senderId:'supervisor',type,attachments:[],content:'unique-body-must-not-leak',planPayload:{
      planId:'plan',status:'PENDING',planMarkdown:'unique-body-must-not-leak',proposedTasks:[task('test')],revisionCount:0,feedbackHistory:[]}});
  }
  const projects=board.overview().projects;
  const left=projects.find(p=>p.path===a.workspacePath)!;
  const right=projects.find(p=>p.path===b.workspacePath)!;
  assert.equal(left.usage.input,50); assert.equal(left.usage.calls,2); assert.equal(left.usage.unpriced,2);
  assert.deepEqual(left.usage.amounts,{}); assert.equal(right.usage.input,17);
  assert.equal(right.usage.estimated,1); assert.equal(right.usage.missing,1);
  assert.equal(left.approvals.length,1); assert.equal(right.approvals[0].sessionId,b.id);
  assert.doesNotMatch(JSON.stringify(projects),/unique-body-must-not-leak/);
});

for (const count of [2,8]) test(count+' same-name Git projects share two workers; switch, close, review and restart never cross sessions',async t=>{
  const { root,path,db,repo,board,a,b,focus }=fixture(t);
  const projects=[a,b,...Array.from({length:count-2},(_,i)=>repo.createSession({},join(root,'queued-'+i,'repo'),'supervisor'))];
  const previous={HOME:process.env.HOME,USERPROFILE:process.env.USERPROFILE,TMPDIR:process.env.TMPDIR,TEMP:process.env.TEMP,TMP:process.env.TMP};
  process.env.HOME=process.env.USERPROFILE=process.env.TMPDIR=process.env.TEMP=process.env.TMP=root;
  const git=(cwd:string,...args:string[])=>execFileSync('git',args,{cwd,encoding:'utf8',stdio:['ignore','pipe','pipe']}).trim();
  for(const s of projects) {
    const cwd=s.workspacePath;
    mkdirSync(cwd,{recursive:true}); git(cwd,'init','-qb','main'); git(cwd,'config','core.autocrlf','false'); git(cwd,'config','core.eol','lf');
    git(cwd,'config','user.name','Selftest'); git(cwd,'config','user.email','test@example.invalid');
    writeFileSync(join(cwd,'owner'),s.id);
    writeFileSync(join(cwd,'package.json'),JSON.stringify({name:'test',scripts:{test:'node check.cjs'}}));
    writeFileSync(join(cwd,'check.cjs'),"const fs=require('fs');require('node:assert').equal(fs.readFileSync('out.txt','utf8'),fs.readFileSync('owner','utf8'))");
    git(cwd,'add','.'); git(cwd,'commit','-qm','base');
  }
  repo.saveModelRoutingPolicy({approvedVerificationChecksByWorkspace:Object.fromEntries(projects.map(s=>[s.workspacePath,['test']]))});
  let release!:()=>void;
  const barrier=new Promise<void>(resolve=>{release=resolve;});
  const started:string[]=[];
  const busy=new Set<string>();
  let peak=0;
  const service=new Orchestrator({repo,worktreeManager:new WorktreeManager(),scanner:{setAgentRuntimeOverlay(){}},
    broadcast(){},getSupervisorMcpConfigPath:()=>undefined} as unknown as OrchestratorDeps);
  let stopped=false;
  t.after(async()=>{release(); if (!stopped) await service.shutdown();
    for(const [k,v] of Object.entries(previous)) if(v===undefined) delete process.env[k]; else process.env[k]=v;});
  Object.assign(service,{
    getAgents:()=>['supervisor','worker1','worker2'].map((id):AgentInfo=>({id,name:id,displayName:id,installed:true,
      isSupervisor:id==='supervisor',kind:'cli',status:'IDLE',progress:0,modelId:'test-free',executablePath:'/unit-test-cli'})),
    broadcastAgentsUpdated(){},listPrerequisiteSkills:()=>[],
    async executeCliWorker(runtime:{sessionId:string;assistantOutput:string},_agent:AgentInfo,_thread:unknown,cwd:string){
      assert.ok(!busy.has(_agent.id)); busy.add(_agent.id); peak=Math.max(peak,busy.size);
      started.push(runtime.sessionId); await barrier;
      busy.delete(_agent.id);
      assert.equal(readFileSync(join(cwd,'owner'),'utf8'),runtime.sessionId);
      writeFileSync(join(cwd,'out.txt'),runtime.sessionId); runtime.assistantOutput='已写入本项目文件，等待验收。'; return 0;
    },
    getBatchReviewModel:()=>async({prompt}:{prompt:string})=>JSON.stringify({verdict:'PASS',candidateSha:JSON.parse(prompt).candidateSha,
      reasons:[{message:'按项目文件内容与测试核验',evidenceIds:['diff','check:test'],taskIds:['out'],criterionIds:['out:1']}]}),
  });
  for (const s of projects) focus(s.id);
  const propose=(sessionId:string)=>service.proposeExecutionPlan({sessionId,planMarkdown:'同名文件隔离',graphVersion:1,
    proposedTasks:[task('out')],planningInfo:{source:'cli',stage:1,stageCount:1,elapsedMs:1,repair:false,attempts:[]}});
  const plans=await Promise.all(projects.map(s=>propose(s.id)));
  assert.equal(board.overview().projects.flatMap(p=>p.approvals).length,count);
  await Promise.all(projects.map((s,i)=>service.approvePlan(s.id,{planId:plans[i].planId})));
  await waitFor(()=>started.length>=2,'both workers behind barrier');
  assert.equal(started.length,2);
  assert.equal(new Set(started).size,2);
  focus(a.id); board.change({type:'close',path:b.workspacePath});
  for(const card of board.overview().projects) {assert.equal(card.activeRuns,1); assert.equal(card.approvals.length,0);}
  release();
  await waitFor(()=>projects.every(s=>repo.listMessagesBySession(s.id).some(m=>m.type==='EXECUTION_FEEDBACK')),'all deliveries');
  for(const s of projects) {
    const run=repo.listManagedRuns(s.id)[0];
    assert.equal(run.phase,'PUBLISHED',run.summary);
    assert.equal(readFileSync(join(s.workspacePath,'out.txt'),'utf8'),s.id);
    assert.equal(repo.listThreadsBySession(s.id).length,1);
    assert.ok(repo.listThreadsBySession(s.id).every(th=>run.threadIds.includes(th.id)));
    assert.equal(board.overview().projects.find(p=>p.path===s.workspacePath)?.returned,1);
  }
  await propose(b.id);
  const before=board.overview();
  await service.shutdown(); stopped=true; db.close();
  const fresh=initDatabase(path);
  const reloaded=new KernelRepository(fresh); reloaded.recoverManagedRuns();
  assert.deepEqual(new ProjectWorkbench(fresh,reloaded).overview(),before);
  assert.equal(before.projects.find(p=>p.path===b.workspacePath)?.approvals.length,1);
  assert.deepEqual([...started].sort(),projects.map(s=>s.id).sort());
  assert.equal(peak,2); assert.equal(busy.size,0);
  assert.equal(before.projects.length,count);
  fresh.close();
  console.log('AF_PARALLEL '+JSON.stringify({projects:count,peak,queued:count-peak,published:started.length,reopened:true}));
});

test('stop a session does not discard the status of another resident worker',async t=>{
  const {repo,a,b}=fixture(t);
  const active=new Set(['workerB']);
  const service=new Orchestrator({repo,scanner:{clearAllRuntimeOverlays(){active.clear();}},broadcast(){}} as unknown as OrchestratorDeps);
  Object.assign(service,{broadcastAgentsUpdated(){}});
  await service.stopAll(a.id);
  assert.ok(active.has('workerB'));
  assert.equal(repo.listMessagesBySession(b.id).length,0);
  await service.shutdown();
});

test('resumed, reviewed candidate is actionable from a background project without implicitly merging',async t=>{
  const f=lab(t);
  writeFileSync(join(f.dir,'package.json'),JSON.stringify({name:'test',scripts:{test:'node --version'}}));
  const baseline=await f.begin([task('api'),task('docs',['docs.txt'],['api'])],true);
  await waitFor(()=>f.repo.listThreadsBySession(f.session).find(row=>row.latestLine?.includes('等待指定成员')),'等待成员');
  await f.restart();
  await f.confirm({...request(await f.preview(),'reassign'),taskId:'docs',agentId:'worker2'});
  await f.confirm(request(await f.preview(),'resume'));
  await f.feedback();
  const other=f.repo.createSession({},join(f.root,'other'),'supervisor');
  const board=new ProjectWorkbench(f.database,f.repo);
  const result=board.change({type:'focus',sessionId:other.id});
  assert.deepEqual(result.projects.flatMap(p=>p.merges),[{sessionId:f.session,runId:f.snapshot().runId,candidate:f.snapshot().candidateSha}]);
  assert.equal(result.activeSessionId,other.id); assert.equal(f.git('rev-parse','HEAD'),baseline);
  await f.restart();
  assert.deepEqual(new ProjectWorkbench(f.database,f.repo).overview(),result);
});

test('initial selection stays fixed when a background project updates before the first switch',t=>{
  const {repo,board,a,b}=fixture(t);
  board.initialize();
  const first=board.active()!;
  const other=first.id===a.id?b:a;
  repo.createSession({},other.workspacePath,'supervisor');
  board.initialize();
  assert.equal(board.active()?.id,first.id);
  assert.deepEqual(board.change({type:'focus',sessionId:other.id}).tabs,[first.workspacePath,other.workspacePath]);
});

test('an unusable backup path stops startup without changing existing rows',async t=>{
  const {path,repo,db}=fixture(t);
  const sessions=repo.listSessions();
  mkdirSync(path+'.pre-1.7.0.bak');
  await assert.rejects(snapshotBeforeWorkbench(path),/副本路径异常/);
  assert.deepEqual(repo.listSessions(),sessions);
  assert.equal(getDatabaseSchemaVersion(db),6);
});
