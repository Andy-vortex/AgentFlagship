const arms=['single','fixed','advice'];
const pilot=['A1','B1','C1','D1','D4'];
const median=items=>{
  if(!items.length)return null;
  const a=[...items].sort((x,y)=>x-y);
  return (a[Math.floor((a.length-1)/2)]+a[Math.floor(a.length/2)])/2;
};
const valid=x=>Number.isFinite(x) && x>=0 && x<=1e12;
const nonempty=x=>typeof x==='string' && !!x.trim();
const hazards=['lostChanges','duplicateCard','unneededDispatch','criticalMiss'];
function stats(rows){
  const n=rows.length;
  const attempted=rows.filter(r=>r.status!=='not-run');
  const pass=attempted.filter(r=>r.status==='completed' && r.finalPass===true &&
    Array.isArray(r.checks) && r.checks.length>0 && r.checks.every(code=>code===0)).length;
  const priced=n>0 && attempted.length===n && rows.every(r=>valid(r.cost)&&currency(r.currency)&&r.currency===rows[0].currency);
  return {expected:n,attempted:attempted.length,firstPass:attempted.filter(r=>r.firstPass===true).length,
    pass,failed:attempted.length-pass,rate:attempted.length?pass/attempted.length:null,
    minutes:n && attempted.length===n && rows.every(r=>valid(r.humanMinutes)) ? median(rows.map(r=>r.humanMinutes)) : null,
    costPerPass:priced&&pass ? rows.reduce((n,r)=>n+r.cost,0)/pass : null,
    currency:priced?rows[0].currency:null};
}

export function createProtocol({protocolVersion=3,protocolHash,cases}) {
  function schedule(stage){
    if(!['pilot','full'].includes(stage)) throw Error('Expected pilot or full');
    const result=[];
    for(let repeat=1;repeat<=(stage==='full'?3:1);repeat++){
      for(const [i,c] of cases.filter(c=>stage==='full'||pilot.includes(c.id)).entries()){
        for(let slot=0;slot<3;slot++){
          result.push({stage,id:c.id,repeat,slot,arm:arms[(i+repeat-1+slot)%3],taskHash:c.taskHash,
            baseSha:null,candidateSha:null,targetSha:null,models:null,environment:null,checks:null,
            status:'not-run',firstPass:null,finalPass:null,humanMinutes:null,elapsedSeconds:null,usageSource:null,
            calls:null,cost:null,currency:null,unknownCost:'未执行',stopReason:null,reviewer:null,evidence:null,
            lostChanges:null,duplicateCard:null,unneededDispatch:null,criticalMiss:null});
        }
      }
    }
    return {protocolVersion,protocolHash,stage,approved:false,limits:null,records:result};
  }

  function inspect(doc) {
    if(!doc || typeof doc!=='object' || !['pilot','full'].includes(doc.stage) || !Array.isArray(doc.records))
      throw Error('请选择完整的试验记录 JSON，而不是汇总报告');
    const original=schedule(doc.stage);
    const rows=doc.records;
    const legacy=doc.protocolHash==='48dcd211d92357c8cc3d19b05b0dbb1b641202d1825e585293c2ba7683c1816e';
    if(!legacy && (doc.protocolHash!==protocolHash || (doc.protocolVersion!==undefined && doc.protocolVersion!==protocolVersion)))
      throw Error('协议指纹不一致，请使用同版本模板');
    if(rows.length!==original.records.length) throw Error('试验记录条数不符，请保留所有空行');
    for(const [i,r] of rows.entries()){
      const ref=original.records[i];
      if(!r || ['stage','slot','repeat','arm','id','taskHash'].some(k=>r[k]!==ref[k]))
        throw Error('第 '+(i+1)+' 行题目、顺序或配对不一致');
      if(!['completed','failed','aborted','not-run'].includes(r.status))
        throw Error('第 '+(i+1)+' 行状态无效');
    }
    const attempted=rows.filter(r=>r.status!=='not-run');
    const pending=rows.find(r=>r.status==='not-run');
    const firstGap=rows.indexOf(pending);
    const groups={};
    // Export only protocol-owned IDs and bounded labels. Never include arbitrary record text.
    const matrix=cases.filter(c=>rows.some(r=>r.id===c.id)).map(c=>({
      id:c.id, name:c.name,
      arms:Object.fromEntries(arms.map(a=>[a,rows.filter(r=>r.id===c.id && r.arm===a).map(r=>{
        if(r.status==='not-run')return 'pending';
        if(r.status==='aborted')return 'aborted';
        if(r.status==='failed'||r.finalPass===false)return 'failed';
        return r.finalPass===true && Array.isArray(r.checks) && r.checks.length && r.checks.every(code=>code===0)
          ? 'passed':'unknown';
      })])),
    }));
    const flagged=[];
    const budgets={};
    const issues=[];
    let stop=false;
    const block=(msg,hard=false)=>{
      if(!issues.includes(msg))issues.push(msg);
      if(hard)stop=true;
    };
    const seenModels=new Map(), seenBase=new Map();
    for (const [index,r] of rows.entries()){
      const reasons=[];
      const fail=(msg,hard=false)=>{reasons.push(msg);block(msg,hard);};
      for(const [i,k] of hazards.entries()) if(r[k]===true)
        fail(['原改动损失','重复阶段卡','非必要重派','关键反例漏过'][i],true);
      if(r.status==='not-run'){
        if(Object.keys(original.records[index]).some(k=>r[k]!==original.records[index][k]))
          fail('未运行行包含改动，需核对状态');
      } else {
        if(pending && index>firstGap)fail('执行顺序不一致');
        if(r.status==='aborted')fail('存在中止，需人工复核');
        if(![r.models,r.environment,r.evidence,r.reviewer,r.usageSource].every(nonempty) ||
           ![r.baseSha,r.candidateSha,r.targetSha].every(s=>typeof s==='string' && /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/.test(s)) ||
           !Array.isArray(r.checks)||!r.checks.length||!r.checks.every(n=>Number.isSafeInteger(n) && n>=0) ||
           typeof r.firstPass!=='boolean' || typeof r.finalPass!=='boolean' ||
           (r.status!=='completed' && !nonempty(r.stopReason)) ||
           (r.finalPass && (r.status!=='completed'||r.checks.some(n=>n!==0))) ||
           !valid(r.humanMinutes) || hazards.some(k=>typeof r[k]!=='boolean')) fail('复核证据缺失或矛盾');
        if(!Number.isSafeInteger(r.calls)||!valid(r.calls)||!valid(r.elapsedSeconds))fail('调用次数或耗时缺失');
        if(!valid(r.cost)||!currency(r.currency))fail('金额未知');
        else if(currency(doc.limits?.[r.arm]?.currency) && r.currency!==doc.limits[r.arm].currency)
          fail('记录与预算币种不符');
        if(seenModels.has(r.arm)&&seenModels.get(r.arm)!==r.models)fail('同组模型版本变化');
        if(seenBase.has(r.id)&&seenBase.get(r.id)!==r.baseSha)fail('同题基线变化');
        if(r.environment!==attempted[0].environment)fail('环境变化');
        seenModels.set(r.arm,r.models);
        seenBase.set(r.id,r.baseSha);
      }
      if(reasons.length)flagged.push({row:index+1,id:r.id,arm:r.arm,repeat:r.repeat,reasons});
    }
    if(legacy)block('Beta 1 记录只读，不可沿用旧协议继续');
    if(doc.approved!==true)block('未记录外部批准');
    for(const arm of arms){
      const cap=doc.limits?.[arm];
      const group=attempted.filter(r=>r.arm===arm);
      const ready=!!cap && [cap.calls,cap.seconds,cap.cost].every(v=>valid(v)&&v>0) &&
        Number.isSafeInteger(cap.calls) && currency(cap.currency);
      if(!ready)block('需设置三组预算上限');
      const budget=budgets[arm]={attempted:group.length,currency:ready?cap.currency:null,limit:ready?
        {calls:cap.calls,cost:cap.cost,seconds:cap.seconds}:null};
      for(const [field,key,label] of [['calls','calls','调用'],['elapsedSeconds','seconds','耗时'],['cost','cost','金额']]){
        // Even if a different row lacks telemetry, an already exhausted cap is binding.
        const known=group.filter(r=>valid(r[field]) && (field!=='calls'||Number.isSafeInteger(r.calls)) &&
          (field!=='cost'||(ready&&r.currency===cap.currency)));
        // Compensated addition avoids skipping the boundary on decimal budgets.
        let sum=0, rounding=0;
        for(const row of known){
          const n=row[field]-rounding;
          const t=sum+n;
          rounding=(t-sum)-n;
          sum=t;
        }
        if(ready && Math.abs(sum-cap[key])<=Number.EPSILON*Math.max(sum,cap[key]))sum=cap[key];
        budget[key]=known.length===group.length?sum:null;
        if(ready && (sum>cap[key] || (pending && sum>=cap[key])))
          block(({single:'单 CLI',fixed:'固定组',advice:'建议组'})[arm]+label+'触达上限',true);
      }
    }
    if(new Set(arms.map(a=>budgets[a].currency).filter(Boolean)).size>1)block('不同币种不可比较');
    for(const group of ['A','B','C','D','ABC']) groups[group]=Object.fromEntries(arms.map(arm=>
      [arm,stats(rows.filter(r=>r.arm===arm && group.includes(r.id[0])))]));
    const next=issues.length || !pending ? {hold:true,reason:issues[0]??'没有待运行题目'}:
      {hold:false,manualOnly:true,id:pending.id,arm:pending.arm,repeat:pending.repeat};
    const result=(decision,reason)=>({decision,reason,groups,autoRouting:false,issues,flagged,budgets,next,matrix,
      attempted:attempted.length,expected:rows.length,stage:doc.stage,protocolVersion:legacy?1:protocolVersion,protocolHash:doc.protocolHash,legacy});
    if(stop)return result('stop','出现硬性回归或预算触顶');
    if(issues.length)return result('hold',issues[0]);
    if(pending)return result('hold','尚未完成所有配对');
    if(doc.stage!=='full')return result('hold','试跑不用于默认策略评审');
    const {advice,fixed,single}=groups.ABC;
    if(advice.pass<Math.max(fixed.pass,single.pass) || groups.D.advice.pass<Math.max(groups.D.fixed.pass,groups.D.single.pass))
      return result('hold','最终通过数回退');
    for(const ref of [fixed,single]){
      if(!ref.minutes||!ref.costPerPass||!advice.pass)return result('hold','缺少可比指标');
      const time=advice.minutes/ref.minutes,cost=advice.costPerPass/ref.costPerPass;
      if(Math.min(time,cost)>0.85 || Math.max(time,cost)>1.05)return result('hold','未满足 15% 改善与 5% 退化上限');
    }
    return result('manual-review','达到人工评审门槛；不自动改派');
  }
  return {schedule,inspect,report:inspect,nextTrial:doc=>inspect(doc).next};
}

function currency(value){
  return typeof value==='string' && /^[A-Z]{3}$/.test(value);
}
