// Unit tests for src/kernel-launch.ts (Rust kernel launch path) against a fake kernel
// (test/fixtures/fake-kernel.mjs). Nothing here writes to the real ~/.agenthub: the launcher only
// logs through the callback it is given, and every file lives in a temporary directory.
//
// Platform differences, asserted explicitly where they matter:
//   - Windows has no SIGTERM: Node's kill('SIGTERM') is TerminateProcess. So the Rust path never
//     sends SIGTERM on Windows.
//   - POSIX: the Rust path sends one SIGTERM at 8 s before the forced kill at 10 s.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { EventEmitter } from 'node:events';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import {
  KERNEL_EXIT_ALREADY_RUNNING,
  MAX_LINE_BUFFER_CHARS,
  KernelLauncher,
  buildRustKernelPlan,
  createLineSplitter,
  defaultKernelTimings,
  describeRustStartFailure,
  extractKernelAlreadyRunningMessage,
  findAvailablePort,
  isKernelAlreadyRunningError,
  kernelSpawnOptions,
  readReadyFile,
  resolveKernelMode,
  resolveRustKernelBinary,
  rustKernelBinaryName,
} from '../src/kernel-launch.ts';
import { DEFAULT_RESTART_POLICY, KernelRestarter } from '../src/kernel-restart.ts';
import { getTestCleanup, isProcessAlive } from './fixtures/test-cleanup.mjs';

const fakeKernel = fileURLToPath(new URL('./fixtures/fake-kernel.mjs', import.meta.url));
const isWindows = process.platform === 'win32';
const TOKEN = 'a'.repeat(43);

/** A temporary directory, removed after all tracked child processes in the test have exited. */
function tempRoot(t, register = true) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'af-launch-test-'));
  if (register) getTestCleanup(t).addTempDir(dir);
  return dir;
}

function readEvents(file) {
  if (!fs.existsSync(file)) return [];
  return fs.readFileSync(file, 'utf8').split('\n').filter(Boolean).map(line => JSON.parse(line));
}

function isAlive(pid) {
  return isProcessAlive(pid);
}

async function waitFor(predicate, timeoutMs = 5000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await predicate()) return true;
    await new Promise(r => setTimeout(r, 25));
  }
  return false;
}

function getStatus(port, pathname, token) {
  return new Promise((resolve, reject) => {
    const req = http.get({ hostname: '127.0.0.1', port, path: pathname, headers: token ? { Authorization: 'Bearer ' + token } : {} }, res => {
      res.resume();
      res.on('end', () => resolve(res.statusCode));
    });
    req.on('error', reject);
  });
}

function triggerCrash(port, token) {
  return new Promise((resolve, reject) => {
    const req = http.request(
      {
        hostname: '127.0.0.1',
        port,
        path: '/__test/crash',
        method: 'POST',
        headers: { Authorization: 'Bearer ' + token, Connection: 'close' },
      },
      res => {
        res.resume();
        res.on('end', () => {
          if (res.statusCode === 200) resolve();
          else reject(new Error(`unexpected /__test/crash status ${res.statusCode}`));
        });
      },
    );
    req.on('error', reject);
    req.end();
  });
}

/** A launcher plus a fake kernel started through the real spawn path (only the command differs). */
function harness(t, { fakeEnv = {}, timings, preferredPort = 3001 } = {}) {
  const root = tempRoot(t);
  const eventsFile = path.join(root, 'events.jsonl');
  const logs = [];
  const launcher = getTestCleanup(t).createLauncher('harness', {
    log: (level, scope, message, detail) => logs.push({ level, scope, message, detail }),
    timings,
    tmpDir: root,
  });
  const shellEnv = {
    ...process.env,
    FAKE_EVENTS_FILE: eventsFile,
    AF_DESKTOP_KERNEL: 'rust',
    AF_KERNEL_BIN: 'should-not-reach-the-kernel',
    ...fakeEnv,
  };
  const workspaceDir = path.join(root, 'workspace');
  const plan = port => {
    const p = buildRustKernelPlan({ bin: process.execPath, port, shellEnv, workspaceDir });
    // The fake kernel is a script, so it runs under node; everything else is the real Rust plan.
    return { ...p, args: [fakeKernel], cwd: root };
  };
  return {
    root, eventsFile, logs, launcher, workspaceDir,
    start: () => launcher.start({ preferredPort, plan }),
    events: () => readEvents(eventsFile),
    scopes: () => logs.map(l => l.scope),
  };
}

// ---------------------------------------------------------------------------
// The switch, the plans and the binary lookup (pure)

test('AF_DESKTOP_KERNEL：不设、为空或 rust 放行；显式设为 ts 报“TS 内核已移除”，其他值也报错', () => {
  assert.equal(resolveKernelMode({}), 'rust');
  assert.equal(resolveKernelMode({ AF_DESKTOP_KERNEL: '' }), 'rust');
  assert.equal(resolveKernelMode({ AF_DESKTOP_KERNEL: 'Rust' }), 'rust');
  assert.throws(() => resolveKernelMode({ AF_DESKTOP_KERNEL: 'ts' }), /TS 内核已移除/);
  assert.throws(() => resolveKernelMode({ AF_DESKTOP_KERNEL: ' TS ' }), /TS 内核已移除/);
  assert.throws(() => resolveKernelMode({ AF_DESKTOP_KERNEL: 'node' }), /TS 内核已移除/);
});

test('时限：Rust 就绪 30 秒；关 stdin 后 10 秒强杀，POSIX 在 8 秒补 SIGTERM', () => {
  const rust = defaultKernelTimings('darwin');
  assert.equal(rust.readyTimeoutMs, 30000);
  assert.equal(rust.stopGraceMs, 10000);
  assert.equal(rust.stopSigtermAtMs, 8000);
  assert.equal(defaultKernelTimings('linux').stopSigtermAtMs, 8000);
  assert.equal(defaultKernelTimings('win32').stopSigtermAtMs, null, 'Windows: SIGTERM would be TerminateProcess');
});

test('Rust 启动计划：直接执行二进制，传 HOST/PORT/工作区/UI，不带开关变量和 ELECTRON_RUN_AS_NODE，不弹窗', () => {
  const bin = path.join(path.sep + 'app', 'resources', 'kernel', 'agentflagship-kernel');
  const plan = buildRustKernelPlan({
    bin, port: 4100, workspaceDir: '/ws', uiDistDir: '/ui',
    shellEnv: { PATH: '/bin', AF_DESKTOP_KERNEL: 'rust', AF_KERNEL_BIN: '/x', ELECTRON_RUN_AS_NODE: '1', AF_UNIT_PRICES: '{}' },
  });
  assert.equal(plan.command, bin);
  assert.deepEqual(plan.args, [], 'the launcher appends --ready-file and --exit-when-stdin-closes');
  assert.equal(plan.cwd, path.dirname(bin));
  assert.deepEqual(plan.env, { PATH: '/bin', AF_UNIT_PRICES: '{}', HOST: '127.0.0.1', PORT: '4100', AGENT_OFFICE_WORKSPACE: '/ws', AGENT_OFFICE_UI_DIST: '/ui' });
  const options = kernelSpawnOptions(plan);
  assert.deepEqual(options.stdio, ['pipe', 'pipe', 'pipe']);
  assert.equal(options.windowsHide, true);
  assert.equal('AGENT_OFFICE_UI_DIST' in buildRustKernelPlan({ bin, port: 1, workspaceDir: '/ws', shellEnv: {} }).env, false);
});

test('Rust 二进制：打包态在 resources/kernel；开发态 AF_KERNEL_BIN 优先，其次 target/release，不回退 debug', () => {
  assert.equal(rustKernelBinaryName('win32'), 'agentflagship-kernel.exe');
  assert.equal(rustKernelBinaryName('darwin'), 'agentflagship-kernel');
  const repoRoot = path.resolve('/repo');
  const resourcesPath = path.resolve('/app/resources');
  const packagedBin = path.join(resourcesPath, 'kernel', 'agentflagship-kernel.exe');
  const has = (...files) => file => files.includes(file);

  assert.deepEqual(resolveRustKernelBinary({ packaged: true, resourcesPath, repoRoot, platform: 'win32', env: { AF_KERNEL_BIN: '/elsewhere' }, exists: has(packagedBin, path.resolve('/elsewhere')) }), { bin: packagedBin }, 'packaged ignores AF_KERNEL_BIN');
  const missing = resolveRustKernelBinary({ packaged: true, resourcesPath, repoRoot, platform: 'win32', exists: has() });
  assert.match(missing.error, /找不到 AgentFlagship 后台程序/);
  assert.ok(missing.error.includes(packagedBin));

  const release = path.join(repoRoot, 'target', 'release', 'agentflagship-kernel');
  const debug = path.join(repoRoot, 'target', 'debug', 'agentflagship-kernel');
  assert.deepEqual(resolveRustKernelBinary({ packaged: false, repoRoot, platform: 'linux', env: {}, exists: has(release) }), { bin: release });
  const kept = path.resolve('/kept/release/agentflagship-kernel');
  assert.deepEqual(resolveRustKernelBinary({ packaged: false, repoRoot, platform: 'linux', env: { CARGO_TARGET_DIR: path.resolve('/kept') }, exists: has(release, kept) }), { bin: kept }, 'where cargo builds');
  const override = path.resolve('/custom/kernel');
  assert.deepEqual(resolveRustKernelBinary({ packaged: false, repoRoot, platform: 'linux', env: { AF_KERNEL_BIN: override }, exists: has(release, override) }), { bin: override });
  assert.match(resolveRustKernelBinary({ packaged: false, repoRoot, platform: 'linux', env: { AF_KERNEL_BIN: override }, exists: has(release) }).error, /AF_KERNEL_BIN 指向的 Rust 内核不存在/, 'an explicit override that is missing is an error, not a fallback');
  const noRelease = resolveRustKernelBinary({ packaged: false, repoRoot, platform: 'linux', env: {}, exists: has(debug) });
  assert.match(noRelease.error, /cargo build --release -p agentflagship-kernel/);
});

test('ready 文件：没有、完整、端口不符、令牌不对、不是 JSON', t => {
  const root = tempRoot(t);
  const file = path.join(root, 'ready.json');
  assert.deepEqual(readReadyFile(file, 4000), { state: 'absent' });
  fs.writeFileSync(file, JSON.stringify({ type: 'kernel-ready', port: 4000, token: TOKEN }));
  assert.deepEqual(readReadyFile(file, 4000), { state: 'ready', token: TOKEN });
  assert.equal(readReadyFile(file, 4001).state, 'invalid');
  fs.writeFileSync(file, JSON.stringify({ type: 'kernel-ready', port: 4000, token: 'short' }));
  assert.equal(readReadyFile(file, 4000).state, 'invalid');
  fs.writeFileSync(file, JSON.stringify({ type: 'other', port: 4000, token: TOKEN }));
  assert.equal(readReadyFile(file, 4000).state, 'invalid');
  fs.writeFileSync(file, '{');
  assert.equal(readReadyFile(file, 4000).state, 'invalid');
});

test('Rust 启动失败的提示：spawn 失败、数据库过新、备份失败、端口、超时', () => {
  assert.match(describeRustStartFailure({ tail: '', spawnErrorCode: 'ENOENT' }), /无法运行 AgentFlagship 后台程序（ENOENT）/);
  assert.match(describeRustStartFailure({ tail: '数据库版本 9 高于本内核支持的版本 6，请使用更新的内核' }), /更新版本的 AgentFlagship 创建的/);
  assert.match(describeRustStartFailure({ tail: '升级前备份失败，已停止启动，请检查磁盘和权限: x' }), /备份没有成功/);
  const taken = describeRustStartFailure({ tail: '[AgentFlagship Kernel] 启动失败: 历史数据库正被另一个程序占用（通常是另一个 AgentFlagship 内核正在准备数据），等了 5 秒还没有轮到' });
  assert.match(taken, /稍等片刻再打开/);
  assert.doesNotMatch(taken, /磁盘|权限/, 'another kernel is no matter of the disk');
  assert.match(describeRustStartFailure({ tail: '[AgentFlagship Kernel] 启动失败: 无法监听 127.0.0.1:3001: in use' }), /端口被占用/);
  assert.equal(describeRustStartFailure({ tail: '无法监听退出信号' }), null, 'the signal-watch warning is not a bind failure');
  assert.match(describeRustStartFailure({ tail: '', timedOut: true }), /杀毒软件/);
  assert.equal(describeRustStartFailure({ tail: 'something else' }), null);
});

// ---------------------------------------------------------------------------
// Rust path against the fake kernel (ready file, stdin)

test('Rust 路径：传 --ready-file 和 --exit-when-stdin-closes，读 ready 文件后查 /api/health 就绪', async t => {
  const h = harness(t);
  const result = await h.start();
  const token = h.launcher.getSessionToken();
  assert.equal(await getStatus(result.port, '/api/health', token), 200);
  const [started] = h.events();
  assert.equal(started.pid, h.launcher.getPid());
  assert.equal(started.hasIpc, false, 'no Node IPC channel');
  assert.equal(started.port, result.port);
  assert.equal(started.host, '127.0.0.1');
  assert.equal(started.workspace, h.workspaceDir);
  assert.deepEqual(started.switchVars, [], 'switch variables do not reach the kernel');
  assert.equal(started.argv.length, 3);
  assert.equal(started.argv[0], '--ready-file');
  assert.equal(started.argv[2], '--exit-when-stdin-closes');
  const readyFile = started.argv[1];
  assert.equal(path.dirname(path.dirname(readyFile)), h.root, 'ready file sits in a private af-ready-* directory');
  assert.match(path.basename(path.dirname(readyFile)), /^af-ready-/);
  if (!isWindows) assert.equal(started.readyDirMode, 0o700, 'only the current user can enter it');
  assert.equal(h.events().find(e => e.event === 'ready').token, token, 'the token came from the ready file');
  assert.equal(fs.existsSync(readyFile), false, 'ready file deleted as soon as it was read');
  assert.equal(fs.existsSync(path.dirname(readyFile)), false, 'its directory too');
  assert.deepEqual(h.scopes().filter(s => s !== 'STDOUT'), ['SPAWN', 'READY']);
  assert.equal(h.logs[0].detail.mode, 'rust');

  const outcome = await h.launcher.stop();
  assert.equal(outcome.how, 'exited');
  assert.equal(outcome.code, 0, 'closing stdin lets the kernel exit on its own');
  assert.ok(h.events().some(e => e.event === 'stdin-closed'));
  assert.equal(h.events().some(e => e.event === 'sigterm'), false, 'no signal when stdin suffices');
  assert.equal(fs.existsSync(path.dirname(readyFile)), false, 'ready directory removed');
  assert.ok(h.logs.some(l => l.scope === 'STOP' && l.level === 'INFO'));
  assert.equal(h.logs.some(l => l.scope === 'EXIT'), false, 'a requested stop is not logged as an exit');
});

test('Rust 路径：ready 文件迟迟不出现时按时限报超时，关 stdin 停掉内核并删掉 ready 目录', async t => {
  const h = harness(t, { fakeEnv: { FAKE_MODE: 'no-ready' }, timings: { readyTimeoutMs: 1200 } });
  const startedAt = Date.now();
  await assert.rejects(h.start(), error => {
    assert.match(error.message, /若装有杀毒软件，首次启动可能较慢，请重试。\n启动 AgentFlagship 调度内核超时（端口 \d+）/);
    return true;
  });
  assert.ok(Date.now() - startedAt >= 1200);
  const [started] = h.events();
  assert.ok(await waitFor(() => !isAlive(started.pid)));
  assert.ok(h.events().some(e => e.event === 'stdin-closed'), 'stopped by closing stdin');
  assert.equal(fs.existsSync(started.argv[1]), false, 'no ready file left behind after a timeout');
  assert.equal(fs.existsSync(path.dirname(started.argv[1])), false);
  assert.ok(h.scopes().includes('TIMEOUT'));
});

test('Rust 路径：就绪前退出，带上翻译后的提示和日志尾部', async t => {
  const h = harness(t, {
    fakeEnv: { FAKE_MODE: 'exit-early', FAKE_EXIT_CODE: '1', FAKE_STDERR: '[AgentFlagship Kernel] 启动失败: 数据库版本 9 高于本内核支持的版本 6，请使用更新的内核；数据库未被改动' },
  });
  await assert.rejects(h.start(), error => {
    assert.match(error.message, /^你的数据是更新版本的 AgentFlagship 创建的/);
    assert.match(error.message, /Kernel 进程意外退出 \(code=1, signal=null\)/);
    assert.match(error.message, /数据库版本 9 高于本内核支持的版本 6/);
    return true;
  });
  assert.equal(fs.readdirSync(h.root).filter(f => f.startsWith('af-ready-')).length, 0, 'ready directory removed');
});

test('Rust 路径：内核写出的 ready 文件端口不符时立即失败，不干等到超时', async t => {
  const h = harness(t, { fakeEnv: { FAKE_MODE: 'bad-ready' } });
  const startedAt = Date.now();
  await assert.rejects(h.start(), /就绪文件内容无效（端口/);
  assert.ok(Date.now() - startedAt < 10000);
  const [started] = h.events();
  assert.ok(await waitFor(() => !isAlive(started.pid)));
});

test('Rust 路径：spawn 失败（二进制不存在）时给出“安装可能不完整”的提示', async t => {
  const root = tempRoot(t);
  const logs = [];
  const launcher = getTestCleanup(t).createLauncher('missing-bin-launcher', {
    log: (level, scope, message) => logs.push({ level, scope, message }),
    tmpDir: root,
  });
  const bin = path.join(root, 'missing', rustKernelBinaryName());
  await assert.rejects(
    launcher.start({ preferredPort: 3001, plan: port => buildRustKernelPlan({ bin, port, shellEnv: {}, workspaceDir: root }) }),
    /无法运行 AgentFlagship 后台程序（ENOENT）[\s\S]*内核子进程启动失败（ENOENT）/,
  );
  assert.deepEqual(await launcher.stop(), { how: 'not-running' });
  assert.equal(fs.readdirSync(root).length, 0, 'ready directory removed');
});

test('Rust 路径：探测后端口被抢占（内核报无法监听）时换端口重试一次', async t => {
  const first = await findAvailablePort(20000 + Math.floor(Math.random() * 20000));
  const h = harness(t, { preferredPort: first, fakeEnv: { FAKE_BIND_FAIL_PORT: String(first) } });
  const result = await h.start();
  assert.notEqual(result.port, first);
  assert.ok(result.port > first);
  const starts = h.events().filter(e => e.event === 'start');
  assert.deepEqual(starts.map(e => e.port), [first, result.port]);
  assert.ok(h.logs.some(l => l.scope === 'BOOT' && l.level === 'WARN' && l.message.includes(`端口 ${first} 被占用`)));
});

test('Rust 路径：就绪后崩溃走共用的重启策略（第 1 次间隔 1 秒），重启后是新进程、新令牌', async t => {
  const h = harness(t);
  const statuses = [];
  const delays = [];
  let restarted;
  const done = new Promise(resolve => { restarted = resolve; });
  const restarter = new KernelRestarter({
    start: () => h.start(),
    stopStarted: () => h.launcher.stop(),
    onStatus: (status, result) => {
      statuses.push(status);
      if (status.state === 'restarted') restarted(result);
    },
    // The real policy; only the wait is shortened so the test does not sleep for a second.
    schedule: (fn, ms) => {
      delays.push(ms);
      const timer = setTimeout(fn, 0);
      return { cancel: () => clearTimeout(timer) };
    },
  });
  const reasons = [];
  h.launcher.onUnexpectedExit = (code, signal) => {
    reasons.push({ code, signal });
    restarter.handleUnexpectedExit(`code=${code}`);
  };
  getTestCleanup(t).addPreStop('restarter', () => restarter.stop());

  const first = await h.start();
  const firstPid = h.launcher.getPid();
  const firstToken = h.launcher.getSessionToken();
  await triggerCrash(first.port, firstToken);
  const second = await done;
  assert.deepEqual(reasons, [{ code: 3, signal: null }]);
  assert.deepEqual(delays, [DEFAULT_RESTART_POLICY.delaysMs[0]]);
  assert.deepEqual(statuses.map(s => s.state), ['restarting', 'restarted']);
  assert.notEqual(h.launcher.getPid(), firstPid);
  assert.notEqual(h.launcher.getSessionToken(), firstToken);
  assert.equal(await getStatus(second.port, '/api/health', h.launcher.getSessionToken()), 200);
  assert.ok(first.port > 0);
  assert.ok(h.logs.some(l => l.scope === 'EXIT' && l.level === 'ERROR' && l.message.includes('code=3')));
  assert.equal((await h.launcher.stop()).how, 'exited');
});

test('Rust 路径：关 stdin 后不退出的内核按默认时限等满 10 秒才强杀，杀的是我们启动的那个 PID', async t => {
  const h = harness(t, { fakeEnv: { FAKE_IGNORE_STDIN: '1', FAKE_IGNORE_SIGTERM: '1' } });
  await h.start();
  const pid = h.launcher.getPid();
  const [started] = h.events();
  assert.equal(started.pid, pid, 'the PID we hold is the kernel that started');
  const stopping = h.launcher.stop();
  // Halfway through the grace period the kernel is still there: nothing was killed early.
  await new Promise(r => setTimeout(r, 5000));
  assert.equal(isAlive(pid), true, 'still alive 5 s after stdin closed');
  const outcome = await stopping;
  assert.equal(outcome.how, 'killed');
  assert.ok(outcome.elapsedMs >= 10000 && outcome.elapsedMs < 13000, `killed after ${outcome.elapsedMs} ms`);
  assert.equal(isAlive(pid), false, 'that PID is gone');
  const events = h.events();
  const closedAt = events.find(e => e.event === 'stdin-closed')?.at;
  assert.ok(closedAt, 'stdin was closed first');
  const sigterm = events.find(e => e.event === 'sigterm');
  if (isWindows) {
    assert.equal(sigterm, undefined, 'Windows: no SIGTERM (it would be TerminateProcess)');
    assert.equal(outcome.signal ?? 'SIGKILL', 'SIGKILL');
  } else {
    assert.ok(sigterm, 'POSIX: one SIGTERM before the kill');
    const at = sigterm.at - closedAt;
    assert.ok(at >= 7500 && at < 9500, `SIGTERM ${at} ms after stdin closed`);
    assert.equal(outcome.signal, 'SIGKILL');
  }
  assert.ok(h.logs.some(l => l.scope === 'STOP' && l.level === 'WARN' && l.detail?.pid === pid));
});

test('Rust 路径：关 stdin 不退出、但 SIGTERM 会退出的内核在补发 SIGTERM 后结束（POSIX）', { skip: isWindows && 'Windows has no SIGTERM; covered by the forced-kill test above' }, async t => {
  const h = harness(t, { fakeEnv: { FAKE_IGNORE_STDIN: '1' }, timings: { stopSigtermAtMs: 500, stopGraceMs: 3000 } });
  await h.start();
  const pid = h.launcher.getPid();
  const outcome = await h.launcher.stop();
  assert.equal(outcome.how, 'sigterm');
  assert.ok(outcome.elapsedMs >= 450 && outcome.elapsedMs < 3000);
  assert.equal(isAlive(pid), false);
});

test('Rust 路径：父进程（桌面端）死掉时内核跟着退出', async t => {
  // Run a launcher in a child Node process, let it start the fake kernel, then kill that process
  // and expect the kernel to follow. POSIX: the kernel's stdin pipe closes and it exits by itself.
  // Windows: libuv puts every child in a kill-on-close job, so the kernel is ended together with
  // its parent (before it can notice stdin); either way it must not outlive the desktop app.
  const root = tempRoot(t);
  const eventsFile = path.join(root, 'events.jsonl');
  const script = `
    import { KernelLauncher, buildRustKernelPlan } from ${JSON.stringify(new URL('../src/kernel-launch.ts', import.meta.url).href)};
    const launcher = new KernelLauncher({ log: () => {}, tmpDir: ${JSON.stringify(root)} });
    await launcher.start({ preferredPort: 3001, plan: port => ({ ...buildRustKernelPlan({ bin: process.execPath, port, shellEnv: { ...process.env, FAKE_EVENTS_FILE: ${JSON.stringify(eventsFile)} }, workspaceDir: ${JSON.stringify(root)} }), args: [${JSON.stringify(fakeKernel)}] }) });
    process.stdout.write('ready\\n');
    setInterval(() => {}, 1000);
  `;
  const cleanup = getTestCleanup(t);
  const parent = spawn(process.execPath, ['--experimental-strip-types', '--input-type=module', '-e', script], { stdio: ['ignore', 'pipe', 'inherit'], windowsHide: true });
  cleanup.trackChild('launcher-parent', parent);
  await new Promise((resolve, reject) => {
    parent.stdout.on('data', d => { if (String(d).includes('ready')) resolve(); });
    parent.once('exit', code => reject(new Error('launcher process exited early: ' + code)));
  });
  const kernelPid = readEvents(eventsFile).find(e => e.event === 'start').pid;
  assert.equal(isAlive(kernelPid), true);
  parent.kill('SIGKILL');
  assert.ok(await waitFor(() => !isAlive(kernelPid), 10000), 'the kernel exits when its parent dies');
  if (!isWindows) assert.ok(readEvents(eventsFile).some(e => e.event === 'stdin-closed'), 'POSIX: by noticing stdin close');
});

// ---------------------------------------------------------------------------
// The ready file carries the access token: it must not stay on disk.

test('就绪文件：正常启动后文件已不在（读到令牌立即删除），内核照常可用', async t => {
  const h = harness(t);
  const result = await h.start();
  const readyFile = h.events()[0].argv[1];
  assert.equal(fs.existsSync(readyFile), false);
  assert.deepEqual(fs.readdirSync(h.root).filter(f => f.startsWith('af-ready-')), []);
  assert.equal(await getStatus(result.port, '/api/health', h.launcher.getSessionToken()), 200);
  assert.equal(h.logs.some(l => l.scope === 'READY_FILE'), false, 'no deletion warning');
});

test('就绪文件：启动超时后文件不在', async t => {
  // The kernel writes the ready file but /api/health never passes, so the start times out after the
  // file was read; neither the file nor its directory may remain.
  const h = harness(t, { fakeEnv: { FAKE_HEALTH_FAIL: '1' }, timings: { readyTimeoutMs: 1000 } });
  await assert.rejects(h.start(), /启动 AgentFlagship 调度内核超时/);
  const events = h.events();
  assert.ok(events.some(e => e.event === 'ready'), 'the ready file had been written');
  const readyFile = events[0].argv[1];
  assert.equal(fs.existsSync(readyFile), false);
  assert.deepEqual(fs.readdirSync(h.root).filter(f => f.startsWith('af-ready-')), []);
});

test('就绪文件：删除失败不影响启动，但记一条 WARN', async t => {
  const root = tempRoot(t);
  const logs = [];
  const attempts = [];
  const launcher = getTestCleanup(t).createLauncher('removeDir-fail-launcher', {
    log: (level, scope, message, detail) => logs.push({ level, scope, message, detail }),
    tmpDir: root,
    removeDir: dir => { attempts.push(dir); throw Object.assign(new Error('EPERM: simulated'), { code: 'EPERM' }); },
  });
  const result = await launcher.start({
    preferredPort: 3001,
    plan: port => ({ ...buildRustKernelPlan({ bin: process.execPath, port, shellEnv: { ...process.env }, workspaceDir: root }), args: [fakeKernel], cwd: root }),
  });
  assert.ok(result.port > 0, 'start succeeded');
  assert.equal(await getStatus(result.port, '/api/health', launcher.getSessionToken()), 200);
  assert.equal(attempts.length, 1, 'deletion was attempted right after reading');
  const warning = logs.find(l => l.scope === 'READY_FILE');
  assert.equal(warning.level, 'WARN');
  assert.match(warning.message, /无法删除就绪文件目录（已读取）/);
  assert.equal(warning.detail.code, 'EPERM');
});

// ---------------------------------------------------------------------------
// U3: Rust path restart wiring (old kernel still holding port, max attempts, app quitting)

test('Rust 路径重启：旧内核没死透（旧端口仍被占）时自动换端口拉起新内核', async t => {
  const cleanup = getTestCleanup(t);
  const root = tempRoot(t);
  const eventsFile = path.join(root, 'events.jsonl');
  const logs = [];
  const launcher = cleanup.createLauncher('restart-port-held-launcher', {
    log: (level, scope, message, detail) => logs.push({ level, scope, message, detail }),
    tmpDir: root,
  });
  let holder = null;
  cleanup.addPreStop('port-holder', async () => {
    if (holder) await new Promise(resolve => holder.close(() => resolve()));
  });

  const preferred = await findAvailablePort(22000 + Math.floor(Math.random() * 15000));
  const workspaceDir = path.join(root, 'workspace');
  const makePlan = port => ({
    ...buildRustKernelPlan({
      bin: process.execPath,
      port,
      shellEnv: {
        ...process.env,
        FAKE_EVENTS_FILE: eventsFile,
      },
      workspaceDir,
    }),
    args: [fakeKernel],
    cwd: root,
  });

  const statuses = [];
  let onRestarted;
  const restartedPromise = new Promise(resolve => { onRestarted = resolve; });
  const restarter = new KernelRestarter({
    start: async () => {
      // Simulate a lingering old kernel (or child) still holding the previous port.
      holder = net.createServer();
      await new Promise((resolve, reject) => {
        holder.once('error', reject);
        holder.listen(launcher.getPort(), '127.0.0.1', resolve);
      });
      return launcher.start({ preferredPort: launcher.getPort(), plan: makePlan });
    },
    stopStarted: () => launcher.stop(),
    onStatus: (status, result) => {
      statuses.push(status);
      if (status.state === 'restarted') onRestarted(result);
    },
    schedule: (fn) => {
      const timer = setTimeout(fn, 0);
      return { cancel: () => clearTimeout(timer) };
    },
  });
  launcher.onUnexpectedExit = (code, signal) => {
    restarter.handleUnexpectedExit(`code=${code ?? 'null'},signal=${signal ?? 'null'}`);
  };
  cleanup.addPreStop('restarter', () => restarter.stop());

  const first = await launcher.start({ preferredPort: preferred, plan: makePlan });
  const firstToken = launcher.getSessionToken();
  await triggerCrash(first.port, firstToken);
  const second = await restartedPromise;

  assert.deepEqual(statuses.map(s => s.state), ['restarting', 'restarted']);
  assert.notEqual(second.port, first.port, 'moved off the port held by the lingering process');
  assert.notEqual(launcher.getSessionToken(), firstToken);
  assert.equal(await getStatus(second.port, '/api/health', launcher.getSessionToken()), 200);
  assert.equal((await launcher.stop()).how, 'exited');
});

test('Rust 路径重启：连续失败达到上限后放弃（gave-up），不再继续拉起，手动 retry 可恢复', async t => {
  const cleanup = getTestCleanup(t);
  const root = tempRoot(t);
  const eventsFile = path.join(root, 'events.jsonl');
  const launcher = cleanup.createLauncher('restart-gave-up-launcher', { log: () => {}, tmpDir: root });

  let startCount = 0;
  let forceFail = true;
  const workspaceDir = path.join(root, 'workspace');
  const makePlan = port => {
    const extraEnv = startCount === 1
      ? {}
      : forceFail
        ? { FAKE_MODE: 'exit-early', FAKE_EXIT_CODE: '7', FAKE_STDERR: 'persistent crash' }
        : {};
    return {
      ...buildRustKernelPlan({
        bin: process.execPath,
        port,
        shellEnv: { ...process.env, FAKE_EVENTS_FILE: eventsFile, ...extraEnv },
        workspaceDir,
      }),
      args: [fakeKernel],
      cwd: root,
    };
  };

  const statuses = [];
  const delays = [];
  let onGaveUp;
  const gaveUpPromise = new Promise(resolve => { onGaveUp = resolve; });
  let onRecovered;
  const recoveredPromise = new Promise(resolve => { onRecovered = resolve; });

  const restarter = new KernelRestarter({
    start: () => {
      startCount += 1;
      return launcher.start({ preferredPort: launcher.getPort(), plan: makePlan });
    },
    stopStarted: () => launcher.stop(),
    onStatus: (status, result) => {
      statuses.push(status);
      if (status.state === 'gave-up') onGaveUp(status);
      if (status.state === 'restarted') onRecovered(result);
    },
    schedule: (fn, ms) => {
      delays.push(ms);
      const timer = setTimeout(fn, 0);
      return { cancel: () => clearTimeout(timer) };
    },
  });
  launcher.onUnexpectedExit = (code) => restarter.handleUnexpectedExit(`code=${code}`);
  getTestCleanup(t).addPreStop('restarter', () => restarter.stop());

  startCount = 1;
  const first = await launcher.start({ preferredPort: 3001, plan: makePlan });
  await triggerCrash(first.port, launcher.getSessionToken());
  const gaveUp = await gaveUpPromise;

  assert.equal(gaveUp.state, 'gave-up');
  assert.equal(gaveUp.attempts, DEFAULT_RESTART_POLICY.maxAttempts);
  assert.deepEqual(delays, [...DEFAULT_RESTART_POLICY.delaysMs]);
  assert.equal(startCount, 1 + DEFAULT_RESTART_POLICY.maxAttempts);
  assert.equal(launcher.getPid(), undefined, 'no lingering kernel after giving up');

  // Extra crash notifications while given up must not spawn another kernel.
  restarter.handleUnexpectedExit('code=7');
  assert.equal(delays.length, DEFAULT_RESTART_POLICY.maxAttempts);

  // User clicks Retry after the failure clears: kernel comes back cleanly.
  forceFail = false;
  restarter.retry();
  const recovered = await recoveredPromise;
  assert.equal(await getStatus(recovered.port, '/api/health', launcher.getSessionToken()), 200);
  assert.equal((await launcher.stop()).how, 'exited');
});

test('Rust 路径重启：应用正在关闭时取消待执行重启，且重启进行中刚拉起的内核会被立即停掉', async t => {
  // Part A: app quits while restart is scheduled (pending delay) -> no new process is spawned.
  {
    const cleanup = getTestCleanup(t);
    const root = tempRoot(t);
    const eventsFile = path.join(root, 'events.jsonl');
    const launcher = cleanup.createLauncher('restart-quit-partA', { log: () => {}, tmpDir: root });
    const workspaceDir = path.join(root, 'workspace');
    const makePlan = port => ({
      ...buildRustKernelPlan({
        bin: process.execPath,
        port,
        shellEnv: { ...process.env, FAKE_EVENTS_FILE: eventsFile },
        workspaceDir,
      }),
      args: [fakeKernel],
      cwd: root,
    });

    const statuses = [];
    let scheduled = null;
    let onRestarting;
    const restartingPromise = new Promise(resolve => { onRestarting = resolve; });
    const restarter = new KernelRestarter({
      start: () => launcher.start({ preferredPort: launcher.getPort(), plan: makePlan }),
      stopStarted: () => launcher.stop(),
      onStatus: (status) => {
        statuses.push(status.state);
        if (status.state === 'restarting') onRestarting();
      },
      schedule: (fn) => {
        scheduled = { fn, cancelled: false };
        return { cancel: () => { scheduled.cancelled = true; } };
      },
    });
    launcher.onUnexpectedExit = (code) => restarter.handleUnexpectedExit(`code=${code}`);
    cleanup.addPreStop('restarter-partA', () => restarter.stop());

    const first = await launcher.start({ preferredPort: 3001, plan: makePlan });
    await triggerCrash(first.port, launcher.getSessionToken());
    await restartingPromise;
    assert.ok(scheduled, 'restart was scheduled');

    // Simulate before-quit: stop restarter and launcher.
    restarter.stop();
    await launcher.stop();
    assert.equal(scheduled.cancelled, true);
    assert.deepEqual(statuses, ['restarting']);
    assert.equal(readEvents(eventsFile).filter(e => e.event === 'start').length, 1, 'no second kernel started');
  }

  // Part B: app quits while the replacement Rust kernel is mid-start -> once start resolves,
  // stopStarted closes stdin and stops the new kernel without reporting 'restarted'.
  {
    const cleanup = getTestCleanup(t);
    const root = tempRoot(t);
    const eventsFile = path.join(root, 'events.jsonl');
    const launcher = cleanup.createLauncher('restart-quit-partB', { log: () => {}, tmpDir: root });
    const workspaceDir = path.join(root, 'workspace');
    const makePlan = port => ({
      ...buildRustKernelPlan({
        bin: process.execPath,
        port,
        shellEnv: {
          ...process.env,
          FAKE_EVENTS_FILE: eventsFile,
        },
        workspaceDir,
      }),
      args: [fakeKernel],
      cwd: root,
    });

    const statuses = [];
    let stopStartedDone;
    const stopStartedPromise = new Promise(resolve => { stopStartedDone = resolve; });
    const restarter = new KernelRestarter({
      start: async () => {
        const startPromise = launcher.start({ preferredPort: launcher.getPort(), plan: makePlan });
        // App begins quitting while the replacement Rust kernel is starting up.
        restarter.stop();
        return startPromise;
      },
      stopStarted: async () => {
        const outcome = await launcher.stop();
        stopStartedDone(outcome);
      },
      onStatus: (status) => { statuses.push(status.state); },
      schedule: (fn) => {
        const timer = setTimeout(fn, 0);
        return { cancel: () => clearTimeout(timer) };
      },
    });
    launcher.onUnexpectedExit = (code) => restarter.handleUnexpectedExit(`code=${code}`);
    cleanup.addPreStop('restarter-partB', () => restarter.stop());

    const first = await launcher.start({ preferredPort: 3001, plan: makePlan });
    await triggerCrash(first.port, launcher.getSessionToken());
    const outcome = await stopStartedPromise;
    assert.equal(outcome.how, 'exited');
    assert.equal(outcome.code, 0);
    assert.deepEqual(statuses, ['restarting'], 'must not report restarted after app quit');

    const starts = readEvents(eventsFile).filter(e => e.event === 'start');
    assert.equal(starts.length, 2);
    assert.ok(await waitFor(() => !isAlive(starts[1].pid)), 'replacement kernel exited cleanly');
  }
});

// ---------------------------------------------------------------------------
// KX20: exit code 20 (another kernel already holds the data directory)

test('KX20：退出码 20 不走换端口重试，认退出码不靠中文，原样转述内核说明（没说就不编）', async t => {
  // 1) 正常退出码 20 + 内核 stderr 说明：只起 1 次，不换端口，带内核原话
  {
    const kernelLine = '这个数据目录已经有一个 AgentFlagship 内核在运行（数据目录：D:\\mock\\.agenthub，进程号：9876，端口：3001），这一个没有启动';
    const h = harness(t, {
      fakeEnv: {
        FAKE_MODE: 'exit-early',
        FAKE_EXIT_CODE: String(KERNEL_EXIT_ALREADY_RUNNING),
        FAKE_STDERR: `[AgentFlagship Kernel] 启动失败: ${kernelLine}`,
      },
    });
    await assert.rejects(h.start(), (err) => {
      assert.equal(isKernelAlreadyRunningError(err), true);
      assert.equal(err.exitCode, KERNEL_EXIT_ALREADY_RUNNING);
      assert.equal(err.bindFailed, false);
      assert.equal(err.kernelMessage, kernelLine);
      assert.match(err.message, /这个数据目录已经有一个 AgentFlagship 内核在运行，所以这次没有启动/);
      assert.ok(err.message.includes(kernelLine));
      assert.doesNotMatch(err.message, /意外退出|内核崩溃|端口被占|启动失败：未知原因|已恢复|已重启/);
      return true;
    });
    assert.equal(h.events().filter(e => e.event === 'start').length, 1, '退出码 20 绝不换端口重试');
  }

  // 2) 退出码 20 且 stderr 恰好含端口绑定关键字、但不含内核启动失败前缀：仍只看退出码，绝不换端口重试，且不把无关行当“内核说明”
  {
    const h = harness(t, {
      fakeEnv: {
        FAKE_MODE: 'exit-early',
        FAKE_EXIT_CODE: String(KERNEL_EXIT_ALREADY_RUNNING),
        FAKE_STDERR: 'path=/tmp/无法监听 127.0.0.1/data',
      },
    });
    await assert.rejects(h.start(), (err) => {
      assert.equal(isKernelAlreadyRunningError(err), true);
      assert.equal(err.bindFailed, false);
      assert.equal(err.kernelMessage, null, '没有 [AgentFlagship Kernel] 启动失败: 前缀的行不作为内核说明转述');
      return true;
    });
    assert.equal(h.events().filter(e => e.event === 'start').length, 1, '即使 stderr 碰巧含端口字样，退出码 20 也不走换端口重试');
  }

  // 3) 退出码 20 但 stderr 为空：仍然识别，不编造数据目录/进程号/端口
  {
    const h = harness(t, {
      fakeEnv: {
        FAKE_MODE: 'exit-early',
        FAKE_EXIT_CODE: String(KERNEL_EXIT_ALREADY_RUNNING),
        FAKE_STDERR: '',
      },
    });
    await assert.rejects(h.start(), (err) => {
      assert.equal(isKernelAlreadyRunningError(err), true);
      assert.equal(err.kernelMessage, null);
      assert.doesNotMatch(err.message, /进程号|端口/);
      return true;
    });
    assert.equal(h.events().filter(e => e.event === 'start').length, 1);
  }

  // 4) 退出码 1 但 stderr 碰巧含中文前缀：不认成 alreadyRunning（认 20 只看退出码）
  {
    const h = harness(t, {
      fakeEnv: {
        FAKE_MODE: 'exit-early',
        FAKE_EXIT_CODE: '1',
        FAKE_STDERR: '[AgentFlagship Kernel] 启动失败: 这个数据目录已经有一个 AgentFlagship 内核在运行',
      },
    });
    await assert.rejects(h.start(), (err) => {
      assert.equal(isKernelAlreadyRunningError(err), false);
      assert.equal(err.exitCode, 1);
      return true;
    });
  }
});

test('KX20：运行中内核崩溃后自动重启遇到退出码 20 → 只起 1 次就停、不按退避表连试，手动 retry 可恢复', async t => {
  const cleanup = getTestCleanup(t);
  const root = tempRoot(t);
  const eventsFile = path.join(root, 'events.jsonl');
  const launcher = cleanup.createLauncher('kx20-restart-launcher', { log: () => {}, tmpDir: root });

  const kernelLine = '这个数据目录已经有一个 AgentFlagship 内核在运行（数据目录：D:\\mock\\.agenthub，进程号：5555，端口：3009），这一个没有启动';
  let startCount = 0;
  let heldByOther = true;
  const workspaceDir = path.join(root, 'workspace');
  const makePlan = port => {
    const extraEnv = startCount === 1
      ? {}
      : heldByOther
        ? {
            FAKE_MODE: 'exit-early',
            FAKE_EXIT_CODE: String(KERNEL_EXIT_ALREADY_RUNNING),
            FAKE_STDERR: `[AgentFlagship Kernel] 启动失败: ${kernelLine}`,
          }
        : {};
    return {
      ...buildRustKernelPlan({
        bin: process.execPath,
        port,
        shellEnv: { ...process.env, FAKE_EVENTS_FILE: eventsFile, ...extraEnv },
        workspaceDir,
      }),
      args: [fakeKernel],
      cwd: root,
    };
  };

  const statuses = [];
  const delays = [];
  let onGaveUp;
  const gaveUpPromise = new Promise(resolve => { onGaveUp = resolve; });
  let onRecovered;
  const recoveredPromise = new Promise(resolve => { onRecovered = resolve; });

  const restarter = new KernelRestarter({
    start: () => {
      startCount += 1;
      return launcher.start({ preferredPort: launcher.getPort(), plan: makePlan });
    },
    stopStarted: () => launcher.stop(),
    onStatus: (status, result) => {
      statuses.push(status);
      if (status.state === 'gave-up') onGaveUp(status);
      if (status.state === 'restarted') onRecovered(result);
    },
    schedule: (fn, ms) => {
      delays.push(ms);
      const timer = setTimeout(fn, 0);
      return { cancel: () => clearTimeout(timer) };
    },
  });
  launcher.onUnexpectedExit = (code) => restarter.handleUnexpectedExit(`code=${code}`);
  getTestCleanup(t).addPreStop('restarter', () => restarter.stop());

  startCount = 1;
  const first = await launcher.start({ preferredPort: 3001, plan: makePlan });
  await triggerCrash(first.port, launcher.getSessionToken());
  const gaveUp = await gaveUpPromise;

  assert.equal(gaveUp.state, 'gave-up');
  assert.equal(gaveUp.cause, 'already-running');
  assert.equal(gaveUp.attempts, 1, '自动重启遇到退出码 20 只试 1 次就停，不按退避表连试');
  assert.equal(gaveUp.kernelMessage, kernelLine);
  assert.deepEqual(delays, [DEFAULT_RESTART_POLICY.delaysMs[0]]);
  assert.equal(startCount, 2, '首次启动 1 次 + 自动重启试 1 次');
  assert.equal(restarter.canRetry, true);

  // 另一个内核关掉后，用户点重试可以正常恢复
  heldByOther = false;
  assert.equal(restarter.retry(), true);
  const recovered = await recoveredPromise;
  assert.equal(await getStatus(recovered.port, '/api/health', launcher.getSessionToken()), 200);
  assert.equal((await launcher.stop()).how, 'exited');
});

test('KX20 真内核：用 KernelLauncher 对已有 release 内核占着的数据目录起第二个内核，报告已有内核且原内核继续服务', { timeout: 120_000 }, async t => {
  const repoRoot = fileURLToPath(new URL('../../..', import.meta.url));
  const resolved = resolveRustKernelBinary({ packaged: false, repoRoot, env: process.env });
  assert.ok('bin' in resolved, `需要已构建的 release 内核：${'error' in resolved ? resolved.error : ''}`);

  const cleanup = getTestCleanup(t);
  const root = tempRoot(t);
  const homeDir = path.join(root, 'home');
  const workspaceDir = path.join(root, 'workspace');
  fs.mkdirSync(homeDir, { recursive: true });
  fs.mkdirSync(workspaceDir, { recursive: true });

  const firstLauncher = cleanup.createLauncher('firstLauncher', { log: () => {}, tmpDir: root }, { reportPids: true });
  const secondLauncher = cleanup.createLauncher('secondLauncher', { log: () => {}, tmpDir: root }, { reportPids: true });

  const sharedEnv = {
    ...process.env,
    HOME: homeDir,
    USERPROFILE: homeDir,
  };
  const makePlan = (port) => buildRustKernelPlan({
    bin: resolved.bin,
    port,
    shellEnv: sharedEnv,
    workspaceDir,
  });

  const preferredFirst = await findAvailablePort(25000 + Math.floor(Math.random() * 10000));
  const first = await firstLauncher.start({ preferredPort: preferredFirst, plan: makePlan });
  const firstPid = firstLauncher.getPid();
  const firstToken = firstLauncher.getSessionToken();
  assert.ok(firstPid, '第一个真内核应有 PID');
  assert.equal(await getStatus(first.port, '/api/health', firstToken), 200);

  // 廉价自检：新内核带单实例锁时会在 <home>/.agenthub/kernel.lock 建锁文件，旧内核不会。
  const lockFile = path.join(homeDir, '.agenthub', 'kernel.lock');
  assert.ok(fs.existsSync(lockFile), `target/release 里的内核是旧的，请先重编（未检测到单实例锁文件 ${lockFile}）`);

  // 第二个 KernelLauncher 对同一个数据目录起真内核：应识别退出码 20，带内核原话，不换端口重试
  const secondLogs = [];
  const secondWithLogs = cleanup.createLauncher('secondWithLogs', {
    log: (level, scope, message, detail) => secondLogs.push({ level, scope, message, detail }),
    tmpDir: root,
  }, { reportPids: true });

  await assert.rejects(
    secondWithLogs.start({ preferredPort: first.port + 1, plan: makePlan }),
    (err) => {
      assert.equal(isKernelAlreadyRunningError(err), true, `应识别为 alreadyRunning，实际: ${err}`);
      assert.equal(err.exitCode, KERNEL_EXIT_ALREADY_RUNNING);
      assert.equal(err.bindFailed, false);
      assert.ok(err.kernelMessage, '真内核应给出说明原话');
      assert.ok(err.kernelMessage.includes('这个数据目录已经有一个 AgentFlagship 内核在运行'), err.kernelMessage);
      assert.ok(err.kernelMessage.includes(`进程号：${firstPid}`), `应含第一个内核进程号 ${firstPid}: ${err.kernelMessage}`);
      assert.ok(err.kernelMessage.includes(`端口：${first.port}`), `应含第一个内核端口 ${first.port}: ${err.kernelMessage}`);
      assert.doesNotMatch(err.message, /内核崩溃|端口被占|启动失败：未知原因|已恢复|已重启/);
      return true;
    },
  );
  assert.equal(secondLogs.filter(l => l.scope === 'SPAWN').length, 1, '第二个启动器只启动 1 次，绝不换端口重试');
  assert.equal(secondWithLogs.getPid(), undefined, '被拒后不残留第二个内核进程');

  // 占着目录的第一个内核还活着、还在正常服务
  assert.equal(isAlive(firstPid), true, '第一个内核必须仍活着');
  assert.equal(await getStatus(first.port, '/api/health', firstToken), 200, '第一个内核必须仍在正常服务');

  // 关掉第一个内核后，第二个启动器再试一次可以正常启动
  const stopOutcome = await firstLauncher.stop();
  assert.equal(stopOutcome.how, 'exited');
  const retryResult = await secondLauncher.start({ preferredPort: first.port + 1, plan: makePlan });
  assert.equal(await getStatus(retryResult.port, '/api/health', secondLauncher.getSessionToken()), 200);
});

test('KX20R 时序 1：stop() 进行中立刻再 start()，新内核绝不在旧内核退出前被启动', async t => {
  const h = harness(t, { fakeEnv: { FAKE_STDIN_CLOSE_DELAY_MS: '1500' } });
  const first = await h.start();
  const firstPid = h.launcher.getPid();
  assert.ok(firstPid);

  const stopping = h.launcher.stop();
  const starting = h.start();
  const [stopOutcome, second] = await Promise.all([stopping, starting]);

  assert.equal(stopOutcome.how, 'exited');
  assert.equal(await getStatus(second.port, '/api/health', h.launcher.getSessionToken()), 200);
  const events = h.events();
  const starts = events.filter(e => e.event === 'start');
  assert.equal(starts.length, 2, '应只启动两次（旧一次、新一次）');
  const firstExitIdx = events.findIndex(e => e.event === 'exit' && e.pid === firstPid);
  const secondStartIdx = events.findIndex(e => e.event === 'start' && e.pid === starts[1].pid);
  assert.ok(firstExitIdx >= 0, '应记录旧内核的 exit 事件');
  assert.ok(secondStartIdx > firstExitIdx, `新内核启动顺序(${secondStartIdx})必须在旧内核退出(${firstExitIdx})之后`);
  assert.ok(first.port > 0);
});

test('KX20R 时序 2：stop() 强杀后超过 killWaitMs 仍未收到 exit，再 start() 遇 20 须提示上一次的后台服务还没有完全退出', async t => {
  const cleanup = getTestCleanup(t);
  const root = tempRoot(t);

  // 用确定性替身子进程：第 1 个假子进程在关 stdin、发 SIGKILL（killed=true）后均不发 exit，
  // 第 2 个假子进程立刻以退出码 20 退出；确保不依赖操作系统回收进程速度。
  const spawned = [];
  let spawnCount = 0;
  const fakeSpawn = (_cmd, args) => {
    spawnCount += 1;
    const idx = spawnCount;
    const proc = Object.assign(new EventEmitter(), {
      pid: 90000 + idx,
      killed: false,
      exitCode: null,
      signalCode: null,
      stdin: Object.assign(new EventEmitter(), { end() {} }),
      stdout: new EventEmitter(),
      stderr: new EventEmitter(),
      kill() {
        this.killed = true;
        return true;
      },
    });
    spawned.push(proc);

    if (idx === 1) {
      const readyIdx = args.indexOf('--ready-file');
      const readyFile = args[readyIdx + 1];
      // 起一个临时 HTTP 健康检查服务，使第 1 个假子进程正常就绪
      const token = 'b'.repeat(43);
      const port = Number(proc._port ?? 0);
      setTimeout(() => {
        if (readyFile && fs.existsSync(path.dirname(readyFile))) {
          fs.writeFileSync(readyFile, JSON.stringify({ type: 'kernel-ready', port: Number(argsPort), token }));
        }
      }, 10);
      void port;
    } else {
      setTimeout(() => {
        proc.stderr.emit(
          'data',
          Buffer.from(
            '[AgentFlagship Kernel] 启动失败: 这个数据目录已经有一个 AgentFlagship 内核在运行（数据目录：D:\\mock\\.agenthub，进程号：90001，端口：3001），这一个没有启动\n',
          ),
        );
        proc.exitCode = KERNEL_EXIT_ALREADY_RUNNING;
        proc.emit('exit', KERNEL_EXIT_ALREADY_RUNNING, null);
        proc.emit('close', KERNEL_EXIT_ALREADY_RUNNING, null);
      }, 10);
    }
    return proc;
  };

  let argsPort = 0;
  const healthServer = http.createServer((req, res) => {
    if (req.url === '/api/health') {
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ ok: true }));
      return;
    }
    res.writeHead(404);
    res.end();
  });
  await new Promise((resolve) => healthServer.listen(0, '127.0.0.1', resolve));
  const healthPort = healthServer.address().port;
  cleanup.addPreStop('healthServer', () => new Promise((resolve) => healthServer.close(() => resolve())));

  const launcher = new KernelLauncher({
    log: () => {},
    timings: { stopGraceMs: 40, killWaitMs: 30, readyFilePollMs: 10, healthPollMs: 10 },
    tmpDir: root,
    spawn: fakeSpawn,
  });

  const makePlan = (port) => {
    argsPort = port;
    return {
      command: 'fake-kernel',
      args: [],
      cwd: root,
      env: {},
      logDetail: { mode: 'rust' },
    };
  };

  // 第 1 个假子进程在 healthPort 上就绪（覆盖 findAvailablePort 后直接用已监听的 healthPort？不行，findAvailablePort 会跳过被占端口，改用动态监听）
  await new Promise((resolve) => healthServer.close(() => resolve()));
  const dynamicServer = http.createServer((req, res) => {
    if (req.url === '/api/health') {
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ ok: true }));
      return;
    }
    res.writeHead(404);
    res.end();
  });
  cleanup.addPreStop('dynamicServer', () => new Promise((resolve) => dynamicServer.listening ? dynamicServer.close(() => resolve()) : resolve()));

  const startFirst = launcher.start({
    preferredPort: healthPort,
    plan: (port) => {
      argsPort = port;
      if (!dynamicServer.listening) {
        dynamicServer.listen(port, '127.0.0.1');
      }
      return makePlan(port);
    },
  });
  await startFirst;

  // 模拟先被发过信号（killed=true）但还没退出：stop() 不得误判为 not-running
  spawned[0].killed = true;
  const stopOutcome = await launcher.stop();
  assert.equal(stopOutcome.how, 'killed', 'killed=true 但未收到 exit 时，stop() 仍须走完等待与强杀流程');

  // 此时第 1 个子进程仍未发 exit；再调 start() 遇到 20，必须如实说明“上一次的后台服务还没有完全退出”
  await assert.rejects(
    launcher.start({ preferredPort: healthPort + 1, plan: makePlan }),
    (err) => {
      assert.equal(isKernelAlreadyRunningError(err), true);
      assert.equal(err.ownPreviousStillExiting, true, '应标记为自己的上一个内核尚未确认退出');
      assert.match(err.message, /上一次的后台服务还没有完全退出/);
      assert.doesNotMatch(err.message, /另一个 AgentFlagship/);
      return true;
    },
  );
  assert.equal(spawnCount, 2, '退出码 20 绝不换端口重试');
});

test('KX20R：“内核说明”只转述带 [AgentFlagship Kernel] 启动失败: 前缀的行', async t => {
  // 纯函数校验
  assert.equal(
    extractKernelAlreadyRunningMessage(['WARN something unrelated', 'last line noise']),
    null,
    '只有无关行时返回 null，不退而取最后一行',
  );
  const realLine = '这个数据目录已经有一个 AgentFlagship 内核在运行（数据目录：D:\\mock，进程号：1234，端口：3001），这一个没有启动';
  assert.equal(
    extractKernelAlreadyRunningMessage([
      'INFO booting',
      `[AgentFlagship Kernel] 启动失败: ${realLine}`,
      'WARN trailing noise after failure',
    ]),
    realLine,
    '有前缀行且后面又跟了别的行时，取的是前缀那一行',
  );

  // 端到端通过 KernelLauncher 验证：只有无关行 -> kernelMessage 为 null；有前缀行且后面跟无关行 -> 取前缀行
  {
    const h = harness(t, {
      fakeEnv: {
        FAKE_MODE: 'exit-early',
        FAKE_EXIT_CODE: String(KERNEL_EXIT_ALREADY_RUNNING),
        FAKE_STDERR: 'WARN unrelated warning\nsome trailing noise',
      },
    });
    await assert.rejects(h.start(), (err) => {
      assert.equal(isKernelAlreadyRunningError(err), true);
      assert.equal(err.kernelMessage, null);
      assert.doesNotMatch(err.message, /unrelated warning|trailing noise/);
      return true;
    });
  }
  {
    const h = harness(t, {
      fakeEnv: {
        FAKE_MODE: 'exit-early',
        FAKE_EXIT_CODE: String(KERNEL_EXIT_ALREADY_RUNNING),
        FAKE_STDERR: `[AgentFlagship Kernel] 启动失败: ${realLine}\ntrailing unrelated log`,
      },
    });
    await assert.rejects(h.start(), (err) => {
      assert.equal(isKernelAlreadyRunningError(err), true);
      assert.equal(err.kernelMessage, realLine);
      assert.doesNotMatch(err.message, /trailing unrelated log/);
      return true;
    });
  }
});

test('KX20R 真内核：起一个 release 内核后调 stop() 的同时立刻再 start()，最终起来的是一个健康内核、无误报、无残留进程', { timeout: 120_000 }, async t => {
  const repoRoot = fileURLToPath(new URL('../../..', import.meta.url));
  const resolved = resolveRustKernelBinary({ packaged: false, repoRoot, env: process.env });
  assert.ok('bin' in resolved, `需要已构建的 release 内核：${'error' in resolved ? resolved.error : ''}`);

  const cleanup = getTestCleanup(t);
  const root = tempRoot(t);
  const homeDir = path.join(root, 'home');
  const workspaceDir = path.join(root, 'workspace');
  fs.mkdirSync(homeDir, { recursive: true });
  fs.mkdirSync(workspaceDir, { recursive: true });

  const logs = [];
  const launcher = cleanup.createLauncher('kx20rLauncher', {
    log: (level, scope, message, detail) => logs.push({ level, scope, message, detail }),
    tmpDir: root,
  }, { reportPids: true });

  const sharedEnv = {
    ...process.env,
    HOME: homeDir,
    USERPROFILE: homeDir,
  };
  const makePlan = (port) => buildRustKernelPlan({
    bin: resolved.bin,
    port,
    shellEnv: sharedEnv,
    workspaceDir,
  });

  const preferred = await findAvailablePort(26000 + Math.floor(Math.random() * 10000));
  const first = await launcher.start({ preferredPort: preferred, plan: makePlan });
  const firstPid = launcher.getPid();
  assert.ok(firstPid, '第一个真内核应有 PID');
  assert.equal(await getStatus(first.port, '/api/health', launcher.getSessionToken()), 200);

  const lockFile = path.join(homeDir, '.agenthub', 'kernel.lock');
  assert.ok(fs.existsSync(lockFile), `target/release 里的内核是旧的，请先重编（未检测到单实例锁文件 ${lockFile}）`);

  // 调 stop() 的同时立刻再 start()
  const stopping = launcher.stop();
  const starting = launcher.start({ preferredPort: preferred, plan: makePlan });
  const [stopOutcome, second] = await Promise.all([stopping, starting]);

  assert.equal(stopOutcome.how, 'exited', '旧真内核应正常收尾退出');
  const secondPid = launcher.getPid();
  assert.ok(secondPid && secondPid !== firstPid, '应起来一个新的健康内核进程');
  assert.equal(isAlive(firstPid), false, '旧真内核必须已彻底退出，无残留');
  assert.equal(isAlive(secondPid), true, '新真内核正在运行');
  assert.equal(await getStatus(second.port, '/api/health', launcher.getSessionToken()), 200);

  const allLogText = logs.map(l => `${l.message} ${typeof l.detail === 'string' ? l.detail : ''}`).join('\n');
  assert.doesNotMatch(allLogText, /另一个 AgentFlagship/, '全程不得出现“另一个 AgentFlagship”的提示');
  assert.equal(logs.filter(l => l.scope === 'SPAWN').length, 2, '只起过两次（旧一次、新一次）');

  const finalStop = await launcher.stop();
  assert.equal(finalStop.how, 'exited');
  assert.ok(await waitFor(() => !isAlive(secondPid)), '收尾后新真内核也已退出，无残留进程');
});

test('KX20S：trackChild 收到 error 事件时，有 pid 不算已退出（遇 20 仍判 ownPreviousStillExiting），无 pid 才算已退出', async t => {
  // 情形 A：子进程已有 pid，发出 error 但没有 exit → 仍算在途；随后 start() 遇 20 必须判为 ownPreviousStillExiting=true
  {
    const cleanup = getTestCleanup(t);
    const root = tempRoot(t);

    let argsPort = 0;
    const dynamicServer = http.createServer((req, res) => {
      if (req.url === '/api/health') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ ok: true }));
        return;
      }
      res.writeHead(404);
      res.end();
    });
    cleanup.addPreStop('kx20s-dynamicServer', () => new Promise((resolve) => (dynamicServer.listening ? dynamicServer.close(() => resolve()) : resolve())));

    const spawned = [];
    let spawnCount = 0;
    const fakeSpawn = (_cmd, args) => {
      spawnCount += 1;
      const idx = spawnCount;
      const proc = Object.assign(new EventEmitter(), {
        pid: 91000 + idx,
        killed: false,
        exitCode: null,
        signalCode: null,
        stdin: Object.assign(new EventEmitter(), { end() {} }),
        stdout: new EventEmitter(),
        stderr: new EventEmitter(),
        kill() {
          this.killed = true;
          return true;
        },
      });
      spawned.push(proc);

      if (idx === 1) {
        const readyIdx = args.indexOf('--ready-file');
        const readyFile = args[readyIdx + 1];
        const token = 'c'.repeat(43);
        setTimeout(() => {
          if (readyFile && fs.existsSync(path.dirname(readyFile))) {
            fs.writeFileSync(readyFile, JSON.stringify({ type: 'kernel-ready', port: Number(argsPort), token }));
          }
        }, 10);
      } else {
        setTimeout(() => {
          proc.exitCode = KERNEL_EXIT_ALREADY_RUNNING;
          proc.emit('exit', KERNEL_EXIT_ALREADY_RUNNING, null);
          proc.emit('close', KERNEL_EXIT_ALREADY_RUNNING, null);
        }, 10);
      }
      return proc;
    };

    const launcher = new KernelLauncher({
      log: () => {},
      timings: { stopGraceMs: 40, killWaitMs: 30, readyFilePollMs: 10, healthPollMs: 10 },
      tmpDir: root,
      spawn: fakeSpawn,
    });
    const makePlan = (port) => {
      argsPort = port;
      if (!dynamicServer.listening) {
        dynamicServer.listen(port, '127.0.0.1');
      }
      return { command: 'fake-kernel', args: [], cwd: root, env: {}, logDetail: { mode: 'rust' } };
    };

    const preferred = await findAvailablePort(28000 + Math.floor(Math.random() * 5000));
    await launcher.start({ preferredPort: preferred, plan: makePlan });

    // 已有 pid 的子进程发出 error（例如 kill/send 失败），但从未发 exit
    spawned[0].emit('error', Object.assign(new Error('kill EPERM'), { code: 'EPERM' }));

    await assert.rejects(
      launcher.start({ preferredPort: preferred + 1, plan: makePlan }),
      (err) => {
        assert.equal(isKernelAlreadyRunningError(err), true);
        assert.equal(err.ownPreviousStillExiting, true, '有 pid 且只发了 error 未发 exit 时，必须仍判为自己上一个还没退干净');
        return true;
      },
    );
  }

  // 情形 B：子进程从未拿到 pid（spawn 失败）且发出 error → 已退出，不算在途；随后 start() 遇 20 判 ownPreviousStillExiting=false
  {
    const root = tempRoot(t);

    let spawnCount = 0;
    const fakeSpawn = () => {
      spawnCount += 1;
      const idx = spawnCount;
      const proc = Object.assign(new EventEmitter(), {
        pid: idx === 1 ? undefined : 92000 + idx,
        killed: false,
        exitCode: null,
        signalCode: null,
        stdin: Object.assign(new EventEmitter(), { end() {} }),
        stdout: new EventEmitter(),
        stderr: new EventEmitter(),
        kill() {
          this.killed = true;
          return true;
        },
      });

      if (idx === 1) {
        setTimeout(() => {
          proc.emit('error', Object.assign(new Error('spawn ENOENT'), { code: 'ENOENT' }));
        }, 10);
      } else {
        setTimeout(() => {
          proc.exitCode = KERNEL_EXIT_ALREADY_RUNNING;
          proc.emit('exit', KERNEL_EXIT_ALREADY_RUNNING, null);
          proc.emit('close', KERNEL_EXIT_ALREADY_RUNNING, null);
        }, 10);
      }
      return proc;
    };

    const launcher = new KernelLauncher({
      log: () => {},
      timings: { stopGraceMs: 40, killWaitMs: 30, readyFilePollMs: 10, healthPollMs: 10 },
      tmpDir: root,
      spawn: fakeSpawn,
    });
    const makePlan = () => ({ command: 'fake-kernel', args: [], cwd: root, env: {}, logDetail: { mode: 'rust' } });

    await assert.rejects(
      launcher.start({ preferredPort: 3001, plan: makePlan }),
      /内核子进程启动失败（ENOENT）/,
    );

    await assert.rejects(
      launcher.start({ preferredPort: 3001, plan: makePlan }),
      (err) => {
        assert.equal(isKernelAlreadyRunningError(err), true);
        assert.equal(err.ownPreviousStillExiting, false, '没有 pid 的子进程发 error 后不算在途');
        return true;
      },
    );
  }
});

test('KX20F：stderr 按多段 chunk 或跨 UTF-8 字节边界到达时，仍完整重组整行并提取内核原话与端口冲突标记', async t => {
  // 情形 A：复现 Rust 未缓冲 eprintln! 把前缀与正文拆成两次 write 的情形
  {
    const root = tempRoot(t);
    const kernelLine = '这个数据目录已经有一个 AgentFlagship 内核在运行（数据目录：D:\\mock\\.agenthub，进程号：4321，端口：3001），这一个没有启动';
    const fullBytes = Buffer.from(`[AgentFlagship Kernel] 启动失败: ${kernelLine}\n`, 'utf8');
    const prefixEnd = Buffer.from('[AgentFlagship Kernel] 启动失败: ', 'utf8').length;

    const fakeSpawn = () => {
      const proc = Object.assign(new EventEmitter(), {
        pid: 93001,
        killed: false,
        exitCode: null,
        signalCode: null,
        stdin: Object.assign(new EventEmitter(), { end() {} }),
        stdout: new EventEmitter(),
        stderr: new EventEmitter(),
        kill() { this.killed = true; return true; },
      });
      setTimeout(() => {
        proc.stderr.emit('data', fullBytes.subarray(0, prefixEnd));
        setTimeout(() => {
          proc.stderr.emit('data', fullBytes.subarray(prefixEnd));
          proc.stderr.emit('end');
          proc.exitCode = KERNEL_EXIT_ALREADY_RUNNING;
          proc.emit('exit', KERNEL_EXIT_ALREADY_RUNNING, null);
          proc.emit('close', KERNEL_EXIT_ALREADY_RUNNING, null);
        }, 5);
      }, 5);
      return proc;
    };

    const launcher = new KernelLauncher({ log: () => {}, tmpDir: root, spawn: fakeSpawn });
    await assert.rejects(
      launcher.start({
        preferredPort: 3001,
        plan: () => ({ command: 'fake-kernel', args: [], cwd: root, env: {}, logDetail: { mode: 'rust' } }),
      }),
      (err) => {
        assert.equal(isKernelAlreadyRunningError(err), true);
        assert.equal(err.exitCode, KERNEL_EXIT_ALREADY_RUNNING);
        assert.equal(err.kernelMessage, kernelLine, '前缀与正文分片到达时必须重组为完整内核说明');
        return true;
      },
    );
  }

  // 情形 B：多字节 UTF-8 字符恰好被拆在两个 chunk 边界上，无乱码且完整提取
  {
    const root = tempRoot(t);
    const kernelLine = '这个数据目录已经有一个 AgentFlagship 内核在运行（数据目录：D:\\mock\\.agenthub，进程号：8888，端口：25678），这一个没有启动';
    const fullBytes = Buffer.from(`[AgentFlagship Kernel] 启动失败: ${kernelLine}`, 'utf8');
    // 故意切在中文多字节 UTF-8 字符中间，且末尾不带换行符（靠流结束 flush）
    const cut1 = Buffer.from('[AgentFlagship Kernel] 启', 'utf8').length - 1;
    const cut2 = Buffer.from('[AgentFlagship Kernel] 启动失败: 这个数据目录已经有一个 AgentFlagship 内核在运行（数据目录：D:\\mock\\.agenthub，进程号：8888，端', 'utf8').length - 1;

    const fakeSpawn = () => {
      const proc = Object.assign(new EventEmitter(), {
        pid: 93002,
        killed: false,
        exitCode: null,
        signalCode: null,
        stdin: Object.assign(new EventEmitter(), { end() {} }),
        stdout: new EventEmitter(),
        stderr: new EventEmitter(),
        kill() { this.killed = true; return true; },
      });
      setTimeout(() => {
        proc.stderr.emit('data', fullBytes.subarray(0, cut1));
        proc.stderr.emit('data', fullBytes.subarray(cut1, cut2));
        proc.stderr.emit('data', fullBytes.subarray(cut2));
        proc.stderr.emit('end');
        proc.exitCode = KERNEL_EXIT_ALREADY_RUNNING;
        proc.emit('exit', KERNEL_EXIT_ALREADY_RUNNING, null);
        proc.emit('close', KERNEL_EXIT_ALREADY_RUNNING, null);
      }, 5);
      return proc;
    };

    const launcher = new KernelLauncher({ log: () => {}, tmpDir: root, spawn: fakeSpawn });
    await assert.rejects(
      launcher.start({
        preferredPort: 3001,
        plan: () => ({ command: 'fake-kernel', args: [], cwd: root, env: {}, logDetail: { mode: 'rust' } }),
      }),
      (err) => {
        assert.equal(isKernelAlreadyRunningError(err), true);
        assert.equal(err.kernelMessage, kernelLine);
        assert.equal(err.kernelMessage.includes('\uFFFD'), false, '跨 chunk UTF-8 字符不得出现乱码');
        return true;
      },
    );
  }

  // 情形 C：端口绑定失败关键字跨 chunk 到达时，仍能识别 bindFailed 并换端口重试一次
  {
    const root = tempRoot(t);
    let spawnCount = 0;
    const ports = [];
    const logs = [];
    const fakeSpawn = (_cmd, _args, opts) => {
      spawnCount += 1;
      const idx = spawnCount;
      const port = Number(opts.env?.PORT ?? 0);
      ports.push(port);
      const proc = Object.assign(new EventEmitter(), {
        pid: 93010 + idx,
        killed: false,
        exitCode: null,
        signalCode: null,
        stdin: Object.assign(new EventEmitter(), { end() {} }),
        stdout: new EventEmitter(),
        stderr: new EventEmitter(),
        kill() { this.killed = true; return true; },
      });
      setTimeout(() => {
        if (idx === 1) {
          const msg = Buffer.from(`[AgentFlagship Kernel] 启动失败: 无法监听 127.0.0.1:${port}: address in use\n`, 'utf8');
          const mid = Buffer.from('[AgentFlagship Kernel] 启动失败: 无法监', 'utf8').length;
          proc.stderr.emit('data', msg.subarray(0, mid));
          proc.stderr.emit('data', msg.subarray(mid));
          proc.stderr.emit('end');
          proc.exitCode = 1;
          proc.emit('exit', 1, null);
          proc.emit('close', 1, null);
        } else {
          proc.stderr.emit('data', Buffer.from('[AgentFlagship Kernel] 启动失败: 数据库版本 9 高于本内核支持的版本 6\n', 'utf8'));
          proc.stderr.emit('end');
          proc.exitCode = 1;
          proc.emit('exit', 1, null);
          proc.emit('close', 1, null);
        }
      }, 5);
      return proc;
    };

    const launcher = new KernelLauncher({
      log: (level, scope, message, detail) => logs.push({ level, scope, message, detail }),
      tmpDir: root,
      spawn: fakeSpawn,
    });
    await assert.rejects(
      launcher.start({
        preferredPort: 29000,
        plan: (port) => ({ command: 'fake-kernel', args: [], cwd: root, env: { PORT: String(port) }, logDetail: { mode: 'rust' } }),
      }),
      /你的数据是更新版本的 AgentFlagship 创建的/,
    );
    assert.equal(spawnCount, 2, 'bind 关键字分片到达时仍须识别为端口被占并换端口重试一次');
    assert.notEqual(ports[0], ports[1]);
  }
});

test('KX20F 真内核：数据目录已被第一个内核占用且第二个内核的目标端口也被占时，仍以退出码 20 结束、带原话且不换端口重试', { timeout: 120_000 }, async t => {
  const repoRoot = fileURLToPath(new URL('../../..', import.meta.url));
  const resolved = resolveRustKernelBinary({ packaged: false, repoRoot, env: process.env });
  assert.ok('bin' in resolved, `需要已构建的 release 内核：${'error' in resolved ? resolved.error : ''}`);

  const cleanup = getTestCleanup(t);
  const root = tempRoot(t);
  const homeDir = path.join(root, 'home');
  const workspaceDir = path.join(root, 'workspace');
  fs.mkdirSync(homeDir, { recursive: true });
  fs.mkdirSync(workspaceDir, { recursive: true });

  const sharedEnv = { ...process.env, HOME: homeDir, USERPROFILE: homeDir };
  const makePlan = (port) => buildRustKernelPlan({ bin: resolved.bin, port, shellEnv: sharedEnv, workspaceDir });

  const firstLauncher = cleanup.createLauncher('kx20fFirst', { log: () => {}, tmpDir: root }, { reportPids: true });
  const preferredFirst = await findAvailablePort(27000 + Math.floor(Math.random() * 8000));
  const first = await firstLauncher.start({ preferredPort: preferredFirst, plan: makePlan });
  const firstPid = firstLauncher.getPid();
  const firstToken = firstLauncher.getSessionToken();
  assert.ok(firstPid);
  assert.equal(await getStatus(first.port, '/api/health', firstToken), 200);

  // 确定性占住一个本地端口，并强制第二个真内核拿到这个已被占用的端口
  const blocker = net.createServer();
  await new Promise((resolve, reject) => {
    blocker.once('error', reject);
    blocker.listen(0, '127.0.0.1', resolve);
  });
  cleanup.addPreStop('kx20f-port-blocker', () => new Promise((resolve) => blocker.close(() => resolve())));
  const occupiedPort = blocker.address().port;

  const secondLogs = [];
  const secondLauncher = cleanup.createLauncher('kx20fSecond', {
    log: (level, scope, message, detail) => secondLogs.push({ level, scope, message, detail }),
    tmpDir: root,
  }, { reportPids: true });

  await assert.rejects(
    secondLauncher.start({
      preferredPort: first.port + 1,
      plan: () => makePlan(occupiedPort),
    }),
    (err) => {
      assert.equal(isKernelAlreadyRunningError(err), true, `端口被占时仍须识别为 alreadyRunning，实际: ${err}`);
      assert.equal(err.exitCode, KERNEL_EXIT_ALREADY_RUNNING);
      assert.equal(err.bindFailed, false);
      assert.ok(err.kernelMessage, '真内核应给出说明原话');
      assert.ok(err.kernelMessage.includes('这个数据目录已经有一个 AgentFlagship 内核在运行'), err.kernelMessage);
      assert.ok(err.kernelMessage.includes(`进程号：${firstPid}`), err.kernelMessage);
      assert.ok(err.kernelMessage.includes(`端口：${first.port}`), err.kernelMessage);
      assert.doesNotMatch(err.message, /端口被占|无法监听/);
      return true;
    },
  );
  assert.equal(secondLogs.filter(l => l.scope === 'SPAWN').length, 1, '绝不换端口重试');
  assert.equal(secondLauncher.getPid(), undefined, '不残留第二个内核进程');
  assert.equal(isAlive(firstPid), true, '第一个内核仍在运行');
  assert.equal(await getStatus(first.port, '/api/health', firstToken), 200);
});

test('KX20FR：拼行器喂入 1 MiB 不带换行的分片内容时，pending 始终不超过上限且交出的各行首尾相接等于原内容', async t => {
  assert.equal(MAX_LINE_BUFFER_CHARS, 64 * 1024, '默认单行缓冲上限应为 64 KiB 码元');

  // 1) 直接测 createLineSplitter：喂入 1 MiB（1024 * 1024 个字符）无换行内容，分很多片
  const pattern = '0123456789abcdef日志内容';
  const targetChars = 1024 * 1024;
  const original = pattern.repeat(Math.ceil(targetChars / pattern.length)).slice(0, targetChars);
  const fullBytes = Buffer.from(original, 'utf8');

  const lines = [];
  let maxObservedPending = 0;
  const splitter = createLineSplitter((line) => {
    lines.push(line);
  });

  // 按非对齐片长（4093 字节）分片喂入，同时检验跨 chunk UTF-8 与上限控制
  const chunkSize = 4093;
  for (let offset = 0; offset < fullBytes.length; offset += chunkSize) {
    splitter.push(fullBytes.subarray(offset, offset + chunkSize));
    const currentPending = splitter.pendingLength();
    if (currentPending > maxObservedPending) maxObservedPending = currentPending;
    assert.ok(
      currentPending <= MAX_LINE_BUFFER_CHARS,
      `任意时刻 pending 长度（${currentPending}）不得超过上限 ${MAX_LINE_BUFFER_CHARS}`,
    );
  }
  splitter.flush();
  assert.equal(splitter.pendingLength(), 0, 'flush 后 pending 必须清空');
  assert.ok(lines.length >= Math.ceil(targetChars / MAX_LINE_BUFFER_CHARS), `应按上限切成多行，实际 ${lines.length} 行`);
  for (const line of lines) {
    assert.ok(line.length <= MAX_LINE_BUFFER_CHARS, `单行长度 ${line.length} 不得超过上限 ${MAX_LINE_BUFFER_CHARS}`);
    assert.equal(line.includes('\uFFFD'), false, '切分不得产生替换字符');
  }
  assert.equal(lines.join(''), original, '交出的各行首尾相接必须等于原内容');
  assert.ok(maxObservedPending <= MAX_LINE_BUFFER_CHARS);

  // 2) 端到端通过 KernelLauncher 的 stderr 喂入超长无换行内容：完整进日志、按上限切成多行、不丢内容
  const root = tempRoot(t);
  const longStderr = 'S'.repeat(MAX_LINE_BUFFER_CHARS * 2 + 123);
  const longBytes = Buffer.from(longStderr, 'utf8');
  const stderrLogs = [];
  const fakeSpawn = () => {
    const proc = Object.assign(new EventEmitter(), {
      pid: 94001,
      killed: false,
      exitCode: null,
      signalCode: null,
      stdin: Object.assign(new EventEmitter(), { end() {} }),
      stdout: new EventEmitter(),
      stderr: new EventEmitter(),
      kill() { this.killed = true; return true; },
    });
    setTimeout(() => {
      for (let offset = 0; offset < longBytes.length; offset += 8192) {
        proc.stderr.emit('data', longBytes.subarray(offset, offset + 8192));
      }
      proc.stderr.emit('end');
      proc.exitCode = 1;
      proc.emit('exit', 1, null);
      proc.emit('close', 1, null);
    }, 5);
    return proc;
  };
  const launcher = new KernelLauncher({
    log: (_level, scope, message) => {
      if (scope === 'STDERR') stderrLogs.push(message);
    },
    tmpDir: root,
    spawn: fakeSpawn,
  });
  await assert.rejects(
    launcher.start({
      preferredPort: 3001,
      plan: () => ({ command: 'fake-kernel', args: [], cwd: root, env: {}, logDetail: { mode: 'rust' } }),
    }),
    /Kernel 进程意外退出/,
  );
  assert.equal(stderrLogs.length, 3, '2 * 上限 + 123 字符应被切成 3 行进入 STDERR 日志');
  for (const line of stderrLogs) {
    assert.ok(line.length <= MAX_LINE_BUFFER_CHARS);
  }
  assert.equal(stderrLogs.join(''), longStderr, '进入日志的各行拼接应等于原始超长 stderr');
});

test('KX20FR：拼行缓冲上限恰好落在多字节字符或代理对上时，不出现替换字符且拼回等于原内容', () => {
  const hasLoneSurrogate = (text) => {
    for (let i = 0; i < text.length; i += 1) {
      const code = text.charCodeAt(i);
      if (code >= 0xd800 && code <= 0xdbff) {
        const next = i + 1 < text.length ? text.charCodeAt(i + 1) : 0;
        if (next < 0xdc00 || next > 0xdfff) return true;
        i += 1;
      } else if (code >= 0xdc00 && code <= 0xdfff) {
        return true;
      }
    }
    return false;
  };

  // 情形 A：默认 64 KiB 上限恰好落在 UTF-16 代理对（'🚀' = \uD83D\uDE80，UTF-8 4 字节）中间
  {
    const prefix = 'a'.repeat(MAX_LINE_BUFFER_CHARS - 1);
    const emoji = '🚀'; // 2 UTF-16 code units, 4 UTF-8 bytes
    const suffix = '尾段中文🌟结束';
    const original = prefix + emoji + suffix;
    const bytes = Buffer.from(original, 'utf8');

    const lines = [];
    const splitter = createLineSplitter((line) => lines.push(line));
    // 故意在代理对的 UTF-8 字节中间切 chunk，叠加测试 StringDecoder 与上限代理对保护
    const emojiUtf8Start = Buffer.byteLength(prefix, 'utf8');
    splitter.push(bytes.subarray(0, emojiUtf8Start + 2));
    assert.ok(splitter.pendingLength() <= MAX_LINE_BUFFER_CHARS);
    splitter.push(bytes.subarray(emojiUtf8Start + 2));
    assert.ok(splitter.pendingLength() <= MAX_LINE_BUFFER_CHARS);
    splitter.flush();

    assert.equal(lines.length, 2, '上限退 1 码元避开代理对，应切成 2 行');
    assert.equal(lines[0].length, MAX_LINE_BUFFER_CHARS - 1);
    assert.equal(lines[1], emoji + suffix);
    for (const line of lines) {
      assert.equal(line.includes('\uFFFD'), false, '不得出现替换字符 \\uFFFD');
      assert.equal(hasLoneSurrogate(line), false, '不得出现孤立代理码元');
      assert.equal(Buffer.from(line, 'utf8').toString('utf8'), line, '每行经 UTF-8 往返编码不得产生替换字符');
    }
    assert.equal(lines.join(''), original, '拼回去必须严格等于原内容');
  }

  // 情形 B：多字节中文（3 字节 UTF-8）与连续代理对跨多个上限边界
  {
    const original = '汉'.repeat(MAX_LINE_BUFFER_CHARS - 1) + '🎉'.repeat(10) + '字'.repeat(MAX_LINE_BUFFER_CHARS);
    const bytes = Buffer.from(original, 'utf8');
    const lines = [];
    const splitter = createLineSplitter((line) => lines.push(line));
    for (let offset = 0; offset < bytes.length; offset += 10007) {
      splitter.push(bytes.subarray(offset, offset + 10007));
      assert.ok(splitter.pendingLength() <= MAX_LINE_BUFFER_CHARS);
    }
    splitter.flush();

    assert.ok(lines.length >= 2);
    for (const line of lines) {
      assert.ok(line.length <= MAX_LINE_BUFFER_CHARS);
      assert.equal(line.includes('\uFFFD'), false, '不得出现替换字符 \\uFFFD');
      assert.equal(hasLoneSurrogate(line), false, '不得出现孤立代理码元');
      assert.equal(Buffer.from(line, 'utf8').toString('utf8'), line);
    }
    assert.equal(lines.join(''), original);
  }
});
