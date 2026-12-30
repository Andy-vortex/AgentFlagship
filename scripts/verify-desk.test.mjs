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
  assert.equal(view([],[done],[{...receipt,reason:'TARGET_UNKNOWN'}]).byThread.get('t').label,'没能核对目标');
  assert.equal(view([],[done],[{...receipt,attention:false,reason:'MERGED'}]).byThread.get('t').label,'已合入');
  assert.equal(view([],[done],[]).byThread.get('t').label,'已回传');
  assert.equal(view([],[done],[{...receipt,reason:'REVIEW_NOT_PERMITTED'}]).byThread.get('t').label,'职位不允许复核');
  assert.equal(view([],[done],[{...receipt,reason:'REVIEW_RANK'}]).byThread.get('t').label,'复核职级不够');
});
test('desk: failed thread opens logs, a queued dependency stays pending and a disconnected view cannot act',()=>{
  const result=view([],[{...thread,status:'FAILED'},{...thread,id:'p',status:'PENDING'}]);
  assert.equal(result.actions[0].threadId,'t');
  assert.equal(result.actions[0].type,'thread');
  assert.equal(result.byThread.get('p').label,'排队中');
  const offline=view([card('a')],[thread],[receipt],false);
  assert.equal(offline.actions.length,0);assert.equal(offline.byThread.get('t').label,'离线快照');
});
test('desk: a task the user ended is not an error, and its run asks for nothing',()=>{
  const ended={...thread,status:'FAILED',reworkReason:'用户手动终止'};
  const r=view([],[ended,{...thread,id:'o',status:'RUNNING'}],[{...receipt,attention:false,reason:'TASK_ENDED'}]);
  assert.deepEqual([r.byThread.get('t').label,r.byThread.get('t').action,r.byThread.get('o').label],['已中止',undefined,'执行中']);
  assert.deepEqual(r.actions,[]);
  // Any other failure still leads to its log.
  assert.equal(view([],[{...ended,reworkReason:'测试没通过'}]).actions[0].type,'thread');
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
import { humanTime, memberPresence, memberRole, workLine, sendHint, systemEventText, latestPlan, threadEvent, planLead, clipText } from '../packages/ui/src/utils/teamVoice.ts';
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
  assert.equal(lead('IDLE').role,'主控');
});
test('voice: roles are plain words from the plan, never a marketing tag',()=>{
  const plan={status:'APPROVED',proposedTasks:[{agentId:'codex',role:'implement'},{agentId:'codex',role:'verify'},{agentId:'gemini',role:'design'}],team:{reviewer:'gemini'}};
  assert.equal(memberRole(agent({roleTag:'全栈架构师'}),false,plan),'写代码、验证');
  const busy={...plan,proposedTasks:[...plan.proposedTasks,{agentId:'codex',role:'docs'}]};
  assert.equal(memberRole(agent(),false,busy),'写代码、验证等');
  assert.equal(presence(agent(),[],{plan:busy}).roleFull,'写代码、验证、写文档');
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
  assert.equal(workLine([th({status:'PENDING'})]).who,'「改登录页」排着队，还没开始');
  assert.equal(workLine([th({status:'PENDING'}),th({id:'w2',status:'PENDING'})]).who,'2 件事排着队，还没开始');
  assert.equal(workLine([th({status:'DISPATCHING'})]).who,'Codex CLI 正要开始「改登录页」');
  assert.equal(workLine([th({status:'REVIEWING'})]).who,'Codex CLI 交了「改登录页」，在等验收');
  assert.equal(workLine([th({status:'REVIEWING'}),th({id:'w2',status:'REVIEWING'})]).who,'交了 2 件，在等验收');
  assert.equal(workLine([th(),th({id:'w2',status:'REVIEWING',agentName:'Gemini CLI'})]).who,'Codex CLI 在做「改登录页」，另有 1 件在等验收');
  assert.equal(workLine([th(),th({id:'w2',agentName:'Gemini CLI'}),th({id:'w3',status:'REVIEWING'})]).who,'Codex CLI、Gemini CLI 在同时做 2 件事，另有 1 件在等验收');
  assert.equal(sendHint('Claude Code',true),'动手前，Claude Code 先出方案，你点头再做');
  assert.equal(sendHint('Claude Code',false),'动手前不出方案，Claude Code 直接分派');
  assert.equal(systemEventText('已紧急终止当前会话全部活跃执行线程。'),'你让大家停下了，正在做的事都已中止。');
  assert.equal(systemEventText('方案已取消：不需要了'),'这份方案取消了：不需要了');
  assert.equal(systemEventText('恢复了 2 个任务'),'恢复了 2 个任务');
  for (const s of [presence(agent()).sentence,sendHint('A',true),line.who]) assert.doesNotMatch(s,/[!！]|智能|旗舰|赋能|一键/);
  for (const t of [th({status:'PENDING'}),th({status:'DISPATCHING'})]) assert.doesNotMatch(workLine([t]).who,/马上|很快|立刻/);
});
test('voice: a task you ended is told as your doing, not as a failure',()=>{
  const p=presence(agent(),[th({status:'FAILED',reworkReason:'用户手动终止',receipt:{summary:'任务已被用户手动终止'}})]);
  assert.deepEqual([p.sentence,p.tone],['你中止了「改登录页」，我停下了','idle']);
  assert.equal(presence(agent(),[th({status:'FAILED',latestLine:'测试没通过'})]).tone,'failed');
});
test('voice: a queued or failed thread is assigned, not claimed as picked up',()=>{
  assert.deepEqual(threadEvent(th({status:'PENDING'})),{text:'Codex CLI 负责「改登录页」',state:'排队中'});
  assert.deepEqual(threadEvent(th({status:'DISPATCHING'})),{text:'Codex CLI 负责「改登录页」',state:'准备中'});
  assert.deepEqual(threadEvent(th({status:'FAILED'})),{text:'Codex CLI 负责「改登录页」',state:'没做成'});
  for (const status of ['RUNNING','REVIEWING','REWORKING','DONE']) assert.equal(threadEvent(th({status})).text,'Codex CLI 接手了「改登录页」',status);
});
test('voice: a plan only says you agreed when the plan carries your choices',()=>{
  const plan=(over={})=>({planId:'p',status:'APPROVED',planMarkdown:'',proposedTasks:[{id:'a'},{id:'b'}],revisionCount:0,...over});
  assert.equal(planLead(plan(),false),'我把这件事拆成 2 件，方案定了。');
  assert.equal(planLead(plan({dispatchDecisions:[]}),false),'我把这件事拆成 2 件，你同意了。');
  assert.equal(planLead(plan({team:{template:{name:'t'}}}),false),'我把这件事拆成 2 件，你同意了。');
  assert.equal(planLead(plan({planningInfo:{stage:1,stageCount:2},skillName:'接口'}),false),'我把这件事拆成 2 件，按技能「接口」来，方案定了。（第 1 步，共 2 步）');
  assert.equal(planLead(plan({status:'PENDING'}),false),'我把这件事拆成 2 件，你看行不行。');
  assert.equal(planLead(plan({status:'REVISION_REQUESTED'}),false),'你对这份方案提了修改意见。');
  assert.equal(planLead(plan({status:'CANCELLED'}),false),'这份方案取消了。');
  assert.equal(planLead(plan({status:'PENDING',proposedTasks:[]}),true),'这次没能拆出可以动手的事，原因在下面。你可以让我重新想一次。');
  assert.equal(planLead(plan({status:'PENDING',proposedTasks:[]}),false),'这次没能拆出可以动手的事。你可以让我重新想一次。');
});
test('voice: the roster shortens a long task title before the sentence, the full sentence stays',()=>{
  assert.equal(clipText('改登录页',20),'改登录页');
  assert.equal(clipText('把登录表单改成手机号验证码登录',20),'把登录表单改成手机…');
  assert.equal(clipText('fix the login page for phone sign-in',20),'fix the login page…');
  const long=th({title:'把登录表单改成手机号验证码登录'});
  const p=presence(agent(),[long,th({id:'w2',status:'PENDING',title:'补测试'})]);
  assert.equal(p.sentence,'我在做「把登录表单改成手机号验证码登录」，后面还有 1 件');
  assert.equal(p.brief,'我在做「把登录表单改成手机…」，后面还有 1 件');
  assert.equal(presence(agent()).brief,'空着，可以叫我');
  const failed=presence(agent(),[th({status:'FAILED',reworkReason:'单元测试没有通过，登录接口返回了五百错误，需要先修复后端'})]);
  assert.ok(failed.sentence.length>failed.brief.length && failed.brief.endsWith('…'));
});

// ---- browser scripts: every hook the Playwright checks rely on must exist in the UI source ----
// The scripts/verify-*-browser.py checks need Playwright and Chrome, so they are not part of this run.
// This keeps their selectors honest: renaming a test id, label or attribute in the UI fails here first.
import { readFileSync as readText, readdirSync as listDir, statSync as statPath } from 'node:fs';
const repo=new URL('../',import.meta.url);
const uiFiles=(dir)=>listDir(new URL(dir,repo)).flatMap(name=>{
  const rel=dir+name;
  if(name==='vendor') return [];
  return statPath(new URL(rel,repo)).isDirectory() ? uiFiles(rel+'/') : /\.tsx?$/.test(name) ? [rel] : [];
});
const ui=uiFiles('packages/ui/src/').map(f=>readText(new URL(f,repo),'utf8')).join('\n');
const scripts=listDir(new URL('scripts/',repo)).filter(n=>/^(verify-.*|browser_session)\.py$/.test(n) && n!=='verify-last-seat.py') // that one drives examples/, not the app
  .map(n=>[n,readText(new URL('scripts/'+n,repo),'utf8')]);
const esc=s=>s.replace(/[.*+?^${}()|[\]\\]/g,'\\$&');
// Template literals in the UI as patterns, so `任务 ${id} 派工选择` matches 「任务 api 派工选择」.
// Same for 'a '+x+' b' concatenations. Patterns with too little fixed text would match anything, so they are skipped.
const pattern=parts=>parts.join('').replace(/\s/g,'').length>=3 ? new RegExp('^'+parts.map(esc).join('.+?')+'$') : null;
const templates=[
  ...[...ui.matchAll(/`([^`]*\$\{[^`]*)`/g)].map(m=>pattern(m[1].split(/\$\{[^}]*\}/))),
  ...[...ui.matchAll(/'[^'\n]*'(?:\s*\+\s*[\w.?()]+\s*\+\s*'[^'\n]*')+/g)].map(m=>pattern(m[0].match(/'[^'\n]*'/g).map(q=>q.slice(1,-1)))),
].filter(Boolean);
const quoted=s=>new RegExp('["\'`>]\\s*'+esc(s)+'\\s*(["\'`<]|$)','m').test(ui);
function hasTestId(id,prefix=false){
  if(new RegExp('["\'`]'+esc(id)+(prefix?'':'["\'`]')).test(ui)) return true;
  // data-testid={`settings-tab-${tab}`} with 'bench' as one of the values
  for(let i=id.indexOf('-');i>0;i=id.indexOf('-',i+1)){
    const head=id.slice(0,i+1), tail=id.slice(i+1);
    if(ui.includes('`'+head+'${') && (prefix || !tail || new RegExp('["\'`]'+esc(tail)+'["\'`]').test(ui))) return true;
  }
  return false;
}
const stripComments=src=>src.replace(
  /'(?:\\.|[^'\\\n])*'|"(?:\\.|[^"\\\n])*"|`(?:\\.|[^`\\\n])*`|\/\/[^\n]*|\/\*[\s\S]*?\*\//g,
  m=>m.startsWith('//')?'':m.startsWith('/*')?' ':m,
);
const uiNoComments=stripComments(ui);
function rendersAttribute(source,name){
  const code=source===ui?uiNoComments:stripComments(source);
  const n=esc(name);
  return new RegExp('(?:^|\\s)'+n+'=').test(code)
    || new RegExp('(?:^|\\s)'+n+'(?=[\\s>/])').test(code)
    || new RegExp('(["\'`])'+n+'\\1').test(code);
}
const hasText=s=>quoted(s) || templates.some(re=>re.test(s));
function hooks(){
  const out=[];
  for(const [file,src] of scripts){
    const add=(kind,value)=>out.push({file,kind,value});
    for(const m of src.matchAll(/get_by_test_id\(\s*'([^']+)'/g)) add('testid',m[1]);
    for(const m of src.matchAll(/data-testid(\^?)=["']?([A-Za-z0-9_-]+)/g)) add(m[1]?'testid-prefix':'testid',m[2]);
    for(const m of src.matchAll(/\[(data-[a-z-]+)/g)) if(m[1]!=='data-testid') add('attribute',m[1]);
    for(const m of src.matchAll(/(?:to_have_attribute|get_attribute)\(\s*'(data-[a-z-]+)'/g)) add('attribute',m[1]);
    for(const m of src.matchAll(/get_by_placeholder\(\s*'([^']+)'/g)) add('placeholder',m[1]);
    // Playwright matches these as substrings unless exact=True is passed
    for(const m of src.matchAll(/get_by_(label|title)\(\s*'([^']+)'([^)]*)\)/g)) add(/exact\s*=\s*True/.test(m[3])?'text':'part',m[2]);
    for(const m of src.matchAll(/get_by_role\(\s*'[a-z]+'\s*,\s*name\s*=\s*'([^']+)'([^)]*)\)/g)) add(/exact\s*=\s*True/.test(m[2])?'text':'part',m[1]);
  }
  return out;
}

test('browser scripts: rendersAttribute matches JSX attributes and whole-string names, not comments or prefixes',()=>{
  for(const yes of [
    '<div data-x>',
    '<div data-x />',
    'data-x\n  className=',
    'data-x={1}',
    "const T = 'data-x'",
    '`data-x`',
    "const u = 'http://x', T = 'data-x'",
  ]) assert.equal(rendersAttribute(yes,'data-x'),true,yes);
  for(const no of [
    "querySelector('[data-x]')",
    'data-xy="1"',
    'data-x-more',
    '// put data-x on the row',
    '/* put data-x on the row */',
    "// put 'data-x' on the row",
  ]) assert.equal(rendersAttribute(no,'data-x'),false,no);
});

test('browser scripts: every test id, attribute, label, title and role name they use exists in the UI',()=>{
  const all=hooks();
  assert.ok(all.length>100,'expected to find the scripts\' selectors, found '+all.length);
  const missing=all.filter(({kind,value})=>{
    if(kind==='testid') return !hasTestId(value);
    if(kind==='testid-prefix') return !hasTestId(value,true);
    if(kind==='attribute') return !rendersAttribute(ui,value);
    if(kind==='placeholder') return ![...ui.matchAll(/placeholder="([^"]*)"/g)].some(m=>m[1].includes(value));
    if(kind==='part') return !ui.includes(value) && !hasText(value);
    return !hasText(value);
  });
  assert.deepEqual(missing,[],'selectors used by scripts/*.py that the UI no longer renders');
});
test('browser scripts: "connected" is read from a stable attribute, not from visible copy',()=>{
  const app=readText(new URL('packages/ui/src/App.tsx',repo),'utf8');
  assert.match(app,/data-kernel-status=\{wsStatus\}/);
  assert.match(app,/const wsStatus = useOfficeStore\(\(s\) => s\.wsStatus\)/);
  for(const name of ['verify-delivery-browser.py','verify-desk-browser.py','verify-rc-browser.py']){
    const src=scripts.find(([n])=>n===name)[1];
    assert.ok(src.includes('[data-kernel-status=connected]'),name+' should wait for the kernel status attribute');
  }
  for(const [name,src] of scripts) for(const gone of ['内核已连接','输入研发指令','输入修改意见']) assert.ok(!src.includes(gone),name+' still waits for '+gone);
  assert.match(ui,/data-testid="composer-textarea"/);
  assert.match(ui,/data-testid="plan-feedback-textarea"/);
});
test('browser scripts: every one drives the installed Google Chrome, CI downloads no browser of Playwright\'s own',()=>{
  const all=listDir(new URL('scripts/',repo)).filter(n=>n.endsWith('.py')).map(n=>[n,readText(new URL('scripts/'+n,repo),'utf8')]);
  const launches=all.flatMap(([name,src])=>[...src.matchAll(/\.launch(?:_persistent_context)?\(([^)]*)\)/g)].map(m=>[name,m[1]]));
  // Each script that starts Playwright is seen, however its call is written.
  const starting=all.filter(([,src])=>/^from playwright|^import playwright/m.test(src)&&/chromium/.test(src)).map(([n])=>n);
  assert.ok(starting.length>10,'expected to find the browser scripts, found '+starting.length);
  assert.deepEqual(starting.filter(n=>!launches.some(([name])=>name===n)),[],'scripts whose launch call was not found');
  assert.deepEqual(launches.filter(([,args])=>!/\bchannel\s*=\s*['"]chrome['"]/.test(args)),[],'launch calls without channel=\'chrome\'');
});
