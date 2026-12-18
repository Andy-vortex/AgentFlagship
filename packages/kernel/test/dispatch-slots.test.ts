import test from 'node:test';
import assert from 'node:assert/strict';
import { ExecutionSlots } from '../src/supervisor/task-graph.js';
import { Orchestrator, type OrchestratorDeps } from '../src/supervisor/orchestrator.js';

const tick = () => new Promise<void>(resolve => setImmediate(resolve));
function fixture(ids: string[]) {
  const threads = new Map<string, any>();
  const policy = { workerCliOnly:true, workerConcurrency:3, preferFreeForWorkers:true };
  const repo = {
    getManagedRun: () => null, listProviders: () => [], getModelRoutingPolicy: () => policy,
    getThreadById: (id:string) => threads.get(id),
    updateThread: (id:string, patch:object) => Object.assign(threads.get(id), patch),
  };
  const kernel = new Orchestrator({repo, broadcast() {}} as unknown as OrchestratorDeps);
  // 仅替换执行和持久化边界，调度、路由、恢复与取消走真实逻辑。
  const scheduler = kernel as any;
  const active = new Map<string, () => void>();
  const starts: string[] = [];
  Object.assign(kernel, {
    getAgents: () => ids.map(id => ({ id, kind:'cli', installed:true, executablePath:'/fake', displayName:id, modelId:'test-free', roleTag:id==='qa'?'测试工程师':'' })),
    persistManagedRun() {}, async finishManagedRun(batch:any) { batch.feedbackEmitted = true; },
    runThreadLifecycle(tid:string, _agent:{id:string}, _cwd:string, _route:unknown, {run,task}:any) {
      starts.push(tid);
      return new Promise<void>(resolve => active.set(tid, () => {
        active.delete(tid);
        repo.updateThread(tid,{status:'DONE', receipt:{summary:`delivered ${tid}`}});
        run.commits.set(task.id,'a'.repeat(40)); resolve();
      }));
    },
  });
  function enqueue(sessionId:string, repository:string, count:number, lock?:string) {
    const tasks = Array.from({length:count}, (_,i) => ({id:String(i), agentId:'dev', role:i?'verify':'implement', dependsOn:i?['0']:[], writeScope:i?[]:['src'], executionSpec:'work',acceptanceCriteria:['ok']}));
    const run = { tasks, policy, supervisorId:'boss', threads:new Map(), states:new Map(), commits:new Map(), assessments:new Map(), locks:new Map(), integration:{repository,sourceRef:'b'.repeat(40)} };
    if (lock) run.locks.set('0',lock);
    for (const {id} of tasks) {
      const tid = `${sessionId}-${id}`;
      threads.set(tid,{id:tid, status:'PENDING', sessionId});
      run.threads.set(id,tid); run.states.set(id,'pending'); scheduler.threadRunIdMap.set(tid,sessionId);
    }
    scheduler.runBatches.set(sessionId,{sessionId, managed:run, userGoal:'goal'});
    scheduler.scheduleManagedRuns();
  }
  return { enqueue, threads, kernel, active, starts };
}

test('锁定成员离线可恢复、取消，绝不改派',async () => {
  const ids=['dev']; const f=fixture(ids);
  f.enqueue('a','repo',1,'locked'); f.enqueue('b','repo',1,'locked'); await tick();
  assert.equal(f.threads.get('a-0').status,'PENDING'); assert.match(f.threads.get('a-0').latestLine,/恢复/);
  await f.kernel.interveneThread('b-0',{action:'abort'}); await tick();
  ids.push('locked'); await f.kernel.interveneThread('a-0',{action:'resume'}); await tick();
  assert.deepEqual(f.starts,['a-0']); assert.equal(f.threads.get('a-0').agentId,'locked');
  assert.equal(f.threads.get('b-0').status,'FAILED'); f.active.get('a-0')!(); await tick();
});

test('同供应商跨工作区互斥，重复释放不会释放后继任务',()=>{
  const slots=new ExecutionSlots(); const release=slots.tryAcquire('repo','one',3,'provider')!;
  assert.equal(slots.tryAcquire('else','two',3,'provider'),undefined);
  release(); const next=slots.tryAcquire('else','two',3,'provider')!; release();
  assert.ok(slots.isBusy('three','provider')); next(); assert.ok(!slots.isBusy('three','provider'));
});

test('验证角色优先，执行单含前置交付摘要与准确 SHA',async()=>{
  const f=fixture(['dev','qa']); f.enqueue('a','repo',2); await tick(); f.active.get('a-0')!(); await tick();
  const th=f.threads.get('a-1'); assert.equal(th.agentId,'qa');
  for(const text of ['verify','delivered a-0','a'.repeat(40),'b'.repeat(40),'1:1','只读']) assert.ok(th.executionSpec.includes(text),text);
  f.active.get('a-1')!(); await tick();
});

for (const size of [1,8]) test(`三个会话两个工作区各调度 12 项，成员数 ${size}`,async()=>{
  const f=fixture(Array.from({length:size},(_,i)=>`worker${i}`));
  for(const id of ['a','b','c']) f.enqueue(id,id==='c'?'other':'shared',12);
  await tick(); let peak=0;
  while(f.active.size && f.starts.length<=36) {
    const tids=[...f.active.keys()]; peak=Math.max(peak,tids.length);
    assert.ok(tids.length<=6); assert.equal(new Set(tids.map(id=>f.threads.get(id).agentId)).size,tids.length);
    for(const re of [/^[ab]/,/^c/]) assert.ok(tids.filter(id=>re.test(id)).length<=3);
    for(const finish of [...f.active.values()]) finish(); await tick();
  }
  assert.equal(peak,Math.min(size,6)); assert.equal(new Set(f.starts).size,36); assert.equal(f.starts.length,36);
});

test('执行单末尾要求在当前工作树回读交付，明确只读的任务不能要求写入', async () => {
  const f = fixture(['dev', 'qa']);
  f.enqueue('proof', 'repo', 2);
  await tick();
  const spec = f.threads.get('proof-0').executionSpec;
  assert.ok(spec.indexOf('work') >= 0 && spec.indexOf('[交付前核对]') > spec.indexOf('work'));
  assert.match(spec, /当前工作树.*回读.*实际改动/);
  assert.match(spec, /未写入.*阻塞/);
  f.active.get('proof-0')!();
  await tick();
  const readOnly = f.threads.get('proof-1').executionSpec;
  assert.match(readOnly, /只读，不修改文件/);
  assert.doesNotMatch(readOnly, /交付前核对/);
  f.active.get('proof-1')!();
  await tick();
});
