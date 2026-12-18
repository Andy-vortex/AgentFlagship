import { strict as assert } from 'node:assert';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { cliRoles } from '@agent-office/shared';
import { BUILTIN_CLI_LIST } from '../src/scanner/cli-scanner.js';
import { collectDiff, matchesDiff, readableDiff, splitDiff } from '../src/supervisor/coverage.js';
import { preflight } from '../src/supervisor/preflight.js';

test('AF12: capability is never inferred from installation alone',()=>{
  assert.equal(new Set(BUILTIN_CLI_LIST.map(c=>c.id)).size,24);
  for (const {id} of BUILTIN_CLI_LIST) {
    const roles = cliRoles({id,installed:false});
    assert.ok(!Object.values(roles).includes('已适配'));
    const scanned = cliRoles({id,installed:true,scannedAt:1,version:'0.0'});
    assert.equal(scanned.review==='已适配',id==='claude');
    assert.equal(scanned.plan,scanned.review);
    assert.equal(scanned.check,scanned.write);
  }
  assert.equal(cliRoles({id:'goose',installed:true,scannedAt:1}).write,'未适配');
});

test('AF14–15: byte boundary, missing, foreign, swapped or damaged block',()=>{
  for (const n of [65535,65536,65537]) assert.equal(readableDiff(Buffer.alloc(n,65)),n<=65536);
  const data = Buffer.alloc(65537,65);
  const blocks = splitDiff('A',data);
  assert.equal(matchesDiff('A',data,blocks),true);
  for (const changed of [blocks.slice(1),[blocks[1],blocks[0],blocks[2]],
    [splitDiff('B',data)[0],...blocks.slice(1)], [...blocks,blocks[2]]]) {
    assert.equal(matchesDiff('A',data,changed),false);
  }
  data[0]++;
  assert.equal(matchesDiff('A',data,blocks),false);
});

test('AF11–15: git rename, binary, huge file and lock drift stay blocked',async t=>{
  const cwd = mkdtempSync(join(tmpdir(),'af-inventory-'));
  t.after(()=>rmSync(cwd,{recursive:true,force:true}));
  const git = (...args:string[])=>execFileSync('git',args,{cwd,encoding:'utf8'}).trim();
  const commit = () => {
    git('add','.');
    git('-c','user.name=Fixture','-c','user.email=test@example.invalid','commit','-qm','test');
    return git('rev-parse','HEAD');
  };
  git('init','-q');
  git('config','core.autocrlf','false');
  git('config','core.eol','lf');
  writeFileSync(join(cwd,'package.json'),'{"scripts":{"test":"node test"}}');
  writeFileSync(join(cwd,'package-lock.json'),'{"lockfileVersion":3,"packages":{"":{}}}');
  writeFileSync(join(cwd,'a file'),'renamed');
  const base=commit();
  renameSync(join(cwd,'a file'),join(cwd,'renamed'));
  writeFileSync(join(cwd,'image'),Buffer.from([0,1,2]));
  const sha=commit();
  assert.equal((await preflight(cwd,base,sha)).eligible,true);
  const {coverage,diff}=await collectDiff(cwd,base,sha,[]);
  assert.equal(coverage.files.find(f=>f.from==='a file')?.name,'renamed');
  assert.equal(coverage.files.find(f=>f.binary)?.bytes,3);
  assert.equal(diff.truncated,true);
  writeFileSync(join(cwd,'package-lock.json'),'{}');
  writeFileSync(join(cwd,'big'),Buffer.alloc(5*1024*1024,65));
  const next=commit();
  assert.equal((await preflight(cwd,base,next)).eligible,false);
  const large=await collectDiff(cwd,base,next,[]);
  assert.equal(large.diff.truncated,true);
  assert.equal(large.coverage.files.find(f=>f.name==='big')?.bytes,5*1024*1024);
});
