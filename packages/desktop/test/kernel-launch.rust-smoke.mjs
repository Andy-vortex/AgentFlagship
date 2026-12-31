// Smoke test of the desktop launcher's Rust path against the real kernel binary (headless: no
// Electron, no window). Not part of `test/*.test.mjs` because it needs a built binary:
//
//   cargo build --release -p agentflagship-kernel
//   node --experimental-strip-types --test packages/desktop/test/kernel-launch.rust-smoke.mjs
//
// The binary is found the way the desktop app finds it in development (AF_KERNEL_BIN, else
// <repo>/target/release). A missing binary is a failure, not a skip.
//
// HOME and USERPROFILE point at a temporary directory, so the kernel's data directory
// (<home>/.agenthub) is never the real one.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { buildRustKernelPlan, resolveRustKernelBinary } from '../src/kernel-launch.ts';
import { getTestCleanup } from './fixtures/test-cleanup.mjs';

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..', '..');

function request(port, pathname, token) {
  return new Promise((resolve, reject) => {
    const req = http.get({ hostname: '127.0.0.1', port, path: pathname, headers: token ? { Authorization: 'Bearer ' + token } : {} }, res => {
      let body = '';
      res.setEncoding('utf8');
      res.on('data', chunk => { body += chunk; });
      res.on('end', () => resolve({ status: res.statusCode, body }));
    });
    req.on('error', reject);
  });
}

test('真实 Rust 内核：无头启动、就绪、/api/health 200、关 stdin 后退出码 0', async t => {
  const resolved = resolveRustKernelBinary({ packaged: false, repoRoot, env: process.env });
  assert.ok('bin' in resolved, resolved.error);

  const cleanup = getTestCleanup(t);
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'af-launch-smoke-'));
  cleanup.addTempDir(root);
  const logs = [];
  const launcher = cleanup.createLauncher('smokeLauncher', {
    log: (level, scope, message, detail) => logs.push({ level, scope, message, detail }),
    tmpDir: root,
  }, { reportPids: true });
  const home = path.join(root, 'home');
  const workspace = path.join(root, 'workspace');
  fs.mkdirSync(home);
  fs.mkdirSync(workspace);
  const shellEnv = { ...process.env, HOME: home, USERPROFILE: home, AF_DESKTOP_KERNEL: 'rust' };

  const startedAt = Date.now();
  const result = await launcher.start({
    preferredPort: 3001,
    plan: port => buildRustKernelPlan({ bin: resolved.bin, port, shellEnv, workspaceDir: workspace }),
  });
  const readyMs = Date.now() - startedAt;
  const token = launcher.getSessionToken();
  const health = await request(result.port, '/api/health', token);
  assert.equal(health.status, 200);
  assert.equal(JSON.parse(health.body).ok, true);
  assert.equal((await request(result.port, '/api/sessions')).status, 401, 'no token, no access');
  assert.ok(fs.existsSync(path.join(home, '.agenthub', 'history.db')), 'data directory is the temporary home');
  assert.equal(fs.readdirSync(root).filter(f => f.startsWith('af-ready-')).length, 0, 'the ready file (it holds the token) is gone once read');

  const pid = launcher.getPid();
  const outcome = await launcher.stop();
  assert.equal(outcome.how, 'exited', JSON.stringify(outcome));
  assert.equal(outcome.code, 0);
  assert.ok(outcome.elapsedMs < 10000);
  assert.ok(logs.some(l => l.scope === 'STOP' && l.detail?.pid === pid));
  assert.equal(fs.readdirSync(root).filter(f => f.startsWith('af-ready-')).length, 0, 'ready directory removed');
  t.diagnostic(`bin=${resolved.bin} ready=${readyMs}ms stop=${outcome.elapsedMs}ms`);
});
