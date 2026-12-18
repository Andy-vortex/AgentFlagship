import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, statSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test, { type TestContext } from 'node:test';
import type { AgentInfo, ProposedTask } from '@agent-office/shared';
import { initDatabase } from '../src/db/database.js';
import { KernelRepository } from '../src/db/repository.js';
import { groupMembers, processesInside, readCommand } from '../src/pty/process-probe.js';
import { PtyManager, type ExitUnconfirmedInfo, type PtyManagerOptions } from '../src/pty/pty-manager.js';
import { RunIntegration } from '../src/pty/run-integration.js';
import { WorktreeManager } from '../src/pty/worktree-manager.js';
import { WorktreeQuarantine, appSettingsQuarantineStore, type QuarantineStore } from '../src/pty/worktree-quarantine.js';
import { Orchestrator, type OrchestratorDeps } from '../src/supervisor/orchestrator.js';

const posix = process.platform !== 'win32';
const SKIP = !posix;
const sleep = (ms: number) => new Promise(r => setTimeout(r, ms));
const git = (cwd: string, ...args: string[]) =>
  execFileSync('git', args, {cwd, encoding:'utf8', stdio:['ignore','pipe','pipe']}).trim();
// 已结束但尚未被回收的僵尸进程不算存活。
const alive = (pid: number) => {
  try { process.kill(pid, 0); } catch { return false; }
  if (process.platform === 'linux') {
    try { return !/^\d+ \(.*\) Z/.test(readFileSync(`/proc/${pid}/stat`, 'utf8')); } catch { return false; }
  }
  try {
    const stat = execFileSync('ps', ['-o', 'stat=', '-p', String(pid)], {encoding:'utf8', stdio:['ignore','pipe','ignore']}).trim();
    return stat !== '' && !stat.startsWith('Z');
  } catch { return false; }
};
const waitFor = async (what: string, ok: () => boolean, ms = 15_000) => {
  for (const end = Date.now() + ms; Date.now() < end; await sleep(20)) if (ok()) return;
  assert.fail(`等待超时：${what}`);
};
const killAll = (pids: number[]) => {
  for (const pid of pids) for (const target of [-pid, pid]) { try { process.kill(target, 'SIGKILL'); } catch { /* 已退出 */ } }
};

/** 启动一个与测试无关的常驻进程，充当“无法结束的存活进程”或停留在目录中的进程。 */
function lingerer(t: TestContext, cwd = os.tmpdir()): number {
  const child = spawn('sleep', ['300'], {cwd, detached:true, stdio:'ignore'});
  child.unref();
  t.after(() => killAll([child.pid!]));
  return child.pid!;
}

// 组长自然退出前留下一个同进程组、忽略 SIGHUP/SIGTERM 并持续写文件的后台进程。
const backgroundWriter = `
const {spawn} = require('node:child_process'); const fs = require('node:fs');
const [pidFile, outFile] = process.argv.slice(1);
spawn(process.execPath, ['-e', "process.on('SIGHUP',()=>{});process.on('SIGTERM',()=>{});" +
  "require('fs').writeFileSync(process.argv[1]+'.tmp', String(process.pid));require('fs').renameSync(process.argv[1]+'.tmp', process.argv[1]);" +
  "setInterval(()=>require('fs').appendFileSync(process.argv[2],'x'),10)", pidFile, outFile], {stdio:'ignore'}).unref();
const wait = () => fs.existsSync(pidFile) ? process.exit(0) : setTimeout(wait, 10);
wait();
`;

// 探测命令自身的失败不得被当成“没有进程”：只有命令自行退出时才使用其输出。
test('探测命令超时被杀：即使已输出部分内容也返回 null（无法检查）', {timeout:20_000}, async () => {
  const out = await readCommand(process.execPath, ['-e', "process.stdout.write('1 1 S\\n');setInterval(()=>{},1000)"], 300);
  assert.equal(out, null);
});

test('探测命令输出超过上限：返回 null（无法检查）', {timeout:20_000}, async () => {
  const out = await readCommand(process.execPath, ['-e', "process.stdout.write('x'.repeat(4096))"], 10_000, 1024);
  assert.equal(out, null);
});

test('探测命令自行以非零状态退出但有输出：使用其输出；命令不存在返回 null', {timeout:20_000}, async () => {
  const out = await readCommand(process.execPath, ['-e', "process.stdout.write('p42\\nn/tmp\\n');process.exitCode=1"]);
  assert.equal(out, 'p42\nn/tmp\n');
  assert.equal(await readCommand('agentflagship-no-such-command', []), null);
});

for (const usePty of [true, false]) {
  const mode = usePty ? 'node-pty' : 'child_process';
  test(`${mode}：组长自然退出后，同进程组的后台写入进程在 onClosed 之前已被结束`, {timeout:20_000, skip:SKIP}, async t => {
    const dir = mkdtempSync(path.join(os.tmpdir(), 'agentflagship-exit-'));
    const pidFile = path.join(dir, 'bg.pid'), outFile = path.join(dir, 'out');
    t.after(() => {
      if (existsSync(pidFile)) killAll([Number(readFileSync(pidFile, 'utf8'))]);
      rmSync(dir, {recursive:true, force:true});
    });
    const pool = new PtyManager({ usePty });
    const unconfirmed: ExitUnconfirmedInfo[] = [];
    const order: string[] = [];
    let bgAliveAtClose: boolean | undefined;
    let sizeAtClose = -1;
    const exited = new Promise<void>((resolve, reject) => {
      pool.spawnProcess({command:process.execPath, args:['-e', backgroundWriter, pidFile, outFile], cwd:dir, closeStdin:true,
        onData() {},
        confirmGroupExit: {onUnconfirmed: info => unconfirmed.push(info)},
        onClosed: () => {
          order.push('closed');
          bgAliveAtClose = alive(Number(readFileSync(pidFile, 'utf8')));
          sizeAtClose = existsSync(outFile) ? statSync(outFile).size : 0;
        },
        onExit: () => { order.push('exit'); resolve(); }}).catch(reject);
    });
    await exited;
    assert.deepEqual(order, ['closed', 'exit']);
    assert.equal(bgAliveAtClose, false, 'onClosed 触发时后台进程应已结束');
    await sleep(150);
    assert.equal(existsSync(outFile) ? statSync(outFile).size : 0, sizeAtClose, 'onClosed 之后不应再有写入');
    assert.deepEqual(unconfirmed, [], '能立即确认时不进入退出未确认状态');
  });
}

test('停止请求未得到退出回报时进入退出未确认状态，重试结束进程组；确认后照常结算', {timeout:20_000, skip:SKIP}, async t => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'agentflagship-exit-'));
  t.after(() => rmSync(dir, {recursive:true, force:true}));
  const pool = new PtyManager({ exitConfirmRetryMs:50, exitConfirmTimeoutMs:5_000, usePty:false });
  const unconfirmed: ExitUnconfirmedInfo[] = [];
  const order: string[] = [];
  let leader = 0;
  const done = new Promise<void>((resolve, reject) => {
    pool.spawnProcess({id:'stop-test', command:'/bin/sh', args:['-c', "trap '' TERM HUP; sleep 300 & while :; do sleep 1; done"], cwd:dir, closeStdin:true,
      onData() {}, confirmGroupExit: {onUnconfirmed: info => unconfirmed.push(info)},
      onClosed: () => order.push('closed'), onExit: () => { order.push('exit'); resolve(); }})
      .then(h => { leader = h.pid!; }).catch(reject);
  });
  await waitFor('进程组成员就绪', () => leader > 0);
  t.after(() => killAll([leader]));
  let members: number[] | null = [];
  for (let i = 0; i < 100 && (members?.length ?? 0) < 2; i++) { members = await groupMembers(leader); await sleep(20); }
  assert.ok((members?.length ?? 0) >= 2, '应有组长与后台成员');
  assert.equal(pool.markExitUnconfirmed('nope'), false, '未登记的进程不受理');
  assert.equal(pool.markExitUnconfirmed('stop-test'), true);
  await done;
  assert.equal(unconfirmed.length, 1);
  assert.match(unconfirmed[0].reason, /请求停止后执行器仍未退出/);
  assert.ok(unconfirmed[0].pids.includes(leader));
  assert.deepEqual(order, ['closed', 'exit'], '确认结束后照常先 onClosed 再 onExit');
  for (const pid of members ?? []) assert.equal(alive(pid), false, `进程 ${pid} 应已结束`);
});

test('超过确认时限仍有存活进程：放弃等待，只回调 onExit，不回调 onClosed', {timeout:20_000, skip:SKIP}, async t => {
  const survivor = lingerer(t);
  const pool = new PtyManager({ exitConfirmRetryMs:30, exitConfirmTimeoutMs:300, usePty:false, groupProbe: async () => [survivor] });
  const events: string[] = [];
  let abandoned: ExitUnconfirmedInfo | undefined;
  const startedAt = Date.now();
  await new Promise<void>((resolve, reject) => {
    pool.spawnProcess({command:process.execPath, args:['-e', ''], cwd:os.tmpdir(), closeStdin:true, onData() {},
      confirmGroupExit: {onUnconfirmed: () => events.push('unconfirmed'), onAbandoned: info => { events.push('abandoned'); abandoned = info; }},
      onClosed: () => events.push('closed'), onExit: code => { events.push(`exit:${code}`); resolve(); }}).catch(reject);
  });
  assert.deepEqual(events, ['unconfirmed', 'abandoned', 'exit:0']);
  assert.deepEqual(abandoned?.pids, [survivor]);
  assert.ok(Date.now() - startedAt >= 300, '应等满确认时限');
  assert.equal(alive(survivor), true, '与进程组无关的进程不会被结束');
});

// ---------------------------------------------------------------------------
// 调度层：真实的工作树与本机 CLI 替身。第一次执行不交付文件（触发返工），第二次写入交付文件。
// ---------------------------------------------------------------------------
async function fixture(t: TestContext, pty: PtyManagerOptions, firstCall = '', wrapStore = (store: QuarantineStore) => store) {
  const cwd = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'agentflagship-confirm-')));
  const oldHome = process.env.HOME, oldUserProfile = process.env.USERPROFILE;
  process.env.HOME = process.env.USERPROFILE = cwd;
  const repoPath = path.join(cwd, 'repo'); mkdirSync(repoPath);
  git(repoPath,'init','-b','main'); git(repoPath,'config','user.name','Fixture'); git(repoPath,'config','user.email','fixture@example.test');
  writeFileSync(path.join(repoPath,'README.md'), 'fixture\n');
  git(repoPath,'add','.'); git(repoPath,'commit','-m','fixture');
  const calls = path.join(cwd, 'calls');
  const cli = path.join(cwd, 'fixture-cli');
  writeFileSync(cli, `#!/bin/sh
pwd >> '${calls}'
if [ "$(wc -l < '${calls}')" -ge 2 ]; then
  printf 'api ready\\n' > api.txt
  echo 'Created api.txt with the requested content and read it back.'
  exit 0
fi
${firstCall}
echo 'Nothing was written yet.'
exit 0
`);
  chmodSync(cli, 0o755);

  const db = initDatabase(':memory:');
  const repo = new KernelRepository(db);
  const session = repo.createSession({}, repoPath, 'supervisor');
  const worktreeManager = new WorktreeManager({quarantine: new WorktreeQuarantine(wrapStore(appSettingsQuarantineStore(db)))});
  const ptyManager = new PtyManager({ killGraceMs:300, ...pty });
  const released: number[] = [];
  const orchestrator = new Orchestrator({repo, worktreeManager, ptyManager, uploadManager:{formatAttachmentsForCli:()=>''},
    scanner:{setAgentRuntimeOverlay(_id: string, overlay: unknown) { if (overlay === null) released.push(Date.now()); }},
    broadcast() {}, getSupervisorMcpConfigPath:()=>undefined} as unknown as OrchestratorDeps);
  const agent = (id: string): AgentInfo => ({ id, name:id, displayName:id, installed:true, isSupervisor:id==='supervisor',
    kind:'cli', status:'IDLE', progress:0, modelId:'test-free', executablePath: id === 'supervisor' ? '/unit-test-cli' : cli });
  Object.assign(orchestrator, {getAgents:()=>['worker1','supervisor'].map(agent), broadcastAgentsUpdated() {}, listPrerequisiteSkills:()=>[]});
  t.after(async () => {
    if (db.isOpen) { await orchestrator.shutdown(); db.close(); }
    if (oldHome === undefined) delete process.env.HOME; else process.env.HOME = oldHome;
    if (oldUserProfile === undefined) delete process.env.USERPROFILE; else process.env.USERPROFILE = oldUserProfile;
    rmSync(cwd, {force:true, recursive:true});
  });
  const task: ProposedTask = {id:'api', agentId:'worker1', title:'api', executionSpec:'Create requested files',
    targetFiles:['api.txt'], writeScope:['api.txt'], role:'implement', acceptanceCriteria:['Finish api'], dependsOn:[]};
  const plan = await orchestrator.proposeExecutionPlan({sessionId:session.id, planMarkdown:'退出确认回归', proposedTasks:[task]});
  await orchestrator.approvePlan(session.id, {planId:plan.planId});
  const thread = () => repo.listThreadsBySession(session.id).find(x => x.title === 'api');
  const callDirs = () => existsSync(calls) ? readFileSync(calls, 'utf8').trim().split('\n') : [];
  const settled = async () => {
    await waitFor('线程结束并释放工位', () => released.length > 0 && ['DONE','FAILED'].includes(thread()?.status ?? ''), 30_000);
    return thread()!;
  };
  return { db, repo, plan, session, worktreeManager, ptyManager, orchestrator, released, thread, callDirs, settled, repoPath, cwd };
}

test('退出未确认期间不释放工位、不清理、不返工；确认结束后照常返工', {timeout:60_000, skip:SKIP}, async t => {
  let hold = true;
  const survivor = lingerer(t);
  const f = await fixture(t, {exitConfirmRetryMs:50, exitConfirmTimeoutMs:30_000,
    groupProbe: async pgid => hold ? [survivor] : groupMembers(pgid)});
  await waitFor('进入退出未确认', () => /退出未确认/.test(f.thread()?.latestLine ?? ''));
  const first = f.callDirs()[0];
  assert.match(f.thread()!.latestLine, new RegExp(`PID ${survivor}`));
  await sleep(500);
  assert.deepEqual(f.released, [], '退出未确认期间不释放工位');
  assert.equal(f.callDirs().length, 1, '退出未确认期间不返工');
  assert.ok(existsSync(first), '退出未确认期间不清理工作树');
  assert.equal(f.repo.getManagedRun(`run_${f.plan.planId}`)?.attempts?.[0]?.exitedAt, undefined, '尚未记录退出回执');
  assert.equal(f.thread()!.status, 'RUNNING');

  hold = false;
  const th = await f.settled();
  assert.equal(f.callDirs().length, 2, '确认结束后照常返工');
  assert.equal(f.callDirs()[1], first, '工作树未被隔离时返工沿用原目录');
  assert.ok(f.repo.getManagedRun(`run_${f.plan.planId}`)?.attempts?.[0]?.exitedAt, '确认结束后记录退出回执');
  assert.deepEqual(f.worktreeManager.quarantine.list(), []);
  assert.equal(th.attempt, 2);
});

test('超过 60 秒确认时限（注入为短时限）：线程失败、工作树隔离、工位释放，返工改用新目录', {timeout:60_000, skip:SKIP}, async t => {
  const survivor = lingerer(t);
  const f = await fixture(t, {exitConfirmRetryMs:30, exitConfirmTimeoutMs:400, groupProbe: async () => [survivor]});
  const th = await f.settled();
  const quarantined = f.callDirs()[0];
  assert.equal(th.status, 'FAILED');
  assert.match(th.latestLine, new RegExp(`仍有进程存活（PID ${survivor}），工作树已隔离`));
  assert.equal(f.released.length, 1, '工位已释放');
  assert.equal(f.callDirs().length, 1, '放弃等待后不返工');
  assert.ok(existsSync(quarantined), '隔离目录保持原样');
  assert.ok(f.worktreeManager.isQuarantined(quarantined));
  const [entry] = new WorktreeQuarantine(appSettingsQuarantineStore(f.db)).list();
  assert.equal(entry.path, quarantined, '隔离清单保存在 app_settings');
  assert.deepEqual(entry.pids, [survivor]);
  assert.equal(entry.branchName, `agentoffice/${th.id}`);
  assert.equal(alive(survivor), true, '存活进程只报告，不被误杀');

  // 隔离目录不会被清理，同一线程再次准备工作树时改用新目录与新分支。
  assert.equal(await f.worktreeManager.cleanupWorktree({isGitWorktree:true, workspacePath:f.repoPath, executionPath:quarantined,
    branchName:entry.branchName}), false);
  assert.ok(existsSync(quarantined));
  await f.worktreeManager.cleanupSessionWorktrees(f.session.id);
  assert.ok(existsSync(quarantined), '会话清理同样跳过隔离目录');
  const next = await f.worktreeManager.prepareWorktree(f.repoPath, f.session.id, th.id, 'HEAD');
  assert.notEqual(next.executionPath, quarantined);
  assert.equal(path.basename(next.executionPath), `${th.id}-r2`);
  assert.equal(next.branchName, `agentoffice/${th.id}-r2`);
  assert.equal(await f.worktreeManager.cleanupWorktree(next), true);
});

test('清理前发现进程停留在工作树内：只报告不结束，隔离该目录，返工改用新目录', {timeout:60_000, skip:SKIP}, async t => {
  if (await processesInside(os.tmpdir()) === null) { t.skip('本机无法检查进程工作目录'); return; }
  const escaped = path.join(os.tmpdir(), `agentflagship-escaped-${process.pid}-${Date.now()}`);
  t.after(() => {
    if (existsSync(escaped)) killAll([Number(readFileSync(escaped, 'utf8'))]);
    rmSync(escaped, {force:true});
  });
  // 脱离进程组（setsid）的进程不受组清理影响，只能通过工作目录发现。
  const f = await fixture(t, {}, `'${process.execPath}' -e "const c=require('child_process').spawn('sleep',['300'],{detached:true,stdio:'ignore'});require('fs').writeFileSync('${escaped}',String(c.pid));c.unref()"`);
  const th = await f.settled();
  const [first, second] = f.callDirs();
  const pid = Number(readFileSync(escaped, 'utf8'));
  assert.ok(second, '应已返工');
  assert.notEqual(second, first, '返工改用新目录');
  assert.equal(path.basename(second), `${th.id}-r2`);
  assert.ok(existsSync(first), '停留进程所在目录未被清理');
  assert.equal(alive(pid), true, '停留进程只报告，不被结束');
  const entry = f.worktreeManager.quarantine.list().find(e => e.path === first);
  assert.ok(entry, '原目录已隔离');
  assert.ok(entry.pids.includes(pid));
  assert.equal(th.attempt, 2);
  // 组外进程停留在工作树内只导致隔离，线程本身不判失败，交付与回执照常进行。
  assert.equal(th.status, 'DONE', `线程不应失败：${th.latestLine}`);
  assert.ok(th.receipt, '返工后的交付回执照常生成');
  const attempts = f.repo.getManagedRun(`run_${f.plan.planId}`)?.attempts ?? [];
  assert.equal(attempts.length, 2);
  for (const attempt of attempts) assert.ok(attempt.exitedAt, '每次执行都记录了退出回执');
});

test('内核重启：回收已无进程的隔离目录，仍有进程的继续隔离', {timeout:30_000, skip:SKIP}, async t => {
  if (await processesInside(os.tmpdir()) === null) { t.skip('本机无法检查进程工作目录'); return; }
  const cwd = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'agentflagship-reclaim-')));
  const oldHome = process.env.HOME, oldUserProfile = process.env.USERPROFILE;
  process.env.HOME = process.env.USERPROFILE = cwd;
  const db = initDatabase(':memory:');
  t.after(() => {
    db.close();
    if (oldHome === undefined) delete process.env.HOME; else process.env.HOME = oldHome;
    if (oldUserProfile === undefined) delete process.env.USERPROFILE; else process.env.USERPROFILE = oldUserProfile;
    rmSync(cwd, {force:true, recursive:true});
  });
  const repoPath = path.join(cwd, 'repo'); mkdirSync(repoPath);
  git(repoPath,'init','-b','main'); git(repoPath,'config','user.name','Fixture'); git(repoPath,'config','user.email','fixture@example.test');
  writeFileSync(path.join(repoPath,'README.md'), 'fixture\n');
  git(repoPath,'add','.'); git(repoPath,'commit','-m','fixture');

  const before = new WorktreeManager({quarantine: new WorktreeQuarantine(appSettingsQuarantineStore(db))});
  const idle = await before.prepareWorktree(repoPath, 'sess', 'idle', 'HEAD');
  const busy = await before.prepareWorktree(repoPath, 'sess', 'busy', 'HEAD');
  const pid = lingerer(t, busy.executionPath);
  for (const ctx of [idle, busy]) assert.ok(before.quarantineWorktree(ctx, '测试', [123]));

  // 模拟重启：新的管理器只从持久化清单读取。
  const after = new WorktreeManager({quarantine: new WorktreeQuarantine(appSettingsQuarantineStore(db))});
  for (let i = 0; i < 100 && !(await processesInside(busy.executionPath))?.includes(pid); i++) await sleep(20);
  const result = await after.reclaimQuarantined();
  assert.deepEqual(result, {reclaimed:[idle.executionPath], kept:[busy.executionPath]});
  assert.equal(existsSync(idle.executionPath), false, '无进程的隔离目录已回收');
  assert.doesNotMatch(git(repoPath, 'worktree', 'list'), /idle/, 'git 工作树登记已移除');
  assert.doesNotMatch(git(repoPath, 'branch', '--list', 'agentoffice/idle'), /idle/, '隔离分支已删除');
  assert.ok(existsSync(busy.executionPath), '仍有进程的目录保持隔离');
  assert.deepEqual(after.quarantine.list().map(e => e.path), [busy.executionPath]);
  assert.equal(alive(pid), true, '停留进程不被结束');
  // 剩余的隔离目录也不会被孤儿清理删除。
  await after.pruneStaleWorktrees(new Set());
  assert.ok(existsSync(busy.executionPath));
});

test('运行集成移除候选工作树前发现进程停留：只报告不结束，隔离而不移除；无进程后可回收', {timeout:30_000, skip:SKIP}, async t => {
  if (await processesInside(os.tmpdir()) === null) { t.skip('本机无法检查进程工作目录'); return; }
  const scratch = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'agentflagship-candidate-')));
  const saved = {HOME: process.env.HOME, USERPROFILE: process.env.USERPROFILE, TMPDIR: process.env.TMPDIR, TEMP: process.env.TEMP, TMP: process.env.TMP};
  process.env.HOME = process.env.USERPROFILE = scratch;
  process.env.TMPDIR = process.env.TEMP = process.env.TMP = scratch;
  const db = initDatabase(':memory:');
  t.after(() => {
    db.close();
    for (const [key, value] of Object.entries(saved)) { if (value === undefined) delete process.env[key]; else process.env[key] = value; }
    rmSync(scratch, {force:true, recursive:true});
  });
  const repoPath = path.join(scratch, 'repo'); mkdirSync(repoPath);
  git(repoPath,'init','-b','main'); git(repoPath,'config','user.name','Fixture'); git(repoPath,'config','user.email','fixture@example.test');
  writeFileSync(path.join(repoPath,'README.md'), 'fixture\n');
  git(repoPath,'add','.'); git(repoPath,'commit','-m','fixture');
  const manager = new WorktreeManager({quarantine: new WorktreeQuarantine(appSettingsQuarantineStore(db))});
  const guard = (target: {executionPath: string; workspacePath: string}) => manager.guardCandidateRemoval(target);

  // 无进程停留时照常移除候选工作树与分支。
  const clean = await RunIntegration.open(repoPath, 'clean');
  await clean.close(false, guard);
  assert.equal(existsSync(clean.executionPath), false);
  assert.equal(existsSync(path.dirname(clean.executionPath)), false, '临时目录一并移除');
  assert.equal(git(repoPath, 'branch', '--list', clean.candidateBranch), '');

  const busy = await RunIntegration.open(repoPath, 'busy');
  const child = spawn('sleep', ['300'], {cwd:busy.executionPath, detached:true, stdio:'ignore'});
  child.unref();
  const pid = child.pid!;
  t.after(() => killAll([pid]));
  for (let i = 0; i < 100 && !(await processesInside(busy.executionPath))?.includes(pid); i++) await sleep(20);

  await assert.rejects(busy.close(false, guard), /quarantined, not removed/);
  assert.ok(existsSync(busy.executionPath), '候选工作树未被移除');
  assert.equal(alive(pid), true, '停留进程只报告，不被结束');
  assert.match(git(repoPath, 'branch', '--list', busy.candidateBranch), /run-busy/, '候选分支保留');
  const [entry] = new WorktreeQuarantine(appSettingsQuarantineStore(db)).list();
  assert.equal(entry?.path, busy.executionPath, '候选工作树已加入隔离清单');
  assert.ok(entry.pids.includes(pid));
  assert.equal(entry.workspacePath, busy.workspace);
  await busy.close(false, guard);
  assert.ok(existsSync(busy.executionPath), '再次关闭也不移除隔离目录');

  // 进程结束后，重启回收移除工作树登记与临时目录，候选分支保留。
  killAll([pid]);
  await waitFor('停留进程结束', () => !alive(pid));
  const result = await new WorktreeManager({quarantine: new WorktreeQuarantine(appSettingsQuarantineStore(db))}).reclaimQuarantined();
  assert.deepEqual(result, {reclaimed:[busy.executionPath], kept:[]});
  assert.equal(existsSync(path.dirname(busy.executionPath)), false, '临时目录已回收');
  assert.doesNotMatch(git(repoPath, 'worktree', 'list'), /checkout/);
  assert.match(git(repoPath, 'branch', '--list', busy.candidateBranch), /run-busy/);
});

test('进程池放弃退出确认后，迟到的退出、重试与超时都不再回调', {timeout:20_000, skip:SKIP}, async t => {
  const survivor = lingerer(t);
  const pool = new PtyManager({ exitConfirmRetryMs:30, exitConfirmTimeoutMs:300, usePty:false, groupProbe: async () => [survivor] });
  const events: string[] = [];
  const hooks = (name: string) => ({
    confirmGroupExit: {onUnconfirmed: () => events.push(`${name}:unconfirmed`), onAbandoned: () => events.push(`${name}:abandoned`)},
    onClosed: () => events.push(`${name}:closed`), onExit: () => events.push(`${name}:exit`),
  });
  // 组长已退出、处于退出未确认状态的执行成员。
  await pool.spawnProcess({command:process.execPath, args:['-e', ''], cwd:os.tmpdir(), closeStdin:true, onData() {}, ...hooks('a')});
  await waitFor('进入退出未确认', () => events.includes('a:unconfirmed'));
  // 组长仍在运行的执行成员：放弃后组长被结束，其退出同样不再回调。
  const b = await pool.spawnProcess({command:'sleep', args:['300'], cwd:os.tmpdir(), closeStdin:true, onData() {}, ...hooks('b')});
  t.after(() => killAll([b.pid!]));
  // 普通进程（非执行成员）不受影响。
  const plain = new Promise<void>(resolve => {
    void pool.spawnProcess({command:process.execPath, args:['-e', 'setTimeout(()=>{},200)'], cwd:os.tmpdir(), closeStdin:true,
      onData() {}, onExit: () => resolve()});
  });

  assert.equal(pool.cancelExitConfirmations(), 2);
  assert.equal(pool.markExitUnconfirmed(b.id), false, '已放弃的记录不再受理');
  await plain;
  await waitFor('组长已被结束', () => !alive(b.pid!));
  await sleep(600); // 超过确认时限与多次重试间隔
  assert.deepEqual(events, ['a:unconfirmed'], '放弃后不再回调 onClosed/onExit/onAbandoned');
  assert.equal(alive(survivor), true, '与进程组无关的进程不会被结束');
});

test('内核关闭：退出未确认的执行成员在数据库关闭后不再写库或抛出未处理异常', {timeout:60_000, skip:SKIP}, async t => {
  const survivor = lingerer(t);
  let dbOpen = () => true;
  const lateWrites: string[] = [];
  const f = await fixture(t, {exitConfirmRetryMs:30, exitConfirmTimeoutMs:3_500, groupProbe: async () => [survivor]}, '',
    store => ({read: () => store.read(), write: entries => {
      if (!dbOpen()) lateWrites.push(entries.map(e => e.path).join(','));
      store.write(entries);
    }}));
  dbOpen = () => f.db.isOpen;
  const stray: unknown[] = [];
  const onStray = (error: unknown) => { stray.push(error); };
  process.on('unhandledRejection', onStray);
  process.on('uncaughtException', onStray);
  t.after(() => { process.off('unhandledRejection', onStray); process.off('uncaughtException', onStray); });

  await waitFor('进入退出未确认', () => /退出未确认/.test(f.thread()?.latestLine ?? ''));
  await f.orchestrator.shutdown();
  f.db.close();
  await sleep(5_000); // 超过确认时限：未修复时此时会放弃等待并隔离（写入已关闭的数据库）
  assert.deepEqual(lateWrites, [], '数据库关闭后不应再写隔离清单');
  assert.deepEqual(stray, [], '不应出现未处理的异常');
});
