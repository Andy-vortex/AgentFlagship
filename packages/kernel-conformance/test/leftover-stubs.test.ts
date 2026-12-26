// killLeftoverStubs (src/flow.ts) on a log in which a pid appears twice, as on Windows, where a new
// process gets the pid of one that ended. The live process is a real one; the earlier one is only logged.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { it, type TestContext } from 'node:test';
import { captureProcessIdentity, isPidAlive, type ProcessIdentity } from '../src/process.js';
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

// node:test runs the hooks of a test in the order they were added, a suite's cleanup list in reverse.
for (const order of ['first to last', 'last to first']) {
  it(`what stubs left running is ended before the folder with their log is removed (hooks ${order})`, async t => {
    const hooks: Array<() => unknown> = [];
    let left: ReturnType<typeof spawn> | undefined;
    // Stands in for the kernel: it only says that it is ready.
    const ready = "const fs = require('node:fs'); const f = process.argv[process.argv.indexOf('--ready-file') + 1];"
      + "fs.writeFileSync(f + '.new', JSON.stringify({ type: 'kernel-ready', port: 1, token: 'a'.repeat(43) })); fs.renameSync(f + '.new', f); setInterval(() => {}, 1000);";
    const kernel = await startKernel({ after(fn: () => unknown) { hooks.push(fn); } }, {
      command: { argv: [process.execPath, '-e', ready, '--'] },
      prepare({ root }) {
        left = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)', root], { stdio: 'ignore', windowsHide: true });
        t.after(() => { left!.kill('SIGKILL'); });
        writeFileSync(path.join(root, 'stub-calls.log'), JSON.stringify({ event: 'spawning', name: 'left', kind: 'setsid', pid: left.pid }) + '\n');
      },
    });
    assert.ok(isPidAlive(left!.pid!));
    for (const hook of order === 'first to last' ? hooks : hooks.reverse()) await hook();
    assert.equal(isPidAlive(left!.pid!), false, 'still running after the cleanup');
    assert.equal(existsSync(kernel.root), false);
  });
}
