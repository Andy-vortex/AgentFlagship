import test, { type TestContext } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, existsSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { PtyManager } from '../src/pty/pty-manager.js';

test('请求停止后仍能收到对应的真实退出回执', {timeout:5000}, async () => {
  const pool = new PtyManager();
  let resolveExit!: () => void;
  const exit = new Promise<void>(resolve => { resolveExit = resolve; });
  const handle = await pool.spawnProcess({command:process.execPath,args:['-e','setInterval(()=>{},1000)'],
    cwd:process.cwd(), onData(){}, onExit(){}, onClosed:()=>resolveExit()});
  assert.ok(pool.kill(handle.id));
  await exit;
});

const posix = process.platform !== 'win32';
// 已结束但尚未被回收的僵尸进程不算存活（容器里的 init 未必及时回收）。
const alive = (pid: number) => {
  try { process.kill(pid, 0); } catch { return false; }
  if (process.platform === 'linux') {
    try { return !/^\d+ \(.*\) Z/.test(readFileSync(`/proc/${pid}/stat`, 'utf8')); } catch { return false; }
  }
  // macOS 等没有 /proc：用 ps 读取状态，查不到或以 Z 开头都算已结束。
  try {
    const stat = execFileSync('ps', ['-o', 'stat=', '-p', String(pid)], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }).trim();
    return stat !== '' && !stat.startsWith('Z');
  } catch { return false; }
};
// 被 SIGKILL 的进程在内核里拆除地址空间需要时间，忙碌的机器上可能晚于组长回执；最多等 2 秒。
const gone = async (pid: number) => {
  for (const end = Date.now() + 2000; Date.now() < end; await new Promise(r => setTimeout(r, 20))) if (!alive(pid)) return true;
  return !alive(pid);
};



// 孙进程装好信号处理后才写就绪文件，避免信号先于处理函数到达。
const GRANDCHILD = JSON.stringify("process.on('SIGTERM',()=>{});process.on('SIGHUP',()=>{});require('fs').writeFileSync(process.argv[1],'');setInterval(()=>{},1000)");
// 子进程忽略 SIGTERM，并派生同样忽略 SIGTERM 的孙进程，把两者的 PID 写入文件。
const STUBBORN = `const GRANDCHILD = ${GRANDCHILD};
const fs = require('fs'), { spawn } = require('child_process');
process.on('SIGTERM', () => {}); process.on('SIGHUP', () => {});
const g = spawn(process.execPath, ['-e', GRANDCHILD, process.argv[1] + '.ready'], {stdio:'ignore'});
fs.writeFileSync(process.argv[1], JSON.stringify({ child: process.pid, grandchild: g.pid }));
setInterval(() => {}, 1000);`;
// 子进程收到 SIGTERM 立即退出，但留下忽略 SIGTERM 的孙进程。
const LEAVES_GRANDCHILD = `const GRANDCHILD = ${GRANDCHILD};
const fs = require('fs'), { spawn } = require('child_process');
const g = spawn(process.execPath, ['-e', GRANDCHILD, process.argv[1] + '.ready'], {stdio:'ignore'});
fs.writeFileSync(process.argv[1], JSON.stringify({ child: process.pid, grandchild: g.pid }));
process.on('SIGTERM', () => process.exit(0));
setInterval(() => {}, 1000);`;

async function launch(t: TestContext, usePty: boolean, script: string) {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'agentflagship-kill-'));
  const pidFile = path.join(dir, 'pids.json');
  const pool = new PtyManager({ killGraceMs: 300, usePty });
  let resolveClosed!: (code: number) => void;
  const closed = new Promise<number>(resolve => { resolveClosed = resolve; });
  let closedAt = 0;
  const handle = await pool.spawnProcess({command:process.execPath, args:['-e', script, pidFile], cwd:dir, closeStdin:true,
    onData(){}, onExit(){}, onClosed:code => { closedAt = Date.now(); resolveClosed(code); }});
  t.after(() => {
    // 无论断言是否通过都清理进程。
    const pids = existsSync(pidFile) ? Object.values(JSON.parse(readFileSync(pidFile, 'utf8')) as Record<string, number>) : [];
    for (const pid of [handle.pid, ...pids]) { if (pid) try { process.kill(pid, 'SIGKILL'); } catch { /* 已退出 */ } }
    rmSync(dir, { recursive: true, force: true });
  });
  for (let i = 0; i < 200 && !(existsSync(pidFile) && existsSync(pidFile + '.ready')); i++) await new Promise(r => setTimeout(r, 25));
  const pids = JSON.parse(readFileSync(pidFile, 'utf8')) as { child: number; grandchild: number };
  return { pool, handle, pids, closed, closedAt: () => closedAt };
}

for (const usePty of [true, false]) {
  const mode = usePty ? 'node-pty' : 'child-process';
  test(`${mode}：忽略 SIGTERM 的子进程在宽限期后被强制结束，退出前不释放`, {timeout:10_000, skip:!posix}, async t => {
    const { pool, handle, pids, closed, closedAt } = await launch(t, usePty, STUBBORN);
    assert.equal(handle.mode, mode);
    const requestedAt = Date.now();
    assert.ok(pool.kill(handle.id));
    await new Promise(r => setTimeout(r, 100));
    assert.ok(pool.has(handle.id), '进程尚未退出时不能从进程池移除');
    assert.ok(alive(pids.child));
    await closed;
    assert.ok(closedAt() - requestedAt >= 250, '应先给出宽限期');
    assert.equal(pool.has(handle.id), false);
    assert.equal(alive(pids.child), false);
    assert.ok(await gone(pids.grandchild), '孙进程也应被结束');
  });

  test(`${mode}：子进程正常响应 SIGTERM 后不留下孙进程`, {timeout:10_000, skip:!posix}, async t => {
    const { pool, handle, pids, closed } = await launch(t, usePty, LEAVES_GRANDCHILD);
    assert.ok(pool.kill(handle.id));
    await closed;
    await new Promise(r => setTimeout(r, 50));
    assert.equal(alive(pids.child), false);
    assert.ok(await gone(pids.grandchild), '孙进程也应被结束');
  });
}

// The child's code as an inline -e script (spaces, quotes, parentheses and "=>": what cmd.exe split
// and redirected when the child-process path went through a shell on Windows) and as a script file.
const CLOSED_STDIN = "process.stdin.destroy(); process.stdout.write('ready'); setTimeout(() => {}, 1500);";
for (const shape of ['inline script', 'script file'] as const) test(`writing to a child that has closed its input does not raise an uncaught error (${shape})`, {timeout:10000}, async t => {
  // The warning goes to the kernel log under HOME; keep it in a temp folder.
  const home = mkdtempSync(path.join(os.tmpdir(), 'agentflagship-stdin-'));
  const saved = { HOME: process.env.HOME, USERPROFILE: process.env.USERPROFILE };
  process.env.HOME = home;
  process.env.USERPROFILE = home;
  t.after(() => {
    for (const [key, value] of Object.entries(saved)) { if (value === undefined) delete process.env[key]; else process.env[key] = value; }
    rmSync(home, { recursive: true, force: true });
  });
  const pool = new PtyManager({ usePty: false });
  const uncaught: unknown[] = [];
  const record = (error: unknown) => { uncaught.push(error); };
  process.on('uncaughtException', record);
  t.after(() => { process.off('uncaughtException', record); });
  const ready = Promise.withResolvers<void>();
  const closed = Promise.withResolvers<void>();
  const script = path.join(home, 'closed-stdin.cjs');
  writeFileSync(script, CLOSED_STDIN + '\n');
  const handle = await pool.spawnProcess({ command: process.execPath, args: shape === 'script file' ? [script] : ['-e', CLOSED_STDIN],
    cwd: home, onData: data => { if (data.includes('ready')) ready.resolve(); }, onExit() {}, onClosed: () => closed.resolve() });
  await ready.promise;
  for (let i = 0; i < 50; i++) {
    pool.write(handle.id, 'x'.repeat(65536));
    await new Promise(resolve => setTimeout(resolve, 5));
  }
  pool.kill(handle.id);
  await closed.promise;
  assert.deepEqual(uncaught, []);
});
