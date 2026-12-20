import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { test } from 'node:test';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { checkedLines, evaluate, RETIRED_MESSAGE } from './selftest.mjs';

// Replay the recorded batch, not synthetic successes. Changing app version does not rewrite a past observation.
const record=JSON.parse(readFileSync(new URL('../../docs/selftest/v1.6.6.json',import.meta.url),'utf8'));
function lines(copy=record){
  return Object.entries({PROTOCOL:[copy.protocol],DRILL:copy.drills,STRESS:copy.stress,CONTROL:copy.controls,HOST:copy.hosts})
    .flatMap(([kind,rows])=>rows.map(row=>'AF_'+kind+' '+JSON.stringify(row)));
}
test('自测证据：逐条重算接续率、分位数和分组',()=>{
  assert.deepEqual(evaluate(lines()).summary,record.summary);
});
test('自测证据：缺行、重复、误合入、重复复核、超时或未拒绝弱实现都不出成功报告',()=>{
  for(const mutate of [r=>r.drills.pop(),r=>{r.drills[0]=r.drills[1];},r=>{r.drills[1].target=r.drills[1].base;},
    r=>r.drills[0].reviews.push(r.drills[0].candidate),r=>{r.drills[0].elapsedMs=120001;},
    r=>{r.controls[3].weak=0;},r=>r.hosts.pop(),r=>r.stress.pop(),r=>{r.drills[0].cards=2;}]) {
    const copy=structuredClone(record); mutate(copy); assert.throws(()=>evaluate(lines(copy)));
  }
});
test('自测证据：兼容带颜色的输出，但不得吞下失败或跳过',()=>{
  const text=['tests 20','pass 20','fail 0','cancelled 0','skipped 0','todo 0']
    .map(s=>'\x1b[34mℹ '+s+'\x1b[0m').join('\r\n');
  assert.ok(checkedLines(text,20).includes('ℹ pass 20'));
  assert.throws(()=>checkedLines(text.replace('skipped 0','skipped 1'),20));
  assert.throws(()=>checkedLines(text.replace('fail 0','fail 1'),20));
  assert.throws(()=>checkedLines(text,33));
});
test('test:self 入口已退役并明确拒绝执行',()=>{
  const entry=fileURLToPath(new URL('./selftest.mjs',import.meta.url));
  const r=spawnSync(process.execPath,[entry],{encoding:'utf8'});
  assert.ifError(r.error);
  assert.equal(r.status,1);
  assert.ok(r.stderr.includes(RETIRED_MESSAGE),r.stderr);
});
