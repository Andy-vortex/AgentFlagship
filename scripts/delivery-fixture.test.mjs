// Self-tests for the Rust browser fixture (scripts/delivery-fixture-rust.mts):
// - Pure unit checks for binary resolution, environment isolation, and isolated stub PATH;
// - Live lifecycle check (start -> seed -> HTTP check -> stop -> verify process exited & temp cleaned)
//   when the Rust release binary is present (explicitly skipped in jobs without a Rust build and
//   covered by the verify-desk-browser CI job).
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { test } from 'node:test';
import {
  buildIsolatedEnv,
  prepareIsolatedBin,
  resolveRustKernelBin,
  startRustFixtureKernel,
  syncCrowdStubs,
  waitForSeed,
} from './delivery-fixture-rust.mts';

function freePort() {
  return new Promise((resolve, reject) => {
    const srv = createServer();
    srv.once('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const addr = srv.address();
      srv.close(() => resolve(addr.port));
    });
  });
}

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

test('Rust fixture lifecycle: start, seed via HTTP, stop without leftover process or ready dir', async () => {
  const binPath = resolveRustKernelBin();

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
    assert.equal(readFileSync(path.join(homeDir, 'kernel.pid'), 'utf8'), String(pid), 'the browser scripts wait on this pid');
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

test('syncCrowdStubs grows and shrinks isolated CLI stubs cleanly', () => {
  const dir = mkdtempSync(path.join(tmpdir(), 'af-browser-crowd-'));
  try {
    const binDir = path.join(dir, 'bin');
    const ext = process.platform === 'win32' ? '.cmd' : '';
    assert.equal(syncCrowdStubs(binDir, 20), 20);
    assert.ok(existsSync(path.join(binDir, 'claude' + ext)));
    assert.ok(existsSync(path.join(binDir, 'auggie' + ext)));
    assert.equal(syncCrowdStubs(binDir, 5), 5);
    assert.ok(existsSync(path.join(binDir, 'agy' + ext)));
    assert.equal(existsSync(path.join(binDir, 'grok' + ext)), false);
    assert.equal(existsSync(path.join(binDir, 'auggie' + ext)), false);
    assert.equal(syncCrowdStubs(binDir, 20), 20);
    assert.ok(existsSync(path.join(binDir, 'grok' + ext)));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('Rust fixture RC control channel and STATES scenario self-test', async () => {
  resolveRustKernelBin();

  const runFixture = async (scenario, fn) => {
    const homeDir = mkdtempSync(path.join(tmpdir(), 'af-browser-ctrl-'));
    const port = await freePort();
    const homeArg = homeDir.split(path.sep).join('/');
    const env = {
      ...process.env,
      HOME: homeArg,
      USERPROFILE: homeArg,
      TEMP: homeDir,
      TMP: homeDir,
      TMPDIR: homeDir,
    };
    const proc = spawn(
      process.execPath,
      [
        '--experimental-strip-types',
        'scripts/delivery-fixture.mts',
        String(port),
        scenario,
        '--exit-when-stdin-closes',
      ],
      { env, stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true },
    );
    const waiters = [];
    let sawStopped = false;
    let ready = false;
    const rl = createInterface({ input: proc.stdout });
    const rlClosed = new Promise((resolve) => rl.once('close', resolve));
    const procExited = new Promise((resolve) =>
      proc.once('exit', (code, signal) => resolve({ code, signal })),
    );
    rl.on('line', (line) => {
      if (line === 'AF_STOPPED') sawStopped = true;
      for (let i = waiters.length - 1; i >= 0; i--) {
        if (waiters[i].match(line)) {
          const [w] = waiters.splice(i, 1);
          w.resolve(line);
        }
      }
    });
    const waitLine = (prefix) =>
      new Promise((resolve, reject) => {
        const w = { match: (l) => l.startsWith(prefix), resolve, reject };
        waiters.push(w);
        proc.once('exit', (code) => {
          const idx = waiters.indexOf(w);
          if (idx !== -1) {
            waiters.splice(idx, 1);
            reject(new Error(`fixture (${scenario}) exited with ${code} waiting for ${prefix}`));
          }
        });
      });
    let bodyErr;
    let cleanupErr;
    try {
      await waitLine('AF_READY');
      ready = true;
      const token = readFileSync(path.join(homeDir, 'fixture-session'), 'utf8').trim();
      const getJson = async (apiPath) => {
        const res = await fetch(`http://127.0.0.1:${port}${apiPath}`, {
          headers: { Authorization: `Bearer ${token}` },
        });
        assert.equal(res.status, 200);
        return res.json();
      };
      await fn({ proc, waitLine, getJson });
    } catch (err) {
      bodyErr = err;
    } finally {
      try {
        const exitedBeforeReady = !ready && (proc.exitCode !== null || proc.signalCode !== null);
        if (!exitedBeforeReady) {
          if (proc.exitCode === null && proc.signalCode === null) {
            const stoppedLine = sawStopped ? Promise.resolve('AF_STOPPED') : waitLine('AF_STOPPED').catch(() => {});
            proc.stdin.end();
            let timer;
            const timeout = new Promise((_, reject) => {
              timer = setTimeout(() => {
                if (proc.pid && proc.exitCode === null && proc.signalCode === null) {
                  try {
                    process.kill(proc.pid, 'SIGKILL');
                  } catch {
                    // ignore
                  }
                }
                reject(new Error(`夹具在 60 秒内没有正常收尾 (${scenario})`));
              }, 60_000);
            });
            try {
              await Promise.race([procExited, timeout]);
            } finally {
              clearTimeout(timer);
            }
            let drainTimer;
            await Promise.race([
              Promise.all([stoppedLine, rlClosed]),
              new Promise((r) => {
                drainTimer = setTimeout(r, 2000);
              }),
            ]).finally(() => clearTimeout(drainTimer));
          } else {
            let drainTimer;
            await Promise.race([
              rlClosed,
              new Promise((r) => {
                drainTimer = setTimeout(r, 2000);
              }),
            ]).finally(() => clearTimeout(drainTimer));
          }
          assert.equal(
            proc.exitCode,
            0,
            `fixture (${scenario}) exited with code ${proc.exitCode} (signal ${proc.signalCode})`,
          );
          assert.equal(sawStopped, true, `fixture (${scenario}) exited without printing AF_STOPPED`);
        }
      } catch (err) {
        cleanupErr = err;
      } finally {
        rl.close();
        try {
          rmSync(homeDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
        } catch (err) {
          if (!cleanupErr) cleanupErr = err;
        }
      }
    }
    if (bodyErr) {
      if (cleanupErr) {
        if (bodyErr instanceof Error && bodyErr.cause === undefined) {
          bodyErr.cause = cleanupErr;
        } else if (bodyErr instanceof Error) {
          bodyErr.message += ` (cleanup error: ${cleanupErr instanceof Error ? cleanupErr.message : String(cleanupErr)})`;
        }
      }
      throw bodyErr;
    }
    if (cleanupErr) throw cleanupErr;
    assert.equal(existsSync(homeDir), false);
  };

  await runFixture('RC', async ({ proc, waitLine, getJson }) => {
    const p1 = waitLine('STORED hello-ctrl');
    proc.stdin.write('INSERT_MESSAGE hello-ctrl\n');
    await p1;
    const p2 = waitLine('STORED_BATCH 3');
    proc.stdin.write('INSERT_MESSAGES 3 BATCH-\n');
    await p2;
    const boot = await getJson('/api/bootstrap?timeline=1');
    const contents = boot.activeSession.messages.map((m) => m.content);
    for (const expected of ['hello-ctrl', 'BATCH-1', 'BATCH-2', 'BATCH-3']) {
      assert.ok(contents.includes(expected), `missing ${expected} in ${JSON.stringify(contents)}`);
    }
  });

  await runFixture('STATES', async ({ getJson }) => {
    const boot = await getJson('/api/bootstrap');
    const threads = boot.activeSession.threads;
    assert.equal(threads.length, 7);
    const statuses = new Set(threads.map((th) => th.status));
    for (const s of ['RUNNING', 'PENDING', 'FAILED', 'REVIEWING', 'REWORKING', 'DONE']) {
      assert.ok(statuses.has(s), `missing status ${s}`);
    }
  });
});

/** A seeding kernel under the test's control. */
const seedKernel = (over = {}) => ({ gone: () => undefined, errors: () => [], ...over });

/** So that a wait that wrongly goes on fails its assertion instead of hanging; no passing run gets near it. */
const GUARD = 30_000;

/** Gives one state per look, then repeats the last. */
const looks = (...states) => {
  let i = 0;
  return async () => states[Math.min(i++, states.length - 1)];
};

test('a seeding wait ends on the kernel\'s own success, however slow each look is', async () => {
  const value = await waitForSeed(seedKernel(), 's', 'a step', looks({ state: 'A' }, { state: 'B' }, { done: 7 }), GUARD);
  assert.equal(value, 7);
});

test('a seeding wait stops at once when the step can no longer succeed, naming the step and its states', async () => {
  await assert.rejects(
    waitForSeed(seedKernel(), 's', 'a step', looks({ state: 'A' }, { state: 'B' }, { failed: 'ended as REWORK' }), GUARD),
    /step "a step": ended as REWORK\. States seen: A @\d+ms -> B @\d+ms$/,
  );
});

test('a seeding wait stops on a kernel error of its own session and on a dead kernel, but a success wins', async () => {
  const errors = (id) => (id === 'mine' ? ['no plan'] : []);
  await assert.rejects(waitForSeed(seedKernel({ errors }), 'mine', 'x', looks({ state: 'A' }), GUARD), /the kernel reported: no plan/);
  assert.equal(await waitForSeed(seedKernel({ errors }), 'other', 'x', looks({ state: 'A' }, { done: 1 }), GUARD), 1);
  assert.equal(await waitForSeed(seedKernel({ errors }), 'mine', 'x', looks({ done: 1 }), GUARD), 1);
  const gone = () => 'the kernel exited (code 3)';
  await assert.rejects(waitForSeed(seedKernel({ gone }), 's', 'x', looks({ state: 'A' }), GUARD), /exited \(code 3\)/);
  await assert.rejects(
    waitForSeed(seedKernel({ gone }), 's', 'x', async () => { throw new Error('fetch failed'); }, GUARD),
    /exited \(code 3\)/,
  );
});

test('a seeding wait that never moves ends at the hang guard with the state it hung in', async () => {
  await assert.rejects(
    waitForSeed(seedKernel(), 's', 'stuck step', looks({ state: 'A' }), 0),
    /step "stuck step": no result after 0 ms \(hang guard\)\. States seen: A @\d+ms/,
  );
});
