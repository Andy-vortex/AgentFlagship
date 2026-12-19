import assert from 'node:assert/strict';
import { spawn, type ChildProcess } from 'node:child_process';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test, { type TestContext } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const entry = path.join(root, 'src', 'index.ts');
// --import takes a URL; a bare Windows path (C:\...) would be read as a URL scheme.
const hook = pathToFileURL(path.join(root, 'test', 'support', 'fatal-hook.ts')).href;
const harness = path.join(root, 'test', 'support', 'fatal-harness.ts');

function tempHome(t: TestContext): string {
  const home = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'af-fatal-')));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  mkdirSync(path.join(home, 'project'));
  return home;
}

function exited(child: ChildProcess, limitMs: number): Promise<{ code: number | null; signal: NodeJS.Signals | null; ms: number }> {
  const started = Date.now();
  return new Promise((resolve, reject) => {
    if (child.exitCode !== null || child.signalCode !== null) {
      resolve({ code: child.exitCode, signal: child.signalCode, ms: 0 });
      return;
    }
    const timer = setTimeout(() => {
      child.kill('SIGKILL');
      reject(new Error('process did not exit within ' + limitMs + 'ms'));
    }, limitMs);
    child.once('exit', (code, signal) => {
      clearTimeout(timer);
      resolve({ code, signal, ms: Date.now() - started });
    });
  });
}

async function startKernel(t: TestContext) {
  const home = tempHome(t);
  const child = spawn(process.execPath, ['--import', 'tsx', '--import', hook, entry], {
    cwd: root,
    env: { ...process.env, HOME: home, USERPROFILE: home, PORT: '0', HOST: '127.0.0.1',
      AGENT_OFFICE_WORKSPACE: path.join(home, 'project') },
    stdio: ['ignore', 'pipe', 'pipe', 'ipc'],
  });
  let output = '';
  child.stdout?.on('data', d => { output += d; });
  child.stderr?.on('data', d => { output += d; });
  t.after(() => { if (child.exitCode === null && child.signalCode === null) child.kill('SIGKILL'); });
  let timer: ReturnType<typeof setTimeout> | undefined;
  const ready = await Promise.race([
    once(child, 'message').then(([m]) => m as { type: string; port: number; token: string }),
    once(child, 'exit').then(() => { throw new Error('kernel exited before ready:\n' + output); }),
    new Promise<never>((_, reject) => { timer = setTimeout(() => reject(new Error('kernel not ready:\n' + output)), 30_000); }),
  ]).finally(() => clearTimeout(timer));
  assert.equal(ready.type, 'kernel-ready');
  const base = 'http://127.0.0.1:' + ready.port;
  const health = await fetch(base + '/api/health', { headers: { Authorization: 'Bearer ' + ready.token } });
  assert.equal(health.status, 200);
  return { child, home, base, token: ready.token, output: () => output };
}

for (const kind of ['throw', 'reject'] as const) {
  test(`kernel entry: ${kind === 'throw' ? 'uncaught exception' : 'unhandled rejection'} is logged without the session secret, closes the server and exits non-zero`, async t => {
    const kernel = await startKernel(t);
    kernel.child.send({ type: 'test-fatal', kind });
    const result = await exited(kernel.child, 15_000);
    assert.notEqual(result.code, 0, kernel.output());
    assert.equal(result.signal, null, kernel.output());
    await assert.rejects(fetch(kernel.base + '/api/health'));
    const log = readFileSync(path.join(kernel.home, '.agenthub', 'logs', 'kernel.log'), 'utf8');
    assert.match(log, /test fatal/);
    assert.match(log, /FATAL/);
    assert.ok(!log.includes(kernel.token), 'session token must not be written to the log');
    assert.ok(!kernel.output().includes(kernel.token), 'session token must not be written to stdout/stderr');
  });
}

test('fatal exit: a clean close still ends with a non-zero code', async t => {
  const home = tempHome(t);
  const child = spawn(process.execPath, ['--import', 'tsx', harness, 'clean'],
    { cwd: root, env: { ...process.env, HOME: home, USERPROFILE: home }, stdio: ['ignore', 'pipe', 'pipe'] });
  let out = '';
  child.stdout?.on('data', d => { out += d; });
  const result = await exited(child, 10_000);
  assert.match(out, /closing/);
  assert.equal(result.code, 1);
});

for (const mode of ['hang', 'second'] as const) {
  test(`fatal exit: ${mode === 'hang' ? 'a close that never finishes' : 'a second fatal error during close'} cannot hold the process open`, async t => {
    const home = tempHome(t);
    const child = spawn(process.execPath, ['--import', 'tsx', harness, mode],
      { cwd: root, env: { ...process.env, HOME: home, USERPROFILE: home }, stdio: ['ignore', 'pipe', 'pipe'] });
    let out = '';
    child.stdout?.on('data', d => { out += d; });
    const result = await exited(child, 10_000);
    assert.match(out, /closing/);
    assert.notEqual(result.code, 0);
    assert.equal(result.code !== null, true);
  });
}
