// killLeftoverStubs (src/flow.ts) on a log in which a pid appears twice, as on Windows, where a new
// process gets the pid of one that ended. The live process is a real one; the earlier one is only logged.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { it, type TestContext } from 'node:test';
import { captureProcessIdentity, killLeftoverStubs } from '../src/flow.js';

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
  killLeftoverStubs(file, root);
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
