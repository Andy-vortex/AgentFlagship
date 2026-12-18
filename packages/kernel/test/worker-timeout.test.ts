import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test, { type TestContext } from 'node:test';
import type { AgentInfo, ProposedTask } from '@agent-office/shared';
import { initDatabase } from '../src/db/database.js';
import { KernelRepository } from '../src/db/repository.js';
import { PtyManager } from '../src/pty/pty-manager.js';
import { WorktreeManager } from '../src/pty/worktree-manager.js';
import { Orchestrator, type OrchestratorDeps } from '../src/supervisor/orchestrator.js';

const git = (cwd: string, ...args: string[]) =>
  execFileSync('git', args, {cwd, encoding:'utf8', stdio:['ignore','pipe','pipe']}).trim();
// 已结束但尚未被回收的僵尸进程不算存活。
const alive = (pid: number) => {
  try { process.kill(pid, 0); } catch { return false; }
  try { return !/^\d+ \(.*\) Z/.test(readFileSync(`/proc/${pid}/stat`, 'utf8')); } catch { return process.platform !== 'linux'; }
};

// 真实的本机 CLI 替身：忽略 SIGTERM/SIGHUP，并留下同样忽略这些信号的孙进程，一直不退出。
async function fixture(t: TestContext, workerTimeoutSeconds: number) {
  const cwd = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'agentflagship-timeout-')));
  const pids: number[] = [];
  const oldHome = process.env.HOME, oldUserProfile = process.env.USERPROFILE;
  process.env.HOME = process.env.USERPROFILE = cwd;
  const repoPath = path.join(cwd, 'repo'); mkdirSync(repoPath);
  git(repoPath,'init','-b','main'); git(repoPath,'config','user.name','Fixture'); git(repoPath,'config','user.email','fixture@example.test');
  writeFileSync(path.join(repoPath,'README.md'), 'fixture\n');
  git(repoPath,'add','.'); git(repoPath,'commit','-m','fixture');
  const calls = path.join(cwd, 'calls'), grandchild = path.join(cwd, 'grandchild');
  const cli = path.join(cwd, 'stubborn-cli');
  writeFileSync(cli, `#!/bin/sh
trap '' TERM HUP
echo $$ >> '${calls}'
sh -c "trap '' TERM HUP; echo \\$\\$ > '${grandchild}'; exec sleep 300" &
while :; do sleep 1; done
`);
  chmodSync(cli, 0o755);

  const db = initDatabase(':memory:');
  const repo = new KernelRepository(db);
  const policy = repo.getModelRoutingPolicy.bind(repo);
  repo.getModelRoutingPolicy = () => ({...policy(), workerTimeoutSeconds});
  const session = repo.createSession({}, repoPath, 'supervisor');
  const ptyManager = new PtyManager({ killGraceMs: 300 });
  const released: Array<{at:number; alive:boolean[]}> = [];
  const readPids = () => [
    ...(existsSync(calls) ? readFileSync(calls,'utf8').trim().split('\n').map(Number) : []),
    ...(existsSync(grandchild) ? [Number(readFileSync(grandchild,'utf8'))] : []),
  ];
  const orchestrator = new Orchestrator({repo, worktreeManager:new WorktreeManager(), ptyManager,
    uploadManager:{formatAttachmentsForCli:()=>''},
    scanner:{setAgentRuntimeOverlay(_id: string, overlay: unknown) {
      if (overlay === null) released.push({at:Date.now(), alive:readPids().map(alive)});
    }}, broadcast() {}, getSupervisorMcpConfigPath:()=>undefined} as unknown as OrchestratorDeps);
  const agent = (id: string): AgentInfo => ({ id, name:id, displayName:id, installed:true, isSupervisor:id==='supervisor',
    kind:'cli', status:'IDLE', progress:0, modelId:'test-free', executablePath: id === 'supervisor' ? '/unit-test-cli' : cli });
  Object.assign(orchestrator, {getAgents:()=>['worker1','supervisor'].map(agent), broadcastAgentsUpdated() {}, listPrerequisiteSkills:()=>[]});
  t.after(async () => {
    // 无论断言结果如何都清理进程与目录。
    for (const pid of [...pids, ...readPids()]) for (const target of [-pid, pid]) { try { process.kill(target, 'SIGKILL'); } catch { /* 已退出 */ } }
    await orchestrator.shutdown(); db.close();
    if (oldHome === undefined) delete process.env.HOME; else process.env.HOME = oldHome;
    if (oldUserProfile === undefined) delete process.env.USERPROFILE; else process.env.USERPROFILE = oldUserProfile;
    rmSync(cwd, {force:true, recursive:true});
  });

  const task: ProposedTask = {id:'api', agentId:'worker1', title:'api', executionSpec:'Create requested files',
    targetFiles:['api.txt'], writeScope:['api.txt'], role:'implement', acceptanceCriteria:['Finish api'], dependsOn:[]};
  const plan = await orchestrator.proposeExecutionPlan({sessionId:session.id, planMarkdown:'超时回归', proposedTasks:[task]});
  await orchestrator.approvePlan(session.id, {planId:plan.planId});
  const thread = async () => {
    for (let i = 0; i < 1000; i++) {
      const th = repo.listThreadsBySession(session.id).find(x => x.title === 'api');
      if (th && released.length && (th.status === 'FAILED' || th.status === 'DONE')) return th;
      await new Promise(r => setTimeout(r, 20));
    }
    assert.fail(JSON.stringify(repo.listThreadsBySession(session.id).map(th=>[th.title, th.status, th.latestLine])));
  };
  return { repo, orchestrator, session, plan, released, calls, thread, readPids, pids };
}

const SKIP = process.platform === 'win32';

test('执行超时记为超时而不是用户终止；等进程组真实退出后才释放工位', {timeout:30_000, skip:SKIP}, async t => {
  const { repo, plan, released, calls, thread, readPids, pids } = await fixture(t, 1);
  const th = await thread();
  pids.push(...readPids());

  assert.equal(released.length, 1);
  assert.ok(released[0].alive.length >= 2, '应记录到子进程与孙进程');
  assert.deepEqual(released[0].alive, released[0].alive.map(() => false), '释放工位时子进程与孙进程都应已结束');
  assert.equal(readFileSync(calls,'utf8').trim().split('\n').length, 1, '超时按既定策略不返工');
  assert.ok(th.maxAttempts > 1, '不返工来自超时策略，而不是尝试次数用尽');
  assert.equal(th.status, 'FAILED');
  assert.match(th.receipt?.summary ?? '', /达到 1s 超时上限/);
  assert.doesNotMatch(th.receipt?.summary ?? th.latestLine ?? '', /用户手动终止|未确认退出/);
  const run = repo.getManagedRun(`run_${plan.planId}`)!;
  const [attempt] = run.attempts ?? [];
  assert.equal(attempt.exitCode, 1);
  assert.ok(attempt.exitedAt);
  assert.equal(attempt.checkpoint, undefined, '超时不当作 CLI 崩溃断点');
  assert.equal(run.calls?.find(c => c.role === 'worker')?.status, 'failed');
});

test('用户终止同样等进程组真实退出后才释放工位', {timeout:30_000, skip:SKIP}, async t => {
  const { repo, orchestrator, session, released, thread, readPids, pids } = await fixture(t, 0);
  let id = '';
  for (let i = 0; i < 1000 && !id; i++) {
    const th = repo.listThreadsBySession(session.id).find(x => x.title === 'api' && x.status === 'RUNNING');
    if (th && readPids().length >= 2) id = th.id;
    else await new Promise(r => setTimeout(r, 20));
  }
  assert.ok(id, '执行成员未启动');
  await orchestrator.interveneThread(id, {action:'abort'});
  assert.equal(released.length, 0, '请求终止后不应立即释放工位');
  const th = await thread();
  pids.push(...readPids());
  assert.deepEqual(released[0].alive, released[0].alive.map(() => false), '释放工位时子进程与孙进程都应已结束');
  assert.equal(th.status, 'FAILED');
  assert.match(th.receipt?.summary ?? '', /用户手动终止/);
});

test('收不到执行状态时不把未知退出当作成功', async t => {
  const db = initDatabase(':memory:');
  t.after(() => db.close());
  const repo = new KernelRepository(db);
  const session = repo.createSession({}, os.tmpdir(), 'supervisor');
  const orchestrator = new Orchestrator({repo, worktreeManager:new WorktreeManager(), scanner:{setAgentRuntimeOverlay() {}},
    broadcast() {}, getSupervisorMcpConfigPath:()=>undefined} as unknown as OrchestratorDeps);
  Object.assign(orchestrator, {listPrerequisiteSkills:()=>[]});
  const thread = repo.createThread({sessionId:session.id, agentId:'worker1', agentName:'worker1', title:'说明', status:'RUNNING',
    progress:50, executionSpec:'回答问题', targetFiles:[], attachments:[], attempt:1, maxAttempts:3,
    logSnapshot:'已完成说明，结论如下：这是一段足够长的可核对输出文本，用于交付核验。'});
  const receipt = await (orchestrator as unknown as {collectExecutionReceipt(i:{threadId:string}, c:boolean): Promise<{status:string; summary:string}>})
    .collectExecutionReceipt({threadId:thread.id}, false);
  assert.equal(receipt.status, 'FAILED');
  assert.match(receipt.summary, /未取得执行器退出状态/);
});
