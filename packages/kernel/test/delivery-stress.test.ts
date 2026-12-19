import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';
import { lab, request, task } from './support/delivery-lab.js';
import { projectDelivery } from '../src/supervisor/delivery.js';
import { defaultNpmCache } from '../src/supervisor/preflight.js';
import { npmCommand } from '../src/supervisor/run-review.js';

// The reviewer double requests a field rename. Actual package scripts must validate each revision.
test('压力 · 改契约时重跑依赖消费者与全部检查，保留独立文档',{timeout:120000},async t=>{
  const f=lab(t,['test','typecheck']);
  const help='独立帮助，不属于接口契约。\n';
  writeFileSync(join(f.dir,'package.json'),JSON.stringify({name:'contract',scripts:{
    test:'node check.cjs value',typecheck:'node check.cjs shape'}}));
  writeFileSync(join(f.dir,'check.cjs'),[
    "const assert = require('node:assert/strict');",
    "const response = require('./api.cjs');",
    "const consume = require('./consumer.cjs');",
    "if (process.argv[2]==='value') { assert.equal(consume(response),2); assert.equal(consume({left:7}),7); }",
    "else { assert.equal(typeof (response.available ?? response.left),'number'); assert.equal(Object.keys(response).length,1); }",
  ].join('\n'));
  f.adapters.deliver=(id,dir,n)=>{
    const code: Record<string,string>={
      api:n===1?'module.exports={left:2};':'module.exports={available:2};',
      consumer:n===1?'module.exports=r=>r.left;':'module.exports=r=>r.available??r.left;',
      help,
    };
    if (id==='consumer') assert.match(readFileSync(join(dir,'api.cjs'),'utf8'),n===1?/left/:/available/);
    writeFileSync(join(dir,id+(id==='help'?'.md':'.cjs')),code[id]);
  };
  const preflights: string[][]=[];
  f.adapters.rework=(_sha,n)=>{
    preflights.push(f.snapshot().preflight?.results?.map(r=>r.name+':'+r.status)??[]);
    return n===1?'api':undefined;
  };
  await f.begin([task('api',['api.cjs']),task('consumer',['consumer.cjs'],['api']),task('help',['help.md'])]);
  await f.feedback();
  const run=f.snapshot();
  assert.equal(run.phase,'PUBLISHED',run.summary);
  assert.equal(f.reviews.length,2);
  assert.equal(new Set(f.reviews).size,2);
  assert.deepEqual(preflights, [['test:passed','typecheck:passed'],['test:passed','typecheck:passed']]);
  assert.deepEqual(f.calls.slice().sort(),['api','api','consumer','consumer','help']);
  assert.deepEqual(run.impact?.[0]?.downstream,['consumer']);
  assert.equal(run.impact?.[0]?.sha,f.reviews[0]);
  assert.equal(f.git('rev-parse','HEAD'),f.reviews[1]);
  assert.deepEqual(run.review?.checks?.slice().sort(),['test','typecheck']);
  for (const sha of f.reviews) assert.equal(f.show(sha+':help.md'),help);
  assert.equal(readFileSync(join(f.dir,'help.md'),'utf8').replace(/\r\n/g,'\n'),help);
  // Negative control: run the unchanged old consumer against the new response.
  const old=f.git('show',f.reviews[0]+':consumer.cjs');
  const oldFile=join(f.root,'old.cjs'); writeFileSync(oldFile,old);
  const probe=(script:string)=>execFileSync(process.execPath,['-e',
    "const consume=require(process.argv[1]); const response=require('./api.cjs');"+
    "require('node:assert/strict').deepEqual(response,{available:2});"+
    "require('node:assert/strict').equal(consume(response),2);"+
    "require('node:assert/strict').equal(consume({available:0,left:7}),0);",script],
    {cwd:f.dir,encoding:'utf8',stdio:'pipe'});
  assert.throws(()=>probe(oldFile),/AssertionError/);
  probe('./consumer.cjs');
  console.log('AF_STRESS',JSON.stringify({scenario:'contract',calls:f.calls,reviewed:f.reviews,
    checks:run.preflight?.results,preflights,downstream:run.impact?.[0]?.downstream,oldConsumerRejected:true}));
});

test('压力 · 候选缺依赖时保留代码，拒绝自动安装，显式离线准备后同 SHA 重验',{timeout:120000},async t=>{
  const f=lab(t);
  const name='af-local-stress';
  const pkg={name,version:'1.0.0'};
  const pack=join(f.root,'package'); mkdirSync(pack);
  writeFileSync(join(pack,'package.json'),JSON.stringify(pkg));
  writeFileSync(join(pack,'index.js'),'module.exports=42;');
  // Cache the package where the kernel's offline preparation looks for it.
  // Fixture setup, not a measured limit: on the Windows runner npm (through cmd.exe) can take
  // well over 15 s to exit after the package is already written (CI run 50421214335 timed out
  // with af-local-stress-1.0.0.tgz on stdout), so it gets 60 s. The test's own 120 s is unchanged.
  const npm=(...args:string[])=>{
    const command=npmCommand(args);
    return execFileSync(command.file,command.args,{cwd:pack,encoding:'utf8',timeout:60000,windowsVerbatimArguments:command.windowsVerbatimArguments,
      env:{PATH:process.env.PATH,HOME:f.root,USERPROFILE:f.root,npm_config_cache:defaultNpmCache(),
        npm_config_offline:'true',npm_config_ignore_scripts:'true',npm_config_update_notifier:'false'}});
  };
  const filename=name+'-1.0.0.tgz'; npm('pack','--silent');
  const integrity='sha512-'+createHash('sha512').update(readFileSync(join(pack,filename))).digest('base64');
  const manifest={name:'prepared',devDependencies:{[name]:'1.0.0'},scripts:{test:'node check.cjs'}};
  writeFileSync(join(f.dir,'package.json'),JSON.stringify(manifest));
  writeFileSync(join(f.dir,'package-lock.json'),JSON.stringify({lockfileVersion:3,packages:{
    '':{name:manifest.name,devDependencies:manifest.devDependencies},
    ['node_modules/'+name]:{version:pkg.version,integrity,resolved:'https://registry.npmjs.org/'+name+'/-/'+filename},
  }}));
  writeFileSync(join(f.dir,'.gitignore'),'node_modules/\n');
  writeFileSync(join(f.dir,'check.cjs'),"const n=require('af-local-stress');require('node:assert/strict').equal(n,42);"+
    "require('node:assert/strict').equal(require('node:fs').readFileSync('api.txt','utf8').replace(/\\r\\n/g,'\\n'),'api verified\\n')");
  const base=await f.begin([task('api')]); await f.feedback();
  const run=f.snapshot(), sha=run.candidateSha!;
  assert.equal(projectDelivery(run).reason,'MISSING_DEPENDENCY',run.summary);
  assert.equal(run.preflight?.results?.[0]?.status,'missing');
  assert.deepEqual(f.calls,['api']); assert.deepEqual(f.reviews,[]);
  const initial=await f.preview(); assert.ok(initial.actions.includes('prepare'));
  // Decline by doing nothing. Opening the preview and restarting must not install or re-dispatch.
  await f.restart();
  const p=await f.preview(); assert.equal(p.expectedSha,sha);
  assert.equal(f.git('rev-parse','HEAD'),base);
  assert.equal(existsSync(join(run.candidatePath!,'node_modules')),false);
  assert.deepEqual(f.calls,['api']); assert.deepEqual(f.reviews,[]);
  const req=request(p,'prepare'); await assert.rejects(f.confirm({...req,expectedSha:base}));
  // The same commit succeeds with a prepared environment. Keep this control outside the target worktree.
  const prepared=join(f.root,'prepared'); f.git('clone','--local','--quiet','--config','core.autocrlf=false','--config','core.eol=lf',f.dir,prepared);
  const ctl=(...args:string[])=>execFileSync('git',args,{cwd:prepared,encoding:'utf8',stdio:'pipe'}).trim();
  ctl('checkout','--detach',sha); assert.equal(ctl('rev-parse','HEAD'),sha);
  const mod=join(prepared,'node_modules',name); mkdirSync(mod,{recursive:true});
  writeFileSync(join(mod,'index.js'),readFileSync(join(pack,'index.js')));
  execFileSync(process.execPath,['check.cjs'],{cwd:prepared});
  npm('cache','add','./'+filename);
  await f.confirm(req); await f.feedback(1);
  const after=f.snapshot();
  assert.equal(after.phase,'REVIEWED',after.summary); assert.equal(after.review?.sha,sha);
  assert.deepEqual(after.preflight?.results,[{name:'test',exitCode:0,status:'passed'}]);
  assert.equal((await f.confirm(req)).duplicate,true);
  assert.deepEqual(f.calls,['api']); assert.deepEqual(f.reviews,[sha]); assert.equal(after.attempts?.length,1);
  assert.equal(f.git('rev-parse','HEAD'),base); assert.equal(f.cards().length,0);
  for(const dir of [f.dir,after.candidatePath!]) assert.equal(existsSync(join(dir,'node_modules')),false);
  console.log('AF_STRESS',JSON.stringify({scenario:'environment',candidate:sha,prepared:ctl('rev-parse','HEAD'),
    target:base,initial:run.preflight?.results,verified:after.preflight?.results,calls:f.calls,reviews:f.reviews}));
});
