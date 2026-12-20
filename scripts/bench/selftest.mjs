import { stripVTControlCharacters } from 'node:util';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root=resolve(import.meta.dirname,'../..');
const routes=['resume','restart','manual','draft-new','draft-tracked'];
const hash=/^(?:[0-9a-f]{40}|[0-9a-f]{64})$/;
const select=(lines,prefix)=>lines.filter(line=>line.startsWith(prefix+' ')).map(line=>JSON.parse(line.slice(prefix.length+1)));
export function evaluate(lines) {
  const drills=select(lines,'AF_DRILL');
  const controls=select(lines,'AF_CONTROL');
  const hosts=select(lines,'AF_HOST');
  const stress=select(lines,'AF_STRESS');
  const protocols=select(lines,'AF_PROTOCOL');
  assert.equal(protocols.length,1);
  for(const field of ['protocolHash','controls'])assert.match(protocols[0][field],/^[0-9a-f]{64}$/);
  assert.equal(drills.length,30);
  assert.equal(new Set(drills.map(d=>d.candidate)).size,30);
  for(const route of routes)assert.deepEqual(drills.filter(d=>d.route===route).map(d=>d.round).sort(),[1,2,3,4,5,6]);
  function validateDrill(d) {
    for (const key of ['base','reused','candidate']) assert.match(d[key],hash);
    assert.equal(new Set([d.base,d.reused,d.candidate]).size,3);
    assert.ok(Number.isInteger(d.elapsedMs)&&d.elapsedMs>0&&d.elapsedMs<=120000);
    assert.deepEqual(d.calls,['api','docs']); assert.deepEqual(d.reviews,[d.candidate]);
    assert.equal(d.headUpdates,1); assert.equal(d.cards,1); assert.equal(d.candidate,d.target);
    if(d.route.startsWith('draft-'))assert.match(d.draftSha256,/^[0-9a-f]{64}$/);
  }
  drills.forEach(validateDrill);
  const ids=groups=>groups.flatMap(g=>[1,2,3,4,5].map(i=>g+i));
  assert.deepEqual(controls.map(d=>d.id).sort(),ids(['A','B','C']));
  assert.deepEqual(hosts.map(d=>d.id).sort(),ids(['D']));
  for(const row of controls)assert.deepEqual([row.weak,row.reference],[1,0]);
  for(const row of hosts)assert.equal(row.exit,0);
  assert.deepEqual(stress.map(d=>d.scenario).sort(),['contract','draft','environment']);
  const byName=Object.fromEntries(stress.map(v=>[v.scenario,v]));
  assert.equal(byName.draft.route,'draft-tracked'); validateDrill(byName.draft);
  const {contract,environment}=byName;
  assert.deepEqual(contract.calls.slice().sort(),['api','api','consumer','consumer','help']);
  assert.equal(contract.oldConsumerRejected,true);
  assert.deepEqual(contract.downstream,['consumer']);
  assert.deepEqual(contract.preflights,[['test:passed','typecheck:passed'],['test:passed','typecheck:passed']]);
  assert.equal(environment.candidate,environment.prepared); assert.notEqual(environment.candidate,environment.target);
  assert.deepEqual(environment.calls,['api']); assert.deepEqual(environment.reviews,[environment.candidate]);
  assert.equal(environment.initial[0].status,'missing'); assert.equal(environment.verified[0].status,'passed');
  const times=drills.map(d=>d.elapsedMs).sort((a,b)=>a-b);
  return {scope:'offline self-test; simulated workers and reviews; real Git and SQLite',
    version:JSON.parse(readFileSync(resolve(root,'package.json'),'utf8')).version,
    protocol:protocols[0],summary:{eligible:drills.length,passed:drills.length,rate:drills.length/30,
      medianMs:(times[14]+times[15])/2,p95Ms:times[28],maxMs:times[29],
      controls:controls.length,hostRegressions:hosts.length,stress:stress.length,
      failed:0,skippedInSuites:0,excluded:['paid comparison','external user study']},drills,stress,controls,hosts};
}

export function checkedLines(text,total){
  const output=stripVTControlCharacters(text).split(/\r?\n/);
  for(const entry of ['tests '+total,'pass '+total,'fail 0','cancelled 0','skipped 0','todo 0']){
    assert.equal(output.filter(line=>line==='ℹ '+entry).length,1,entry);
  }
  return output;
}

export const RETIRED_MESSAGE='test:self 已退役：原 TS 内核演练与压力题已迁移至 Rust 恢复矩阵与一致性测试，离线合约校验请运行 node --test scripts/bench/offline.mjs';

if(process.argv[1] && resolve(process.argv[1])===fileURLToPath(import.meta.url)){
  process.stderr.write(RETIRED_MESSAGE+'\n');
  process.exitCode=1;
}
