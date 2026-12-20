// 只对临时 Git 项目和内存库运行；不探测机器上的成员，不调用外部模型 CLI。
import { resolve, join } from 'node:path';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { createInterface } from 'node:readline';
import { startKernelServer } from '../packages/kernel/src/server.ts';
import { CliScanner } from '../packages/kernel/src/scanner/cli-scanner.ts';
import { homedir } from 'node:os';

const [, , port, scenario] = process.argv;
if (!/^af-browser-/.test(homedir().split(/[\\/]/).at(-1)!) || !port) throw new Error('仅供隔离的浏览器测试调用');
if (process.env.AF_FIXTURE_KERNEL !== 'ts') {
  const { runRustFixture } = await import(new URL('./delivery-fixture-rust.mts', import.meta.url).href);
  await runRustFixture(port, scenario);
  process.exit(0);
}
const workspace = join(homedir(),'last-seat');
mkdirSync(workspace, { recursive: true });
// 有线程的场景，线程都挂在“已装好”的成员身上：3D 办公室只让已装好的成员入座、显示名牌；
// 挂在未安装成员上的线程只会显示为不在场，桌面核对就找不到名牌。只改目录里的安装标记，不启动任何 CLI。
// EMPTY / INSIGHTS 没有线程，保持“没有成员”；QUALITY / QUALITY_PASS / RELAY 自带成员（见下方 getAgents）。
const installed=['claude','codex','gemini'];
if(!['EMPTY','INSIGHTS','QUALITY','QUALITY_PASS','RELAY','HISTORY','RC','WORKBENCH_RESTART','PLUGINS'].includes(scenario)){
  const cached=CliScanner.prototype.getCachedCliStore;
  CliScanner.prototype.getCachedCliStore=function(){return cached.call(this).map(tool=>
    installed.includes(tool.id)?{...tool,installed:true,executablePath:'/fixture-only/'+tool.id}:tool);};
}
CliScanner.prototype.scanCliTools = async function(){ return this.getCachedCliStore(); };
// STATES（scripts/ui-screenshots.py 的 office3d-states）：再多装几位，好让每种状态都有人。
// CROWD（scripts/verify-office3d-perf.mjs 的人数变化检查）：内置目录里前 N 个工具算已装好，N 在每次扫描时
// 从 <home>/crowd-size 读（没有这个文件就是 20），测试改了文件再 POST /api/agents/scan，页面不重开就换人数。
// 两者都只改安装标记，不启动任何 CLI。
if(scenario==='STATES'){
  const more=['qwen','kimi','cursor','copilot'];
  const base=CliScanner.prototype.getCachedCliStore;
  CliScanner.prototype.getCachedCliStore=function(){return base.call(this).map(tool=>
    more.includes(tool.id)?{...tool,installed:true,executablePath:'/fixture-only/'+tool.id}:tool);};
}
if(scenario==='CROWD'){
  let size=20;
  const base=CliScanner.prototype.getCachedCliStore;
  CliScanner.prototype.getCachedCliStore=function(){return base.call(this).map((tool,i)=>i<size
    ?{...tool,installed:true,executablePath:'/fixture-only/'+tool.id}:{...tool,installed:false,executablePath:undefined});};
  CliScanner.prototype.scanCliTools=async function(){
    let text='20';
    try{text=readFileSync(join(homedir(),'crowd-size'),'utf8');}catch{/* no file: the default */}
    const n=Number(text.trim());
    size=Number.isInteger(n)&&n>=0?n:20;
    return this.getCachedCliStore();
  };
}
const dbPath = (scenario === 'WORKBENCH' || scenario === 'WORKBENCH_RESTART') ? join(homedir(), 'lab.db') : ':memory:';
const kernel = await startKernelServer({hostname:'127.0.0.1',port:Number(port),dbPath,
  workspacePath:workspace,uiDistDir:resolve('packages/ui/dist')});
process.on('SIGTERM',async()=>{await kernel.close();process.exit(0);});
const { repo } = kernel;
const session = repo.listSessions()[0];
if(scenario==='INSIGHTS' || scenario==='ADVICE' || scenario==='TEAM'){
  const input='a'.repeat(40), after='b'.repeat(40);
  for(let i=0;i<6;i++){
    const team=i%2===1, start=100000*i+1;
    const tasks=(['implement','docs'] as const).map((role,j)=>({role,id:role,agentId:team&&j?'gemini':'codex',
      title:'DO_NOT_EXPORT',executionSpec:'private-spec',targetFiles:[]}));
    const attempts=tasks.map(({id,agentId},j)=>({id,taskId:id,threadId:id,agentId,input,after,path:workspace,
      branch:'private-branch',dependencies:{},startedAt:start+(team?0:j*30000),exitedAt:start+(team?40000:30000+j*30000),
      exitCode:0,receipt:'PASSED'}));
    if(i===2)attempts.unshift({...attempts[0],id:'old',startedAt:start-10000,exitedAt:start-1,receipt:'NEEDS_REWORK'});
    // 每条记录一个不同的毫秒：列表按 updated_at 倒序，同一毫秒才退回按 key 排，
    // 否则哪条排第一取决于这几次写入是否跨过毫秒边界，回执和待办条每次截图都可能不同。
    for(const t=Date.now();Date.now()<=t;);
    repo.saveManagedRun('private-'+i,{sessionId:session.id,workspace,workspaceKey:workspace,threadIds:['implement','docs'],
      goal:'private-goal',tasks,attempts,taskThreads:{implement:'implement',docs:'docs'},settled:true,
      phase:i===2?'NEEDS_REWORK':i===5?'REVIEWED':'PUBLISHED',originalSha:input,candidateSha:after,publishIntent:after,
      policy:{approvedVerificationChecksByWorkspace:{[workspace]:['test']}},
      review:{sha:after,checks:['test'],passed:i!==2,reasons:['private-note']}});
  }
}
if(scenario==='ADVICE' || scenario==='TEAM'){
  if(scenario==='TEAM'){
    repo.saveModelRoutingPolicy({approvedVerificationChecksByWorkspace:{[workspace]:['test','typecheck','build']},cliReviewByWorkspace:{[workspace]:true}});
  }
  repo.persistPlanMessage({sessionId:session.id,supervisorId:session.supervisorAgentId,supervisorName:'主控',
    plan:{planId:'preview',status:'PENDING',revisionCount:0,planMarkdown:'接口和帮助文档分别交付',
      proposedTasks:['api','docs'].map((id,i)=>({id,agentId:i?'gemini':'codex',title:i?'编写帮助文档':'实现预约接口',
      executionSpec:'按照方案交付',role:i?'docs':'implement',writeScope:[id+'.txt'],targetFiles:[id+'.txt'],dependsOn:[]}))}});
} else if (scenario === 'DESK_FAILURE') {
  repo.createThread({sessionId:session.id,agentId:'gemini',agentName:'Gemini CLI',title:'复核预约接口',latestLine:'未成功退出',
    status:'FAILED',progress:30,targetFiles:[],executionSpec:'测试场景',attachments:[],logSnapshot:'fixture-only-exit',attempt:1,maxAttempts:3});
} else if (scenario === 'REVIEWING' || scenario === 'REWORKING') {
  // 一位成员的线程停在验收或返工（只写库，不启动任何执行器）：3D 名牌、名片、键盘列表和名单要说同一个词。
  repo.createThread({sessionId:session.id,agentId:'codex',agentName:'Codex CLI',title:'检查重复预约',
    latestLine:scenario==='REVIEWING'?'正在抓取 Diff 并进行质量验收...':'按验收意见修改',status:scenario,progress:scenario==='REVIEWING'?88:20,
    targetFiles:[],executionSpec:'测试场景',attachments:[],logSnapshot:'fixture-only',attempt:scenario==='REWORKING'?2:1,maxAttempts:3});
} else if (scenario === 'QUALITY' || scenario === 'QUALITY_PASS') {
  const git=(...args:string[])=>execFileSync('git',args,{cwd:workspace,encoding:'utf8'}).trim();
  git('init','-q','-b','main');git('config','core.autocrlf','false');git('config','core.eol','lf');git('config','user.name','Fixture');git('config','user.email','demo@example.invalid');
  writeFileSync(join(workspace,'package.json'),JSON.stringify({name:'sample',scripts:{test:'test -f api.txt && test -f docs.txt'}}));
  git('add','.');git('commit','-qm','base');
  const sessionId=session.id;
  repo.saveModelRoutingPolicy({approvedVerificationChecksByWorkspace:{[workspace]:['test']},cliReviewByWorkspace:{[workspace]:true}});
  const tasks=['api','docs'].map((id,i)=>({id,agentId:'worker',title:i?'交付说明':'预约接口',role:'implement' as const,
    writeScope:[id+'.txt'],targetFiles:[id+'.txt'],dependsOn:i?['api']:[],executionSpec:'按要求交付',
    acceptanceCriteria:i?['文档包含失败示例']:['并发时只有一人成功','重复请求不再次扣减名额']}));
  const agents=['worker',session.supervisorAgentId].map(id=>({id,displayName:id,name:id,kind:'cli',installed:true,
    executablePath:'/fixture-only/'+id,isSupervisor:id===session.supervisorAgentId,status:'IDLE',progress:0,modelId:'test-free'}));
  Object.assign(kernel.orchestrator,{getAgents:()=>agents,listPrerequisiteSkills:()=>[],
    executeCliWorker:async (r:{assistantOutput:string},_a:unknown,th:{title:string},dir:string)=>{
      writeFileSync(join(dir,th.title==='预约接口'?'api.txt':'docs.txt'),'SAMPLE_ONLY');
      r.assistantOutput='已写入指定文件。';return 0;
    },
    getBatchReviewModel:()=>async({prompt}:{prompt:string})=>JSON.stringify({verdict:'PASS',candidateSha:JSON.parse(prompt).candidateSha,
      reasons:tasks.flatMap(t=>t.acceptanceCriteria.map((_,i)=>({message:'合成验收样例',taskIds:[t.id],criterionIds:[t.id+':'+(i+1)],
        evidenceIds:scenario==='QUALITY' && i===1?['diff']:['diff','check:test']})))}),
  });
  const plan=await kernel.orchestrator.proposeExecutionPlan({sessionId,planMarkdown:'核对预约交付',proposedTasks:tasks});
  const key='run_'+plan.planId;
  await kernel.orchestrator.approvePlan(sessionId,{planId:plan.planId});
  for(let i=0;i<400 && !repo.getManagedRun(key)?.settled;i++) await new Promise(r=>setTimeout(r,40));
  const run=repo.getManagedRun(key)!;
  if (run.phase!==(scenario==='QUALITY'?'BLOCKED':'PUBLISHED'))throw new Error('验收状态不符：'+run.summary);
} else if (scenario === 'RELAY') {
  const git = (...args:string[]) => execFileSync('git',args,{cwd:workspace,encoding:'utf8'}).trim();
  git('init','-q','-b','main'); git('config','core.autocrlf','false'); git('config','core.eol','lf'); git('config','user.name','Fixture'); git('config','user.email','demo@example.invalid');
  writeFileSync(join(workspace,'readme.txt'),'last seat'); git('add','.'); git('commit','-qm','base');
  // 受控的本地命令走生产 CLI 启动、退出与提示词路径；不连接外部模型服务。
  for (const id of ['worker1','worker2']) {
    const command = id==='worker1' ? [
      'case "$1" in',
      '  *"[执行单] docs "*) echo DRAFT > docs.txt; exit 17;;',
      '  *) echo checked > api.txt;;',
      'esac',
    ] : [
      'test -f api.txt && test ! -e docs.txt || exit 21',
      'case "$1" in *"[断点交接]"*"退出码 17"*"[前置交付 api]"*) ;; *) exit 22;; esac',
      'case "$1" in *DRAFT*) exit 23;; esac',
      'echo checked > docs.txt',
    ];
    writeFileSync(join(homedir(),id),['#!/bin/sh',...command,'echo 已核对交付文件并完成实际写入。',''].join('\n'),{mode:0o700});
  }
  const members = ['worker1','worker2',session.supervisorAgentId].map(id=>({id,displayName:id,name:id,
    installed:true,kind:'cli',executablePath:join(homedir(),id),isSupervisor:id===session.supervisorAgentId,
    status:'IDLE',progress:0,modelId:'test-free'}));
  Object.assign(kernel.orchestrator,{getAgents:()=>members,listPrerequisiteSkills:()=>[]});
  const tasks=['api','docs'].map((id,i)=>({id,agentId:'worker1',title:i?'编写说明':'实现预约接口',
    executionSpec:'按要求交付文件',role:'implement' as const,writeScope:[id+'.txt'],targetFiles:[id+'.txt'],
    dependsOn:i?['api']:[],acceptanceCriteria:['交付 '+id+'.txt']}));
  const plan=await kernel.orchestrator.proposeExecutionPlan({sessionId:session.id,planMarkdown:'最后一个名额 · 预约接口与说明',proposedTasks:tasks});
  await kernel.orchestrator.approvePlan(session.id,{planId:plan.planId});
  for(let i=0;i<300 && !repo.getManagedRun('run_'+plan.planId)?.settled;i++) await new Promise(r=>setTimeout(r,40));
  if (repo.getManagedRun('run_'+plan.planId)?.phase!=='INTERRUPTED') throw new Error('未进入断点');
} else if (scenario === 'CROWD') {
  // 会话里什么都没有：办公室里的人就是装好的那些工具（见上面的 CROWD）。
} else if (scenario === 'STATES') {
  // 3D 办公室画的每种状态各一人（只写库）：在做、验收中、返工中、排队等同事、出错等你处理、做完歇着、
  // 没装的成员（不在场）；claude 没有线程，歇着。“断开”是截图脚本停掉内核之后再拍的那一张。
  const thread=(agentId:string,agentName:string,title:string,status:'RUNNING'|'PENDING'|'FAILED'|'REVIEWING'|'REWORKING'|'DONE',
    progress:number,latestLine:string,attempt=1)=>repo.createThread({sessionId:session.id,agentId,agentName,title,latestLine,status,
    progress,targetFiles:[],executionSpec:'截图场景',attachments:[],logSnapshot:'fixture-only',attempt,maxAttempts:3});
  thread('codex','Codex CLI','实现预约接口','RUNNING',40,'正在写并发锁');
  thread('gemini','Gemini CLI','编写帮助文档','PENDING',0,'排队中');
  thread('qwen','Qwen Code','复核预约接口','FAILED',30,'未成功退出');
  thread('kimi','Kimi Code CLI','检查重复预约','REVIEWING',88,'正在抓取 Diff 并进行质量验收...');
  thread('cursor','Cursor CLI','同步按钮状态','REWORKING',20,'按验收意见修改',2);
  thread('copilot','GitHub Copilot CLI','整理登录页','DONE',100,'已回传');
  thread('opencode','OpenCode','补充接口测试','DONE',100,'已回传');
} else if (scenario === 'HISTORY') {
  repo.persistPlanMessage({sessionId:session.id, supervisorId:session.supervisorAgentId, supervisorName:'主控',
    plan:{planId:'pending-old', status:'PENDING', revisionCount:0, planMarkdown:'待确认的早期任务', proposedTasks:[]}});
  for(let i=1;i<=5000;i++) repo.addMessage({sessionId:session.id,type:'USER_TEXT',senderId:'user',senderName:'我',content:'HISTORY-'+i,attachments:[]});
} else if (scenario === 'RC' || scenario === 'WORKBENCH_RESTART' || scenario === 'PLUGINS') {
  // Empty session (or reopened lab.db) with optional stdin control channel below.
} else if (scenario !== 'EMPTY' && scenario !== 'INSIGHTS') {
  const effectiveScenario = scenario === 'WORKBENCH' ? 'AWAITING_MERGE' : scenario;
  const git = (...args:string[])=>execFileSync('git',args,{cwd:workspace,encoding:'utf8'}).trim();
  git('init','-q','-b','main');
  git('config','core.autocrlf','false');
  git('config','core.eol','lf');
  git('config','user.name','Fixture');
  git('config','user.email','demo@example.invalid');
  writeFileSync(join(workspace,'readme.txt'),'last seat');
  git('add','.');git('commit','-qm','base');
  const baseline = git('rev-parse','HEAD');
  const goal='避免最后一个名额被重复预约';
  const planId='plan_demo',runId='run_'+planId;
  const passed=['MERGED','AWAITING_MERGE'].includes(effectiveScenario);
  if(effectiveScenario!=='CHECK_PERMISSION') repo.saveModelRoutingPolicy({approvedVerificationChecksByWorkspace:{[workspace]:['test']}});
  const user=repo.addMessage({sessionId:session.id,type:'USER_TEXT',senderId:'user',senderName:'我',content:goal,attachments:[]});
  const task={id:'api',title:'检查重复预约',executionSpec:'处理并发写入',agentId:'codex',targetFiles:['api.txt'],
    writeScope:['api.txt'],role:'implement' as const,acceptanceCriteria:['仅一个请求可成功'],dependsOn:[]};
  repo.persistPlanMessage({sessionId:session.id,supervisorId:session.supervisorAgentId,supervisorName:'主控',
    plan:{planId,runId,status:'APPROVED',planMarkdown:'最后一席 · 验收并发预约',originalGoal:goal,originMessageId:user.id,
      revisionCount:0,proposedTasks:[task],graphVersion:1,remainingStages:[[{...task,id:'ui',title:'同步按钮状态'}]],
      planningInfo:{source:'cli',stage:1,stageCount:2,elapsedMs:1,repair:false,attempts:[]}}});
  const branch='agentoffice/run-demo';
  git('switch','-q','-c',branch);
  writeFileSync(join(workspace,'api.txt'),'ok');git('add','.');git('commit','-qm','candidate');
  const sha=git('rev-parse','HEAD');
  git('switch','-q','main');
  if(effectiveScenario==='MERGED')git('merge','--ff-only',sha);
  if(effectiveScenario==='AWAITING_MERGE')writeFileSync(join(workspace,'notes.txt'),'draft');
  const th=repo.createThread({sessionId:session.id,agentId:'codex',agentName:'Codex CLI',title:task.title,latestLine:'已回传',
    status:'DONE',progress:100,targetFiles:task.targetFiles,executionSpec:task.executionSpec,attachments:[],
    logSnapshot:'DO_NOT_EXPORT',attempt:1,maxAttempts:3,receipt:{status:'PASSED',durationMs:1,filesChanged:1,
      additions:1,deletions:0,summary:'已回传',files:[],verifiedAt:100}});
  const extra = effectiveScenario==='INCOMPLETE_DIFF' ? ([['前端','codex','Codex CLI'],['文档','gemini','Gemini CLI']] as const).map(([name,agentId,agentName])=>repo.createThread({
    sessionId:session.id,agentId,agentName,title:name+'交付',latestLine:'已回传',status:'DONE',
    progress:100,targetFiles:[],executionSpec:'模拟展示',attachments:[],logSnapshot:'',attempt:1,maxAttempts:3,
  })) : [];
  repo.saveManagedRun(runId,{...repo.getManagedRun(runId)!,phase:passed?(effectiveScenario==='MERGED'?'PUBLISHED':'REVIEWED'):'BLOCKED',
    ...(effectiveScenario==='INCOMPLETE_DIFF' ? {
      impact:[{sha:baseline,criterion:'api:1',label:'并发预约仅一次成功',direct:['api'],downstream:['ui'],threads:[th.id,extra[1].id]}],
      coverage:{sha,files:[{name:'src/booking.ts',bytes:70000,binary:false,removed:false}],
        bytes:70100, inventoryComplete:true,readable:false,expected:3,blocks:[],constraints:['api → ui']},
    } : {}),
    calls:[{id:'first',role:'worker',task:'api',attempt:1,channel:'cli',source:'cli',model:'demo-cli-v1',input:1500,output:350,status:'completed'},
      {id:'review1',role:'review',attempt:1,channel:'api',source:'api',model:'demo-api-v1',input:2000,output:100,status:'failed',
        rate:{asOf:'2025-01-01',currency:'USD',inputPerMillion:1,outputPerMillion:2}}],
    preflight:{sha,manager:'npm',scripts:['test'],locks:['package-lock.json'],eligible:false,note:'演示项目'},
    threadIds:[th.id,...extra.map(t=>t.id)],taskThreads:{api:th.id},candidateBranch:branch,candidateSha:sha,settled:true,
    attempts:[{id:'first',taskId:'api',threadId:th.id,agentId:'codex',input:baseline,before:baseline,after:sha,
      dependencies:{},path:workspace,branch,startedAt:1,exitedAt:2,exitCode:0,receipt:'PASSED'}],
    ...(passed?{publishIntent:sha,review:{sha,checks:['test'],passed:true,reasons:['已核对']}}:{blockReason:effectiveScenario})});
  if(scenario==='WORKBENCH'){
    const second = join(homedir(),'并行验证·长项目目录','last-seat');
    mkdirSync(second,{recursive:true});
    const other = repo.createSession({title:'说明评审'},second,'supervisor');
    repo.addMessage({sessionId:other.id,type:'PLAN_APPROVAL_CARD',senderId:'supervisor',attachments:[],content:'验证二号方案',
      planPayload:{status:'PENDING',planId:'plan_beta',planMarkdown:'仅二号确认',proposedTasks:[],revisionCount:0,feedbackHistory:[]}});
    await new Promise(resolve=>setTimeout(resolve,5));
    repo.updateSession(session.id,{title:'接口验收'});
  }
}
if(scenario==='HISTORY' || scenario==='RC'){
  const rl=createInterface({input:process.stdin,crlfDelay:Infinity});
  rl.on('line',(line)=>{
    const trimmed=line.trim();
    const single=/^INSERT_MESSAGE\s+(.+)$/.exec(trimmed);
    if(single){
      repo.addMessage({sessionId:session.id,type:'USER_TEXT',senderId:'user',senderName:'我',content:single[1],attachments:[]});
      console.log('STORED '+single[1]);
      return;
    }
    const batch=/^INSERT_MESSAGES\s+(\d+)\s+(\S+)$/.exec(trimmed);
    if(batch){
      const count=Number(batch[1]), prefix=batch[2];
      for(let i=1;i<=count;i++) repo.addMessage({sessionId:session.id,type:'USER_TEXT',senderId:'user',senderName:'我',content:prefix+i,attachments:[]});
      console.log('STORED_BATCH '+count);
    }
  });
}
if(scenario==='PLUGINS'){
  const {Client}=await import('../packages/kernel/node_modules/@modelcontextprotocol/sdk/dist/esm/client/index.js');
  const {InMemoryTransport}=await import('../packages/kernel/node_modules/@modelcontextprotocol/sdk/dist/esm/inMemory.js');
  const [clientT,serverT]=InMemoryTransport.createLinkedPair();
  const client=new Client({name:'plugin-selftest',version:'1.0.0'});
  await kernel.mcpServer.mcp.connect(serverT);await client.connect(clientT);
  const rl=createInterface({input:process.stdin,crlfDelay:Infinity});
  rl.on('line',async(line)=>{
    if(!line.trim()) return;
    const response=await client.callTool({name:'search_conversation_history',arguments:{session_id:session.id,query:'private-search-needle'}});
    console.log(response.isError?'PLUGIN_DENIED':'PLUGIN_OK');
  });
}
writeFileSync(join(homedir(), 'fixture-session'), kernel.sessionToken, { mode: 0o600, flag: 'wx' });
console.log('AF_READY');
