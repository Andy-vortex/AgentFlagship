// Self-tests for the Rust browser fixture (scripts/delivery-fixture-rust.mts):
// - Pure unit checks for binary resolution, environment isolation, and isolated stub PATH;
// - Live lifecycle check (start -> seed -> HTTP check -> stop -> verify process exited & temp cleaned)
//   when the Rust release binary is present (explicitly skipped in jobs without a Rust build and
//   covered by the verify-desk-browser CI job).
import assert from 'node:assert/strict';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import {
  buildIsolatedEnv,
  prepareIsolatedBin,
  resolveRustKernelBin,
  startRustFixtureKernel,
} from './delivery-fixture-rust.mts';

function isPidAlive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

test('resolveRustKernelBin reports build instructions when binary is missing', () => {
  const emptyDir = mkdtempSync(path.join(tmpdir(), 'af-fixture-nobin-'));
  try {
    assert.throws(
      () => resolveRustKernelBin(emptyDir, {}),
      /cargo build --release -p agentflagship-kernel/,
    );
    assert.throws(
      () => resolveRustKernelBin(emptyDir, { AF_KERNEL_BIN: path.join(emptyDir, 'missing-bin') }),
      /cargo build --release -p agentflagship-kernel/,
    );
  } finally {
    rmSync(emptyDir, { recursive: true, force: true });
  }
});

test('buildIsolatedEnv redirects user dirs and strips caller secrets', () => {
  const homeDir = mkdtempSync(path.join(tmpdir(), 'af-browser-env-'));
  const saved = {
    OPENAI_API_KEY: process.env.OPENAI_API_KEY,
    ANTHROPIC_API_KEY: process.env.ANTHROPIC_API_KEY,
    AF_DESKTOP_KERNEL: process.env.AF_DESKTOP_KERNEL,
    HOMEDRIVE: process.env.HOMEDRIVE,
    HOMEPATH: process.env.HOMEPATH,
  };
  process.env.OPENAI_API_KEY = 'sk-test-must-not-leak';
  process.env.ANTHROPIC_API_KEY = 'sk-ant-must-not-leak';
  process.env.AF_DESKTOP_KERNEL = 'ts';
  try {
    const workspace = path.join(homeDir, 'last-seat');
    const uiDist = path.join(homeDir, 'ui');
    const env = buildIsolatedEnv({
      homeDir,
      workspace,
      uiDist,
      port: 0,
      pathDirs: [path.join(homeDir, 'bin')],
    });
    assert.equal(env.HOME, homeDir);
    assert.equal(env.USERPROFILE, homeDir);
    assert.ok(env.APPDATA?.startsWith(homeDir));
    assert.ok(env.LOCALAPPDATA?.startsWith(homeDir));
    assert.ok(env.XDG_CONFIG_HOME?.startsWith(homeDir));
    assert.ok(env.TMPDIR?.startsWith(homeDir));
    assert.equal(env.HOMEDRIVE, undefined);
    assert.equal(env.HOMEPATH, undefined);
    assert.equal(env.OPENAI_API_KEY, undefined);
    assert.equal(env.ANTHROPIC_API_KEY, undefined);
    assert.equal(env.AF_DESKTOP_KERNEL, undefined);
    assert.equal(env.AGENT_OFFICE_WORKSPACE, workspace);
    assert.equal(env.AGENT_OFFICE_UI_DIST, uiDist);
  } finally {
    for (const [k, v] of Object.entries(saved)) {
      if (v === undefined) delete process.env[k];
      else process.env[k] = v;
    }
    rmSync(homeDir, { recursive: true, force: true });
  }
});

test('prepareIsolatedBin installs only requested CLI stubs first on PATH', () => {
  const dir = mkdtempSync(path.join(tmpdir(), 'af-browser-bin-'));
  try {
    const binDir = path.join(dir, 'bin');
    const dirs = prepareIsolatedBin(binDir, ['claude', 'codex']);
    assert.equal(dirs[0], binDir);
    const ext = process.platform === 'win32' ? '.cmd' : '';
    assert.ok(existsSync(path.join(binDir, 'claude' + ext)));
    assert.ok(existsSync(path.join(binDir, 'codex' + ext)));
    assert.equal(existsSync(path.join(binDir, 'gemini' + ext)), false);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('Rust fixture lifecycle: start, seed via HTTP, stop without leftover process or ready dir', async (t) => {
  let binPath;
  try {
    binPath = resolveRustKernelBin();
  } catch {
    t.skip('Rust release binary not built; covered by verify-desk-browser CI job');
    return;
  }

  const homeDir = mkdtempSync(path.join(tmpdir(), 'af-browser-selftest-'));
  const workspace = path.join(homeDir, 'last-seat');
  mkdirSync(workspace, { recursive: true });
  let kernel;
  let pid;
  let readyDir;
  try {
    kernel = await startRustFixtureKernel({
      homeDir,
      workspace,
      port: 0,
      installedClis: [],
      binPath,
    });
    pid = kernel.child.pid;
    readyDir = kernel.readyDir;
    assert.ok(pid && isPidAlive(pid), 'kernel process should be alive after ready');

    const health = await kernel.api('GET', '/api/health');
    assert.equal(health.status, 200);
    assert.equal(health.body.ok, true);

    const created = await kernel.api('POST', '/api/sessions', { title: '夹具自检会话' });
    assert.ok(created.status === 200 || created.status === 201);
    const sessions = await kernel.api('GET', '/api/sessions');
    assert.equal(sessions.status, 200);
    const list = Array.isArray(sessions.body) ? sessions.body : sessions.body.sessions;
    assert.ok(list.some((s) => s.title === '夹具自检会话'));

    // Verify isolated database was created inside homeDir, not the real user profile.
    assert.ok(existsSync(path.join(homeDir, '.agenthub', 'history.db')));
    assert.ok(readFileSync(path.join(homeDir, '.agenthub', 'history.db')).length > 0);

    const code = await kernel.stop();
    assert.equal(code, 0, 'Rust kernel should exit cleanly with code 0 on stdin EOF');
    assert.equal(isPidAlive(pid), false, 'kernel process must not remain alive after stop()');
    assert.equal(existsSync(readyDir), false, 'ready directory must be removed after stop()');
  } finally {
    if (kernel) await kernel.stop();
    rmSync(homeDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  }
  assert.equal(existsSync(homeDir), false, 'temporary home directory must be removable after stop()');
});
