import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import assert from 'node:assert/strict';
import { cases, protocolHash, schedule, report, nextTrial } from './protocol.mjs';

const dir=import.meta.dirname;
const [cmd,arg,target]=process.argv.slice(2);
const lookup=id=>{
  const c=cases.find(x=>x.id===id);
  if(!c)throw Error('Unknown case');
  return c;
};
function seed(c,folder){
  if(!c.files || existsSync(folder))throw Error('需要全新的实现题目录');
  mkdirSync(folder);
  for(const [file,body] of Object.entries(c.files))writeFileSync(join(folder,file),body,{flag:'wx'});
  if(c.id==='C5'){
    const git=(...args)=>{
      const r=spawnSync('git',['-c','user.name=Fixture','-c','user.email=bench@example.invalid',...args],{cwd:folder});
      if(r.status!==0)throw Error('Git fixture init failed');
    };
    git('init','-q');
    git('config','core.autocrlf','false');git('config','core.eol','lf');
    const file=join(folder,'main.mjs');
    writeFileSync(file,c.files['main.mjs'].replace('p+(p>=','p*q+(p*q>='));
    git('add','.');git('commit','-qm','Keep free shipping');
    writeFileSync(file,c.files['main.mjs']);git('commit','-qam','Quantity regression');
  }
}
function check(c,folder){
  if(!c.files){
    const repoRoot=resolve(dir,'../..');
    if(!c.rustTest){
      return {ok:false,status:1,pending:true,reason:'Rust 等价单测尚未补齐（详见 scripts/bench/README.md）'};
    }
    if(c.rustFile && !existsSync(join(repoRoot,c.rustFile))){
      return {ok:false,status:1,pending:true,reason:'等待上游分支合入测试文件：'+c.rustFile};
    }
    const targetArgs=c.rustFile?.startsWith('crates/kernel/tests/')
      ? ['--test',c.rustFile.slice('crates/kernel/tests/'.length).replace(/\.rs$/,'')]
      : ['--bin','agentflagship-kernel'];
    const r=spawnSync('cargo',['test','--locked','-p','agentflagship-kernel',...targetArgs,'--','--exact',c.rustTest],{
      cwd:repoRoot,encoding:'utf8',timeout:c.timeoutMs,
      env:{...process.env,CI:'true',TZ:'UTC',GIT_CONFIG_NOSYSTEM:'1',CARGO_TERM_COLOR:'never'},
    });
    const out=r.stdout??'';
    const ok=r.status===0
      && /test result: ok\. [1-9]\d* passed; 0 failed; 0 ignored;/.test(out)
      && out.includes('test '+c.rustTest+' ... ok');
    return {ok,status:r.status,reason:ok?out.slice(-350):(r.error?.message||r.signal||r.stderr?.slice(0,300)||out.slice(-350))};
  }
  const args=[join(dir,'judge.mjs'),c.id,resolve(folder)];
  const r=spawnSync(process.execPath,args,{cwd:folder,encoding:'utf8',timeout:c.timeoutMs,
    env:{PATH:process.env.PATH,HOME:process.env.HOME,USERPROFILE:process.env.USERPROFILE,CI:'true',TZ:'UTC',GIT_CONFIG_NOSYSTEM:'1'}});
  const ok=r.status===0 && r.stdout.trim().endsWith('ACCEPTED '+c.id);
  return {ok,status:r.status,reason:r.error?.message||r.signal||r.stderr?.slice(0,300)||r.stdout?.slice(-350)};
}
const print=x=>console.log(JSON.stringify(x,null,2));
if(cmd==='template')print(schedule(arg));
else if(cmd==='next')print(nextTrial(JSON.parse(readFileSync(arg))));
else if(cmd==='summary')print(report(JSON.parse(readFileSync(arg))));
else if(cmd==='init')seed(lookup(arg),target);
else if(cmd==='verify'){
  const result=check(lookup(arg),target);
  print(result);if(!result.ok)process.exitCode=1;
}else if(cmd==='smoke'){
  // Only controls are executed. These are never counted as model outcomes.
  const controls={
    A1:"l=>l==='zh'?{save:'提交',cancel:'取消'}:{save:'Save',cancel:'Cancel'}",
    B1:"q=>{const query=Object.fromEntries(['city','tag'].filter(k=>q[k]).map(k=>[k,q[k]]));return {query,labels:Object.values(query)}}",
    C1:"()=>{let n=1;return {book:async()=>n>0?!!n--:false,remaining:()=>n}}",
  };
  const tmp=mkdtempSync(join(tmpdir(),'af-control-'));
  try {
    for(const [id,solution] of Object.entries(controls)){
      const c=lookup(id),folder=join(tmp,id);
      seed(c,folder);
      const weak=check(c,folder);
      assert.equal(weak.status,1);assert.match(weak.reason,/AssertionError/);
      writeFileSync(join(folder,'main.mjs'),'export default '+solution);
      const strong=check(c,folder);assert.ok(strong.ok,strong.reason);
      console.log('CONTROL',id,'weak rejected, reference accepted');
    }
    console.log('No model calls. Protocol SHA256:',protocolHash);
  } finally {rmSync(tmp,{recursive:true,force:true});}
}else throw Error('smoke | init ID NEW_DIR | verify ID [DIR] | template pilot|full | summary FILE');
