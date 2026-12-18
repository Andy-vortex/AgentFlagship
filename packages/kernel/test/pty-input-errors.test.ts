import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtempSync, realpathSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test, { type TestContext } from 'node:test';
import { fileURLToPath } from 'node:url';

// The kernel exits on any unhandled error (fatal-exit.ts). Input that reaches a worker while it is
// exiting, and I/O errors on a worker's terminal, must therefore stay inside the PtyManager: they
// are logged and the input is refused, and the kernel (here, a harness process with the same
// fatal handlers) keeps running.
const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const harness = path.join(root, 'test', 'support', 'pty-input-harness.ts');

function runHarness(t: TestContext, mode: string, scenario: string): Promise<{ code: number | null; out: string }> {
  const home = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'af-pty-input-')));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const child = spawn(process.execPath, ['--import', 'tsx', harness, mode, scenario, home], {
    cwd: root,
    env: { ...process.env, HOME: home, USERPROFILE: home },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let out = '';
  child.stdout?.on('data', d => { out += d; });
  child.stderr?.on('data', d => { out += d; });
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      child.kill('SIGKILL');
      reject(new Error('harness did not finish within 20s:\n' + out));
    }, 20_000);
    child.once('exit', code => {
      clearTimeout(timer);
      resolve({ code, out });
    });
  });
}

for (const mode of ['child-process', 'node-pty'] as const) {
  test(`${mode}: input written while a worker exits, and after it has exited, does not end the kernel`, { timeout: 30_000 }, async t => {
    const result = await runHarness(t, mode, 'exiting');
    assert.equal(result.code, 0, result.out);
    assert.match(result.out, /survived/);
    assert.doesNotMatch(result.out, /FATAL/);
  });

  test(`${mode}: an I/O error on a worker's input pipe or terminal is logged, not fatal to the kernel`, { timeout: 30_000 }, async t => {
    const result = await runHarness(t, mode, 'io-error');
    assert.equal(result.code, 0, result.out);
    assert.match(result.out, /survived/);
    assert.doesNotMatch(result.out, /FATAL/);
  });
}
