import { spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, writeFileSync, rmSync, readFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { control } from './controls.mjs';
import { cases, protocolHash, protocolVersion } from './protocol.mjs';

// Each verification gets a fresh runner and an independent child process. The reference
// module never sees the judge and the host D tests never import the reference module.
const runner=join(import.meta.dirname,'run.mjs');
const repoRoot=resolve(import.meta.dirname,'../..');
const digest=file=>createHash('sha256').update(readFileSync(file)).digest('hex');
console.log('AF_PROTOCOL',JSON.stringify({protocolVersion,protocolHash,controls:digest(join(import.meta.dirname,'controls.mjs'))}));
const ids=['A','B','C','D'].flatMap(g=>[1,2,3,4,5].map(i=>g+i));
assert.deepEqual(cases.map(c=>c.id),ids);
for(const c of cases) test('离线自测 '+c.id+' '+c.name,()=>{
  const root=mkdtempSync(join(tmpdir(),'af-offline-'));
  const dir=join(root,'candidate');
  const isHost=!c.files;
  const args=[c.id,...(isHost?[]:[dir])];
  const run=(cmd,exit)=>{
    const r=spawnSync(process.execPath,[runner,cmd,...args],{cwd:root,encoding:'utf8',timeout:c.timeoutMs+15000,
      env:{...process.env,HOME:root,USERPROFILE:root,TMPDIR:root,TEMP:root,TMP:root,CI:'true',GIT_CONFIG_NOSYSTEM:'1',TZ:'UTC'}});
    assert.ifError(r.error);assert.equal(r.signal,null);assert.equal(r.status,exit,r.stdout+r.stderr);
    if(cmd==='init')return;
    const result=JSON.parse(r.stdout);
    assert.equal(result.status,exit);assert.equal(result.ok,exit===0);
    if(exit!==0 && !result.pending)assert.match(result.reason,/AssertionError/);
    return result;
  };
  try {
    if(isHost){
      assert.equal(c.test,undefined,'D 组不再引用 TS 内核测试');
      if(!c.rustTest){
        assert.equal(c.rustFile,null);
        const result=run('verify',1);
        assert.equal(result.pending,true);
        console.log('AF_HOST',JSON.stringify({id:c.id,rustFile:null,rustTest:null,status:'pending'}));
        return;
      }
      assert.ok(c.rustFile.startsWith('crates/kernel/'),c.rustFile);
      const full=join(repoRoot,c.rustFile);
      if(!existsSync(full)){
        const result=run('verify',1);
        assert.equal(result.pending,true);
        console.log('AF_HOST',JSON.stringify({id:c.id,rustFile:c.rustFile,rustTest:c.rustTest,status:'pending-merge'}));
        return;
      }
      const fnName=c.rustTest.split('::').at(-1);
      const source=readFileSync(full,'utf8');
      assert.ok(source.includes('fn '+fnName),`${c.rustFile} missing fn ${fnName}`);
      if(process.env.AF_BENCH_RUN_RUST==='1'){
        const result=run('verify',0);
        assert.match(result.reason,/test result: ok\. 1 passed; 0 failed; 0 ignored;/);
        assert.ok(result.reason.includes(c.rustTest),result.reason);
        console.log('AF_HOST',JSON.stringify({id:c.id,rustFile:c.rustFile,rustTest:c.rustTest,exit:result.status}));
      } else {
        console.log('AF_HOST',JSON.stringify({id:c.id,rustFile:c.rustFile,rustTest:c.rustTest,status:'verified-ref'}));
      }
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
