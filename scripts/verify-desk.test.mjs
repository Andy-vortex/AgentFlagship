import assert from 'node:assert/strict';
import test from 'node:test';
import { deskSignals } from '../packages/ui/src/utils/deskSignals.ts';
const card=(id,status='PENDING')=>({id,sessionId:'s',type:'PLAN_APPROVAL_CARD',planPayload:{planId:id,status,proposedTasks:[{id:'t'}]}});
const thread={id:'t',sessionId:'s',agentId:'code',title:'接口',runId:'run-1',status:'RUNNING'};
const receipt={sessionId:'s',runId:'run-1',attention:true,reason:'MISSING_DEPENDENCY',revision:2};
const view=(messages=[],threads=[],rows=[],connected=true)=>deskSignals('s',messages,threads,rows,connected);

test('desk: session scoped, one approval per plan, no phantom approvals after confirmation',()=>{
  const result=view([card('a'),card('a'),card('b','APPROVED'),{...card('x'),sessionId:'other'}],
    [{...thread,sessionId:'other'}],[{...receipt,sessionId:'other'}]);
  assert.deepEqual(result.actions.map(a=>a.messageId),['a']);
  assert.equal(result.actions[0].type,'approval');
  assert.equal(view([card('a','CANCELLED')]).actions.length,0);
});
test('desk: a returned worker is not a merge; receipt directs the correct project and run',()=>{
  const done={...thread,status:'DONE'};
  const result=view([],[done],[receipt]);
  assert.equal(result.byThread.get('t').label,'缺少依赖');
  assert.equal(result.actions[0].runId,'run-1');
  assert.equal(result.actions[0].type,'receipt');
  assert.equal(view([],[done],[{...receipt,reason:'AWAITING_MERGE'}]).byThread.get('t').label,'待合入');
  assert.equal(view([],[done],[{...receipt,attention:false,reason:'MERGED'}]).byThread.get('t').label,'已合入');
  assert.equal(view([],[done],[]).byThread.get('t').label,'已回传');
});
test('desk: failed thread opens logs, a queued dependency stays pending and a disconnected view cannot act',()=>{
  const result=view([],[{...thread,status:'FAILED'},{...thread,id:'p',status:'PENDING'}]);
  assert.equal(result.actions[0].threadId,'t');
  assert.equal(result.actions[0].type,'thread');
  assert.equal(result.byThread.get('p').label,'排队中');
  const offline=view([card('a')],[thread],[receipt],false);
  assert.equal(offline.actions.length,0);assert.equal(offline.byThread.get('t').label,'离线快照');
});
test('desk: every waiting plan can be selected, multiple workers do not duplicate the run action',()=>{
  const r=view([card('a'),card('b')],[thread,{...thread,id:'b'}],[receipt]);
  assert.equal(r.actions.length,3);assert.equal(r.actions.filter(a=>a.type==='receipt').length,1);
  assert.equal(view([],[thread],[{...receipt,runId:'other'}]).byThread.get('t').label,'执行中');
});

test('desk: latest plan card and highest receipt revision supersede stale actions',()=>{
  const settled={...card('a','APPROVED'),type:'SUPERVISOR_PLAN',id:'new'};
  const merged={...receipt,attention:false,revision:3,reason:'MERGED'};
  const r=view([card('a'),settled],[thread],[merged,receipt]);
  assert.deepEqual(r.actions,[]);
  assert.equal(r.byThread.get('t').label,'已合入');
  const failed=view([],[{...thread,status:'FAILED'}],[receipt]);
  assert.equal(failed.byThread.get('t').action.type,'thread');
  assert.equal(failed.actions.filter(a=>a.type==='receipt').length,1);
});

// ---- team voice: the main screen's plain-language projection of real state ----
import { humanTime, memberPresence, memberRole, workLine, sendHint, systemEventText, latestPlan } from '../packages/ui/src/utils/teamVoice.ts';
const agent=(over={})=>({id:'codex',name:'codex',displayName:'Codex CLI',kind:'cli',installed:true,modelId:'',status:'IDLE',isSupervisor:false,progress:0,roleTag:'',...over});
const th=(over={})=>({id:'w1',sessionId:'s',agentId:'codex',agentName:'Codex CLI',title:'改登录页',status:'RUNNING',progress:0,targetFiles:[],latestLine:'',attempt:1,maxAttempts:3,createdAt:1,updatedAt:1,...over});
const presence=(a,threads=[],extra={})=>memberPresence({agent:a,isLeader:false,latestThreads:threads,...extra});

test('voice: human time reads like a person would say it',()=>{
  const now=new Date(2026,11,17,15,30).getTime();
  assert.equal(humanTime(now-20_000,now),'刚刚');
  assert.equal(humanTime(now-5*60_000,now),'5 分钟前');
  assert.equal(humanTime(new Date(2026,11,17,10,33).getTime(),now),'上午 10:33');
  assert.equal(humanTime(new Date(2026,11,17,0,5).getTime(),now),'凌晨 12:05');
  assert.equal(humanTime(new Date(2026,11,16,20,7).getTime(),now),'昨天 晚上 8:07');
  assert.equal(humanTime(new Date(2026,2,2,9,0).getTime(),now),'3月2日');
  assert.equal(humanTime(new Date(2025,2,2,9,0).getTime(),now),'2025年3月2日');
});
test('voice: each status sentence comes from real state, first person, no invention',()=>{
  assert.equal(presence(agent({installed:false})).sentence,'还没装好，暂时叫不到我');
  assert.equal(presence(agent({installed:false,kind:'api'})).sentence,'还没配置好，暂时叫不到我');
  assert.equal(presence(agent()).sentence,'空着，可以叫我');
  assert.equal(presence(agent()).tone,'idle');
  assert.equal(presence(agent(),[th()]).sentence,'我在做「改登录页」');
  assert.equal(presence(agent(),[th(),th({id:'w2',status:'PENDING',title:'补测试'})]).sentence,'我在做「改登录页」，后面还有 1 件');
  assert.equal(presence(agent(),[th({status:'REWORKING',attempt:2})]).sentence,'我在重做「改登录页」，这是第 2 次');
  assert.equal(presence(agent(),[th({status:'PENDING'})]).sentence,'排着队，还没开始「改登录页」');
  assert.equal(presence(agent(),[th({status:'REVIEWING'})]).sentence,'我做完了，在等验收');
  assert.equal(presence(agent(),[th({status:'DONE',receipt:{filesChanged:3}})]).sentence,'我做完了，改了 3 个文件');
  assert.equal(presence(agent(),[th({status:'DONE',receipt:{filesChanged:0}})]).sentence,'我做完了，没有改文件');
  assert.equal(presence(agent(),[th({status:'DONE'})]).sentence,'我做完了');
  assert.equal(presence(agent(),[th({status:'FAILED',reworkReason:'测试没过'})]).sentence,'我这步没做成：测试没过');
  assert.equal(presence(agent(),[th({status:'FAILED'})]).sentence,'我这步没做成');
  assert.equal(presence(agent(),[th({status:'FAILED'})]).tone,'failed');
  assert.equal(presence(agent({status:'RUNNING',currentTaskTitle:'别的事'})).sentence,'我在忙「别的事」');
  assert.equal(presence(agent(),[th()]).threadId,'w1');
});
test('voice: the leader speaks about planning and waiting on you',()=>{
  const lead=(status)=>memberPresence({agent:agent({id:'claude',displayName:'Claude Code',status}),isLeader:true,latestThreads:[th()]});
  assert.equal(lead('PLANNING').sentence,'我在想怎么拆这件事');
  assert.equal(lead('AWAITING_PLAN_APPROVAL').sentence,'方案写好了，等你点头');
  assert.equal(lead('IDLE').sentence,'活分下去了，我在等大家交差');
  assert.equal(lead('IDLE').role,'带队拆任务');
});
test('voice: roles are plain words from the plan, never a marketing tag',()=>{
  const plan={status:'APPROVED',proposedTasks:[{agentId:'codex',role:'implement'},{agentId:'codex',role:'verify'},{agentId:'gemini',role:'design'}],team:{reviewer:'gemini'}};
  assert.equal(memberRole(agent({roleTag:'全栈架构师'}),false,plan),'写代码、检查和测试');
  assert.equal(memberRole(agent({id:'gemini'}),false,plan),'理思路、验收');
  assert.equal(memberRole(agent({roleTag:'全栈架构师'}),false),'本机编程工具');
  assert.equal(memberRole(agent({kind:'api'}),false),'在线模型');
  assert.equal(latestPlan([{planPayload:plan},{planPayload:{status:'CANCELLED',proposedTasks:[{}]}}]),plan);
});
test('voice: running line, send hint and system events are plain sentences',()=>{
  const line=workLine([th(),th({id:'w2',status:'DONE'}),th({id:'w3',status:'PENDING'})],{planningInfo:{stage:1,stageCount:3}});
  assert.equal(line.who,'Codex CLI 在做「改登录页」');
  assert.equal(line.progress,'第 1 步，共 3 步 · 3 件事做完 1 件');
  assert.equal(workLine([th({status:'DONE'})]),null);
  assert.equal(workLine([th({status:'PENDING'})]).who,'大家排着队，马上开始');
  assert.equal(sendHint('Claude Code',true),'Claude Code 会先拿出方案，你点头后大家再动手');
  assert.equal(sendHint('Claude Code',false),'Claude Code 会直接分派，不先给你看方案');
  assert.equal(systemEventText('已紧急终止当前会话全部活跃执行线程。'),'你让大家停下了，正在做的事都已中止。');
  assert.equal(systemEventText('方案已取消：不需要了'),'这份方案取消了：不需要了');
  assert.equal(systemEventText('恢复了 2 个任务'),'恢复了 2 个任务');
  for (const s of [presence(agent()).sentence,sendHint('A',true),line.who]) assert.doesNotMatch(s,/[!！]|智能|旗舰|赋能|一键/);
});
