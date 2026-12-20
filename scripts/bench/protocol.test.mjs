import { test } from 'node:test';
import assert from 'node:assert/strict';
import { cases, manifest, protocolHash, protocolVersion, schedule, report } from './protocol.mjs';

// Fabricated records only test the decision function. They are not experimental observations.
function control(){
  const doc=schedule('full');
  doc.approved=true;
  doc.limits={};
  for(const row of doc.records){
    doc.limits[row.arm]={cost:100,calls:100,seconds:1000,currency:'USD'};
    Object.assign(row,{baseSha:'a'.repeat(40),candidateSha:'b'.repeat(40),targetSha:'b'.repeat(40),models:'test',environment:'test',
      status:'completed',firstPass:true,finalPass:true,checks:[0],evidence:'simulated',reviewer:'fixture',usageSource:'fixture',
      humanMinutes:row.arm==='advice'?8:10,calls:1,cost:1,currency:'USD',elapsedSeconds:5,
      lostChanges:false,duplicateCard:false,unneededDispatch:false,criticalMiss:false});
  }
  return doc;
}
test('AF20–22: fixed 20 cases, 15 pilot and 180 rotated runs; empty is never success',()=>{
  assert.equal(new Set(cases.map(c=>c.id)).size,20);
  const pilot=schedule('pilot');
  assert.equal(pilot.records.length,15);
  assert.deepEqual([...new Set(pilot.records.map(r=>r.id))],['A1','B1','C1','D1','D4']);
  const full=schedule('full');
  assert.equal(full.records.length,180);
  for(const c of cases)for(const arm of ['single','fixed','advice']){
    const runs=full.records.filter(r=>r.id===c.id&&r.arm===arm);
    assert.equal(new Set(runs.map(r=>r.slot)).size,3);
  }
  const output=report(full);
  assert.equal(output.decision,'hold');
  assert.equal(output.groups.ABC.fixed.rate,null);
  assert.equal(output.groups.ABC.fixed.expected,45);
  assert.equal(output.groups.D.advice.expected,15);
  full.records[1]=full.records[0];
  assert.throws(()=>report(full),/配对/);
});
test('AF23: no automatic switch even after threshold; stop on irreversible regressions',()=>{
  const doc=control();
  assert.equal(report(doc).decision,'manual-review');
  assert.equal(report(doc).autoRouting,false);
  const r=doc.records.find(r=>r.arm==='advice');
  r.lostChanges=true;
  assert.equal(report(doc).decision,'stop');
  r.lostChanges=false;
  r.cost=null;
  assert.equal(report(doc).decision,'hold');
  r.cost=1;
  r.finalPass=false;
  r.firstPass=false;
  assert.equal(report(doc).decision,'hold');
  r.finalPass=true;
  doc.limits.advice.calls=2;
  assert.equal(report(doc).decision,'stop');
});
test('AF23: neither unmatched versions nor an expensive failed arm may disappear',()=>{
  const doc=control();
  doc.records[0].environment='new';
  assert.equal(report(doc).decision,'hold');
  doc.records[0].environment='test';
  for(const row of doc.records.filter(r=>r.arm==='advice'))row.cost=1.06;
  assert.equal(report(doc).decision,'hold');
  Object.assign(doc.records[0],{status:'aborted',firstPass:false,finalPass:false,stopReason:'limit',cost:4});
  const stats=report(doc).groups.A.single;
  assert.equal(stats.failed,1);
  assert.equal(stats.costPerPass,18/14);
});

import {nextTrial} from './protocol.mjs';
test('AF22: refuse to advance with no budget, incomplete cost, abort or an exhausted arm',()=>{
  const p=schedule('pilot');
  assert.equal(nextTrial(p).hold,true);
  p.approved=true;
  assert.equal(nextTrial(p).hold,true);
  const c=control();
  p.limits=c.limits;
  assert.equal(nextTrial(p).id,'A1');
  Object.assign(p.records[0],{cost:null,calls:1,status:'completed',elapsedSeconds:10,
    currency:'USD',lostChanges:false,duplicateCard:false,criticalMiss:false,unneededDispatch:false});
  assert.equal(nextTrial(p).hold,true);
  p.records[0].cost=1;
  assert.equal(nextTrial(p).hold,true); // amount alone is not evidence
  Object.assign(p.records[0],{models:'test',environment:'test',reviewer:'fixture',evidence:'record',usageSource:'test',
    baseSha:'a'.repeat(40),candidateSha:'b'.repeat(40),targetSha:'b'.repeat(40),humanMinutes:1,
    checks:[0],firstPass:true,finalPass:true});
  assert.equal(nextTrial(p).arm,'fixed');
  p.records[0].status='aborted';
  assert.equal(nextTrial(p).hold,true);
  p.records[0].status='completed';
  p.limits.single.calls=1;
  assert.equal(nextTrial(p).hold,true);
});

function partial(n=1){
  const doc=control();
  doc.records.splice(n,doc.records.length-n,...schedule('full').records.slice(n));
  return doc;
}
test('Beta 2 · 只接受布尔批准；缺证据、非法 SHA 和非整数调用一律暂停',()=>{
  for(const approved of ['false','true',1,{},false]){
    const doc=partial(); doc.approved=approved;
    assert.equal(nextTrial(doc).hold,true);
  }
  const doc=partial();
  assert.deepEqual(nextTrial(doc),{hold:false,manualOnly:true,id:'A1',arm:'fixed',repeat:1});
  for(const patch of [{baseSha:'a'.repeat(41)},{evidence:' '},{reviewer:null},{checks:[]},{checks:[1]},
    {firstPass:null},{calls:0.5},{humanMinutes:-1},{currency:'CNY'},{criticalMiss:'false'}]){
    const bad=structuredClone(doc);
    Object.assign(bad.records[0],patch);
    assert.equal(nextTrial(bad).hold,true);
    assert.equal(report(bad).flagged[0].row,1);
  }
  doc.limits.fixed.calls=1.5;
  assert.equal(nextTrial(doc).hold,true);
});
test('Beta 2 · 阶段、题目与顺序不能拼接；旧指纹仅归档',()=>{
  const doc=partial(2);
  const previous=structuredClone(doc);
  previous.protocolHash='48dcd211d92357c8cc3d19b05b0dbb1b641202d1825e585293c2ba7683c1816e';
  assert.equal(report(previous).legacy,true);
  assert.equal(nextTrial(previous).hold,true);
  for(const data of [null,{}, {...doc,stage:'pilot'}, {...doc,records:doc.records.slice(1)},
    {...doc,protocolHash:'different'}, {...doc,records:[...doc.records].reverse()}])
    assert.throws(()=>report(data));
  doc.records[0]=schedule('full').records[0];
  assert.equal(nextTrial(doc).hold,true);
  doc.records[0].cost=1;
  assert.match(report(doc).issues.join(' '),/未运行/);
});
test('Beta 2 · 达到上限即停止；某条金额缺失不能掩盖其他记录的超支',()=>{
  for(const [field,cap] of [['elapsedSeconds','seconds'],['cost','cost'],['calls','calls']]){
    const doc=partial(6);
    doc.records[0][field]=doc.limits.single[cap];
    assert.equal(report(doc).decision,'stop');
    doc.records.find((r,i)=>i>0 && r.arm==='single')[field]=null;
    const out=report(doc);
    assert.equal(out.next.hold,true);
    assert.equal(out.budgets.single[cap],null);
    assert.equal(out.decision,'stop');
  }
});
test('Beta 2 · 部分记录也检查版本、基线及环境漂移，禁止中止后继续',()=>{
  for(const [i,patch] of [[3,{environment:'alt'}],[1,{baseSha:'c'.repeat(40)}],[3,{models:'new'}],
    [0,{status:'aborted',firstPass:false,finalPass:false,stopReason:'manual'}]]){
    const doc=partial(6);
    Object.assign(doc.records[i],patch);
    assert.equal(nextTrial(doc).hold,true);
    assert.ok(report(doc).flagged.some(r=>r.row===i+1));
  }
});
test('Beta 2 · 汇总只保留白名单，未知不可改写为零；未执行与失败分开',()=>{
  const doc=partial();
  const marker='NEVER_EXPORT';
  Object.assign(doc.records[0],{evidence:marker,reviewer:marker,models:marker,extra:marker,cost:null});
  Object.assign(doc.limits.single,{private:marker});
  const view=report(doc);
  assert.equal(JSON.stringify(view).includes(marker),false);
  assert.equal(view.budgets.single.cost,null);
  assert.equal(view.groups.ABC.single.costPerPass,null);
  assert.equal(view.groups.ABC.single.failed,0);
  assert.deepEqual(view.matrix[0].arms.single,['passed','pending','pending']);
  assert.equal(view.autoRouting,false);
  doc.records[0].checks=[1];
  assert.equal(report(doc).groups.ABC.single.pass,0);
  assert.equal(report(doc).matrix[0].arms.single[0],'unknown');
});

test('Beta 2 · 小数金额累计触顶，汇总不丢失预算边界',()=>{
  const doc=partial(6);
  doc.limits.single.cost=0.3;
  doc.records[0].cost=0.1;
  doc.records[5].cost=0.2;
  const view=report(doc);
  assert.equal(view.budgets.single.cost,0.3);
  assert.equal(view.decision,'stop');
  assert.equal(view.next.hold,true);
});

test('协议 v3 · 版本号递增、拒绝跨版本模板，D 组全部指向真实 Rust 测试',()=>{
  assert.equal(protocolVersion,3);
  assert.equal(manifest.protocolVersion,3);
  assert.match(protocolHash,/^[0-9a-f]{64}$/);
  const sheet=schedule('pilot');
  assert.equal(sheet.protocolVersion,3);
  assert.throws(()=>report({...sheet,protocolVersion:2}),/协议指纹不一致/);
  const dCases=cases.filter(c=>c.id.startsWith('D'));
  assert.equal(dCases.length,5);
  for(const c of dCases){
    assert.equal(c.test,undefined,c.id+' 不得再引用 TS 测试');
    assert.equal(c.pattern,undefined,c.id+' 不得再引用 TS pattern');
    assert.ok(c.rustTest,c.id+' 必须指向真实 Rust 测试');
    assert.ok(c.rustFile.startsWith('crates/kernel/'),c.id);
  }
  const byId=Object.fromEntries(dCases.map(c=>[c.id,c]));
  assert.equal(byId.D1.rustFile,'crates/kernel/tests/handoff_bench.rs');
  assert.equal(byId.D1.rustTest,'handoff_two_stage_draft');
  assert.equal(byId.D2.rustFile,'crates/kernel/tests/handoff_bench.rs');
  assert.equal(byId.D2.rustTest,'handoff_two_stage_prepare');
  assert.equal(byId.D3.rustFile,'crates/kernel/src/orchestrator/coverage.rs');
  assert.equal(byId.D4.rustFile,'crates/kernel/src/orchestrator/recovery_matrix_tests.rs');
  assert.equal(byId.D5.rustFile,'crates/kernel/src/orchestrator/recovery_matrix_tests.rs');
});
