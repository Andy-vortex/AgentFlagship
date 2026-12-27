// killLeftoverStubs (src/leftovers.ts) on a log in which a pid appears twice, as on Windows, where a new
// process gets the pid of one that ended. The live process is a real one; the earlier one is only logged.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { it, type TestContext } from 'node:test';
import { packageDir } from '../src/contract.js';
import { captureProcessIdentity, isSameProcessAlive, killByIdentity, type ProcessIdentity } from '../src/process.js';
import { startKernel } from '../src/kernel.js';
import { killLeftoverStubs } from '../src/leftovers.js';

/** Starts a process that names the test folder; whether the cleanup of a log about it killed it. */
async function killedAfter(t: TestContext, log: (pid: number) => object[]): Promise<boolean> {
  const root = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'af-leftover-')));
  const child = spawn(process.execPath, ['-e', 'process.stdout.write("up"); setInterval(() => {}, 1000)', root], {
    stdio: ['ignore', 'pipe', 'ignore'], windowsHide: true,
  });
  const exit = once(child, 'exit');
  t.after(async () => {
    child.kill('SIGKILL');
    await exit;
    rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  });
  await once(child.stdout, 'data');
  const file = path.join(root, 'stub-calls.log');
  writeFileSync(file, log(child.pid!).map(l => JSON.stringify(l) + '\n').join(''));
  await killLeftoverStubs(file, root);
  // A process the cleanup already killed does not end by this second signal.
  child.kill('SIGTERM');
  const [, signal] = await exit;
  return signal !== 'SIGTERM';
}

it('a worker that got the pid of an exited one is still stopped', async t => {
  assert.equal(await killedAfter(t, pid => [
    { event: 'worker', pid, callId: 'first' },
    { event: 'exit', pid, callId: 'first', code: 0 },
    { event: 'worker', pid, callId: 'second' },
  ]), true);
});

it('a descendant that got the pid of an ended one is still stopped', async t => {
  assert.equal(await killedAfter(t, pid => [
    { event: 'spawned', pid, kind: 'same-group', startTime: '1' },
    { event: 'spawned', pid, kind: 'same-group', startTime: captureProcessIdentity(pid).startToken },
  ]), true);
});

it('a worker whose own call exited is left alone', async t => {
  assert.equal(await killedAfter(t, pid => [
    { event: 'worker', pid, callId: 'first' },
    { event: 'exit', pid, callId: 'first', code: 0 },
  ]), false);
});

/** The cleanup of a log with one process of root (pid 11, its sudo is 10) and one of ours (pid 12), on a made-up machine. */
async function endAll(t: TestContext, sudoWorks: boolean) {
  const root = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'af-leftover-')));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const file = path.join(root, 'stub-calls.log');
  writeFileSync(file, [
    { event: 'spawning', name: 'p', kind: 'sudo', pid: 11, ppid: 10 },
    { event: 'spawned', name: 'p', kind: 'sudo', pid: 11, ppid: 10, startTime: 's' },
    { event: 'spawning', name: 'q', kind: 'setsid', pid: 12, ppid: 9 },
  ].map(l => JSON.stringify(l) + '\n').join(''));
  const running = new Set([9, 10, 11, 12, 13]);
  const asked: number[] = [];
  let clock = 0;
  const cleanup = killLeftoverStubs(file, root, {
    alive: (p: ProcessIdentity) => { assert.equal(p.marker, root); return running.has(p.pid); },
    kill: (p, { sudo }) => {
      asked.push(p.pid);
      if (p.pid === 12 || (sudo && sudoWorks)) running.delete(p.pid);
      return true;
    },
    now: () => clock, sleep: async ms => { clock += ms; },
  });
  const error = await cleanup.then(() => undefined, (e: Error) => e.message);
  return { error, running: [...running], asked: [...new Set(asked)].sort() };
}

it('what the test started as root is ended too, and nothing that the log does not name', async t => {
  assert.deepEqual(await endAll(t, true), { error: undefined, running: [9, 13], asked: [10, 11, 12] });
});

it('a process that cannot be ended fails the test, which names its pid', async t => {
  const { error, running } = await endAll(t, false);
  assert.deepEqual(running, [9, 10, 11, 13]);
  assert.match(error ?? '', /could not be ended: .*pid 11 \(p, of root\)/);
  assert.match(error ?? '', /pid 10 \(sudo of p\)/);
  assert.doesNotMatch(error ?? '', /pid 12/);
});

/**
 * The cleanup of a log about pid 21, with the real check whether it still runs, as macOS answers it: a made-up
 * `ps`, and a pid that answers to kill(pid, 0) as long as `ps` knows it. `states` are what `ps` says from the
 * kill on, one for each look; the last one stays, and '' is a process that is gone. Resolves with the looks.
 */
async function endedOnMac(t: TestContext, states: string[]): Promise<number> {
  const root = mkdtempSync(path.join(os.tmpdir(), 'af-leftover-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const file = path.join(root, 'stub-calls.log');
  writeFileSync(file, JSON.stringify({ event: 'spawning', name: 'p', kind: 'setsid', pid: 21 }) + '\n');
  let killed = false;
  let looks = 0;
  let clock = 0;
  const state = () => (killed ? states[Math.min(looks, states.length) - 1] : 'S');
  await killLeftoverStubs(file, root, {
    alive: p => {
      if (killed) looks++;
      return isSameProcessAlive(p, 'darwin', {
        kill: () => { if (!state()) throw Object.assign(new Error('kill ESRCH'), { code: 'ESRCH' }); },
        execFile: () => `${state()} Mon Dec 20 10:00:00 2026 ${state() === 'Z' ? '<defunct>' : 'node ' + root}\n`,
      });
    },
    kill: () => killed = true,
    now: () => clock, sleep: async ms => { clock += ms; },
  });
  return looks;
}

it('a child of this process counts as ended before it is collected, although its pid still answers', async t => {
  assert.equal(await endedOnMac(t, ['Z']), 1);
});

it('a process that is no child of this one counts as ended once its pid is gone', async t => {
  assert.equal(await endedOnMac(t, ['']), 1);
});

it('the cleanup waits until the process has ended, and fails when it does not', async t => {
  assert.equal(await endedOnMac(t, ['S', 'S', 'S', '']), 4);
  await assert.rejects(endedOnMac(t, ['S']), /could not be ended: pid 21 \(p\)$/);
});

/** The cleanup of a log with the pids 41 and 42, of which `tell` may throw for 41; what it was asked to end, and how it failed. */
async function endedUntold(t: TestContext, tell: (look: number) => boolean) {
  const root = mkdtempSync(path.join(os.tmpdir(), 'af-leftover-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const file = path.join(root, 'stub-calls.log');
  writeFileSync(file, [41, 42].map(pid => JSON.stringify({ event: 'spawning', name: `p${pid}`, kind: 'setsid', pid }) + '\n').join(''));
  const running = new Set([41, 42]);
  const asked: number[] = [];
  let looks = 0;
  let clock = 0;
  const error = await killLeftoverStubs(file, root, {
    alive: p => (p.pid === 41 && !tell(++looks) ? assert.fail('ps timed out') : running.has(p.pid)),
    kill: p => { asked.push(p.pid); return running.delete(p.pid); },
    now: () => clock, sleep: async ms => { clock += ms; },
  }).then(() => undefined, (e: Error) => e.message);
  return { asked, error };
}

it('one that nobody can tell about gets no signal and fails the test by its pid, and the others are ended all the same', async t => {
  assert.deepEqual(await endedUntold(t, () => false), {
    asked: [42], error: 'the test left processes running that could not be ended: pid 41 (p41; ps timed out)',
  });
});

it('one that can be told about after all is ended then', async t => {
  assert.deepEqual(await endedUntold(t, look => look > 2), { asked: [42, 41], error: undefined });
});

it('a real process that is no child of this one is ended', async t => {
  const root = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'af-leftover-')));
  t.after(() => rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }));
  // The process in between starts it and ends.
  const between = "const c = require('node:child_process').spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)', process.argv[1]],"
    + "{ detached: true, stdio: 'ignore', windowsHide: true }); c.unref(); process.stdout.write(String(c.pid));";
  const pid = Number(execFileSync(process.execPath, ['-e', between, root], { encoding: 'utf8', windowsHide: true }));
  const identity = captureProcessIdentity(pid, root);
  t.after(() => { killByIdentity(identity); });
  assert.equal(isSameProcessAlive(identity), true);
  const file = path.join(root, 'stub-calls.log');
  writeFileSync(file, JSON.stringify({ event: 'spawned', name: 'p', kind: 'setsid', pid, startTime: identity.startToken }) + '\n');
  await killLeftoverStubs(file, root);
  assert.equal(isSameProcessAlive(identity), false);
});

/** Stands in for a kernel (it only says that it is ready), with one stub in its log that is still running. */
async function kernelWithOneLeft(t: TestContext) {
  const hooks: Array<() => unknown> = [];
  let left: ReturnType<typeof spawn> | undefined;
  let exit: Promise<unknown[]> | undefined;
  const ready = "const fs = require('node:fs'); const f = process.argv[process.argv.indexOf('--ready-file') + 1];"
    + "fs.writeFileSync(f + '.new', JSON.stringify({ type: 'kernel-ready', port: 1, token: 'a'.repeat(43) })); fs.renameSync(f + '.new', f); setInterval(() => {}, 1000);";
  const kernel = await startKernel({ after(fn: () => unknown) { hooks.push(fn); } }, {
    command: { argv: [process.execPath, '-e', ready, '--'] },
    prepare({ root }) {
      left = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)', root], { stdio: 'ignore', windowsHide: true });
      exit = once(left, 'exit');
      t.after(() => { left!.kill('SIGKILL'); });
      writeFileSync(path.join(root, 'stub-calls.log'), JSON.stringify({ event: 'spawning', name: 'left', kind: 'setsid', pid: left.pid }) + '\n');
    },
  });
  return { hooks, kernel, left: left!, exit: exit! };
}

// node:test runs the hooks of a test in the order they were added, a suite's cleanup list in reverse.
for (const order of ['first to last', 'last to first']) {
  it(`what stubs left running is ended before the folder with their log is removed (hooks ${order})`, async t => {
    const { hooks, kernel, left, exit } = await kernelWithOneLeft(t);
    // The signals that the cleanup sends to it, and whether the folder still had its log at that moment.
    const signals: unknown[] = [];
    const log = path.join(kernel.root, 'stub-calls.log');
    const kill = process.kill.bind(process);
    t.mock.method(process, 'kill', (pid: number, signal?: string | number) => {
      if (pid === left.pid && signal !== 0) signals.push([signal, existsSync(log)]);
      return kill(pid, signal);
    });
    assert.deepEqual([left.exitCode, left.signalCode], [null, null], 'it runs until the cleanup');
    for (const hook of order === 'first to last' ? hooks : hooks.reverse()) await hook();
    assert.deepEqual(signals, [['SIGKILL', true]], 'the cleanup ends it, and before it removes the folder');
    // It is a child of this process, so on POSIX its pid still answers here: nobody has collected it yet.
    assert.equal(isSameProcessAlive({ pid: left.pid!, marker: kernel.root }), false, 'the cleanup returns once it has ended');
    assert.equal(existsSync(kernel.root), false);
    // That signal is what ended it. Windows knows no signals, only the exit code that ending it gives.
    assert.deepEqual(await exit, process.platform === 'win32' ? [1, null] : [null, 'SIGKILL']);
  });
}

it('what the stubs left running and the cleanup cannot end fails the test, and the folder is removed all the same', async t => {
  const { hooks, kernel, left, exit } = await kernelWithOneLeft(t);
  // Every signal to it gets lost, and the ten seconds it has to be gone go by at once.
  const kill = process.kill.bind(process);
  let lost = 0;
  let ahead = 0;
  const now = Date.now.bind(Date);
  t.mock.method(process, 'kill', (pid: number, signal?: string | number) => {
    if (pid === left.pid && signal !== 0) return !!++lost;
    if (pid === left.pid && lost) ahead += 60_000;
    return kill(pid, signal);
  });
  t.mock.method(Date, 'now', () => now() + ahead);
  const errors: string[] = [];
  for (const hook of hooks) await Promise.resolve(hook()).catch((e: Error) => { errors.push(e.message); });
  assert.equal(lost, 1);
  assert.deepEqual([left.exitCode, left.signalCode], [null, null], 'it is still running');
  assert.equal(errors.length, 1, errors.join('\n'));
  assert.match(errors[0], new RegExp(`^the test left processes running that could not be ended: pid ${left.pid} \\(left\\)$`));
  assert.equal(existsSync(kernel.root), false);
  t.mock.restoreAll();
  left.kill('SIGKILL');
  await exit;
});

it('a probe child says its pid before it looks up its start time, which takes a while', async t => {
  const root = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'af-leftover-')));
  const cfg = path.join(root, 'probes', 'p.cfg.json');
  const stubLog = path.join(root, 'stub-calls.log');
  mkdirSync(path.dirname(cfg));
  writeFileSync(cfg, JSON.stringify({ name: 'p', kind: 'setsid', probeFile: path.join(root, 'probes', 'p.log'), stubLog, writeEveryMs: 100 }));
  const child = spawn(process.execPath, [path.join(packageDir, 'stubs', 'probe-child.mjs'), cfg], { cwd: root, stdio: 'ignore', windowsHide: true });
  const exit = once(child, 'exit');
  t.after(async () => {
    child.kill('SIGKILL');
    await exit;
    rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  });
  const said = () => (existsSync(stubLog) ? readFileSync(stubLog, 'utf8') : '').split('\n').slice(0, -1).map(l => JSON.parse(l) as { event: string; pid: number });
  // Only guards against a hang; it is no claim about speed.
  for (const deadline = Date.now() + 60_000; !said().some(l => l.event === 'spawned'); await new Promise(r => setTimeout(r, 20))) {
    assert.ok(Date.now() < deadline && child.exitCode === null, 'the probe child never said that it is there');
  }
  assert.deepEqual(said().map(l => [l.event, l.pid]), [['spawning', child.pid], ['spawned', child.pid]]);
});
