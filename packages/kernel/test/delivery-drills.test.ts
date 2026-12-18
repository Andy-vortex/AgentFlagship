import assert from 'node:assert/strict';
import { createHash, randomUUID } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import test, { type TestContext } from 'node:test';
import { lab, request, task, waitFor } from './support/delivery-lab.js';

const routes = ['resume', 'restart', 'manual', 'draft-new', 'draft-tracked'] as const;
type Route = typeof routes[number];

async function drill(t: TestContext, route: Route, round: number) {
  const f = lab(t);
  const nonce = randomUUID();
  const head = () => f.git('rev-parse','HEAD');
  const history = () => f.git('reflog','show','--format=%H','main');
  const draft = join(f.dir,route==='draft-tracked'?'notes.txt':'draft.txt');
  const original = 'notes ' + nonce + '\n';
  const bytes = Buffer.from('本地草稿\r\n' + nonce + '\n \t');
  writeFileSync(join(f.dir,'notes.txt'),original);
  writeFileSync(join(f.dir,'package.json'),JSON.stringify({name:'drill',scripts:{test:'node check.cjs'}}));
  // The project's own check reads its checkout, which has CRLF files where Git converts line endings.
  writeFileSync(join(f.dir,'check.cjs'),['api','docs'].map(id=>
    "require('node:assert/strict').equal(require('node:fs').readFileSync('"+id+".txt','utf8').replace(/\\r\\n/g,'\\n'),'"+id+" verified\\n');").join('\n'));
  const base = await f.begin([task('api'),task('docs',['docs.txt'],['api'])],true);
  await waitFor(()=>f.repo.listThreadsBySession(f.session).find(row=>row.latestLine?.includes('等待指定成员')),'停在已交付接口后');
  const saved = f.snapshot().attempts?.[0];
  assert.ok(saved?.after); assert.deepEqual(f.calls,['api']); assert.deepEqual(f.reviews,[]);
  const baselineHistory = history();
  const start = performance.now();
  await f.restart();
  const p = await f.preview();
  assert.equal(p.tasks[0].status,'reuse'); assert.ok(p.actions.includes('reassign'));
  await f.confirm({...request(p,'reassign'),taskId:'docs',agentId:'worker2'});
  if (route==='restart') await f.restart();
  const resume = request(await f.preview(),'resume');
  const pair = await Promise.all([f.confirm(resume),f.confirm(resume)]);
  assert.deepEqual(pair.map(r=>r.duplicate).sort(),[false,true]);
  await assert.rejects(f.confirm({...resume,idempotencyKey:'outdated'}));
  await f.feedback();
  const reviewed = await f.preview();
  const sha = reviewed.expectedSha;
  assert.ok(sha && sha!==base && sha!==saved.after && reviewed.actions.includes('publish'),JSON.stringify(reviewed));
  assert.equal(f.snapshot().phase,'REVIEWED'); assert.equal(f.snapshot().review?.sha,sha);
  assert.equal(f.cards().length,0); assert.equal(history(),baselineHistory); assert.equal(head(),base);
  assert.deepEqual(f.snapshot().attempts?.[0],saved);
  const publish = request(reviewed,'publish');
  const hasDraft = route.startsWith('draft-');
  if (hasDraft) {
    writeFileSync(draft,bytes);
    await assert.rejects(f.confirm(publish));
    assert.equal(head(),base); assert.equal(f.cards().length,0);
    assert.deepEqual(readFileSync(draft),bytes);
  }
  if (route === 'resume' || route === 'restart') {
    await f.confirm(publish);
    await f.restart();
    assert.equal((await f.confirm(publish)).duplicate,true);
  } else {
    await f.restart();
    const check = {candidate:sha,revision:f.snapshot().revision};
    if (hasDraft) {
      await assert.rejects(f.check(check),/草稿/);
      assert.deepEqual(readFileSync(draft),bytes);
      // The user's own stash keeps the draft's mixed line endings as they are, on every system.
      f.git('-c','core.autocrlf=false','stash','push','-u','-m','manual draft '+nonce);
    }
    await assert.rejects(f.check(check),/基线/);
    assert.equal(f.cards().length,0); assert.equal(history(),baselineHistory);
    f.git('merge','--ff-only',sha);
    const result=await Promise.all([f.check(check),f.check(check)]);
    assert.deepEqual(result.map(r=>r.duplicate).sort(),[false,true]);
    if (hasDraft) f.git('-c','core.autocrlf=false','stash','pop');
    await f.restart();
    assert.equal((await f.check(check)).duplicate,true);
  }
  assert.equal(f.snapshot().phase,'PUBLISHED'); assert.equal(f.snapshot().candidateSha,sha);
  assert.equal(head(),sha); assert.equal(history(),sha+'\n'+baselineHistory);
  for (const id of ['api','docs']) {
    assert.equal(f.show(sha+':'+id+'.txt'),id+' verified\n');
    assert.equal(readFileSync(join(f.dir,id+'.txt'),'utf8').replace(/\r\n/g,'\n'),id+' verified\n');
  }
  if (hasDraft) assert.deepEqual(readFileSync(draft),bytes);
  if (route!=='draft-tracked') assert.equal(readFileSync(join(f.dir,'notes.txt'),'utf8'),original);
  assert.deepEqual(f.calls,['api','docs']); assert.deepEqual(f.reviews,[sha]);
  assert.equal(f.snapshot().attempts?.length,2);
  const cards=f.cards(); assert.equal(cards.length,1); assert.equal(cards[0].planPayload?.status,'PENDING');
  assert.equal(cards[0].planPayload?.previousStageSha,sha);
  const elapsedMs=Math.ceil(performance.now()-start);
  assert.ok(elapsedMs<=120000,'超过 2 分钟');
  return {route,round,elapsedMs,base,reused:saved.after,candidate:sha,target:head(),calls:f.calls,reviews:f.reviews,
    cards:cards.length,headUpdates:history().split('\n').length-baselineHistory.split('\n').length,
    draftSha256:hasDraft?createHash('sha256').update(readFileSync(draft)).digest('hex'):null};
}

for (let i=1;i<=6;i++) for (const route of routes) {
  test('接续演练 '+route+' '+i+'/6',{timeout:180000},async t=>{
    const evidence = await drill(t,route,i);
    console.log('AF_DRILL',JSON.stringify(evidence));
  });
}
test('压力 · 重启后保留草稿并手工快进',{timeout:180000},async t=>{
  const result=await drill(t,'draft-tracked',0);
  console.log('AF_STRESS',JSON.stringify({...result,scenario:'draft',humanMinutes:null,branchLookups:null}));
});
