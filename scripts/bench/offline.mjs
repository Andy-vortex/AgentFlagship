import { spawnSync } from 'node:child_process';
import { mkdtempSync, writeFileSync, rmSync, readFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { control } from './controls.mjs';
import { cases, protocolHash } from './protocol.mjs';

// Each verification gets a fresh runner and an independent child process. The reference
// module never sees the judge and the host D tests never import the reference module.
const runner=join(import.meta.dirname,'run.mjs');
const digest=file=>createHash('sha256').update(readFileSync(file)).digest('hex');
console.log('AF_PROTOCOL',JSON.stringify({protocolHash,controls:digest(join(import.meta.dirname,'controls.mjs'))}));
const ids=['A','B','C','D'].flatMap(g=>[1,2,3,4,5].map(i=>g+i));
assert.deepEqual(cases.map(c=>c.id),ids);
for(const c of cases) test('离线自测 '+c.id+' '+c.name,()=>{
  const root=mkdtempSync(join(tmpdir(),'af-offline-'));
  const dir=join(root,'candidate');
  const args=[c.id,...(c.test?[]:[dir])];
  const run=(cmd,exit)=>{
    const r=spawnSync(process.execPath,[runner,cmd,...args],{cwd:root,encoding:'utf8',timeout:c.timeoutMs+15000,
      env:{HOME:root,USERPROFILE:root,PATH:process.env.PATH,TMPDIR:root,TEMP:root,TMP:root,CI:'true',GIT_CONFIG_NOSYSTEM:'1',TZ:'UTC'}});
    assert.ifError(r.error);assert.equal(r.signal,null);assert.equal(r.status,exit,r.stdout+r.stderr);
    if(cmd==='init')return;
    const result=JSON.parse(r.stdout);
    assert.equal(result.status,exit);assert.equal(result.ok,exit===0);
    if(exit!==0)assert.match(result.reason,/AssertionError/);
    return result;
  };
  try {
    if(c.test){
      const result=run('verify',0);
      assert.match(result.reason,/^ℹ pass 1$/m);
      assert.match(result.reason,/^ℹ skipped 0$/m);
      assert.ok(result.reason.includes(c.pattern),result.reason);
      console.log('AF_HOST',JSON.stringify({id:c.id,test:c.test,pattern:c.pattern,exit:result.status}));
    } else {
      run('init',0);
      const rejected=run('verify',1);
      const proposed=control(c.id);
      assert.deepEqual(Object.keys(proposed).sort(),c.allowed.slice().sort());
      for(const [file,body] of Object.entries(proposed))writeFileSync(join(dir,file),body);
      const accepted=run('verify',0);
      console.log('AF_CONTROL',JSON.stringify({id:c.id,weak:rejected.status,reference:accepted.status}));
    }
  } finally { rmSync(root,{recursive:true,force:true}); }
});
