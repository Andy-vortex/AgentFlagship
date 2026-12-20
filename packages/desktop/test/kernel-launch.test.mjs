// Unit tests for src/kernel-launch.ts: both launch paths (TS and Rust) against a fake kernel
// (test/fixtures/fake-kernel.mjs). Nothing here writes to the real ~/.agenthub: the launcher only
// logs through the callback it is given, and every file lives in a temporary directory.
//
// Platform differences, asserted explicitly where they matter:
//   - Windows has no SIGTERM: Node's kill('SIGTERM') is TerminateProcess. So the TS path's polite
//     signal is already a hard kill there, and the Rust path never sends SIGTERM on Windows.
//   - POSIX: the Rust path sends one SIGTERM at 8 s before the forced kill at 10 s.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import {
  KernelLauncher,
  buildRustKernelPlan,
  buildTsKernelPlan,
  defaultKernelTimings,
  describeRustStartFailure,
  findAvailablePort,
  kernelSpawnOptions,
  readReadyFile,
  resolveKernelMode,
  resolveRustKernelBinary,
  rustKernelBinaryName,
} from '../src/kernel-launch.ts';
import { DEFAULT_RESTART_POLICY, KernelRestarter } from '../src/kernel-restart.ts';

const fakeKernel = fileURLToPath(new URL('./fixtures/fake-kernel.mjs', import.meta.url));
const isWindows = process.platform === 'win32';
const TOKEN = 'a'.repeat(43);

function removeTree(dir) {
  fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}

/** A temporary directory, removed after the test (pass register=false to remove it yourself). */
function tempRoot(t, register = true) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'af-launch-test-'));
  if (register) t.after(() => removeTree(dir));
  return dir;
}

function readEvents(file) {
  if (!fs.existsSync(file)) return [];
  return fs.readFileSync(file, 'utf8').split('\n').filter(Boolean).map(line => JSON.parse(line));
}

function isAlive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return error.code === 'EPERM';
  }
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

/** A launcher plus a fake kernel started through the real spawn path (only the command differs). */
function harness(t, { mode, fakeEnv = {}, timings, preferredPort = 3001 } = {}) {
  const root = tempRoot(t, false);
  const eventsFile = path.join(root, 'events.jsonl');
  const logs = [];
  const launcher = new KernelLauncher({
    log: (level, scope, message, detail) => logs.push({ level, scope, message, detail }),
    timings: timings ? { [mode]: timings } : undefined,
    tmpDir: root,
  });
  // Stop the kernel first: on Windows its working directory cannot be removed while it runs.
  t.after(async () => {
    await launcher.stop();
    removeTree(root);
  });
  const shellEnv = {
    ...process.env,
    FAKE_EVENTS_FILE: eventsFile,
    AF_DESKTOP_KERNEL: mode,
    AF_KERNEL_BIN: 'should-not-reach-the-kernel',
    ...fakeEnv,
  };
  const workspaceDir = path.join(root, 'workspace');
  const plan = port => {
    if (mode === 'rust') {
      const p = buildRustKernelPlan({ bin: process.execPath, port, shellEnv, workspaceDir });
      // The fake kernel is a script, so it runs under node; everything else is the real Rust plan.
      return { ...p, args: [fakeKernel], cwd: root };
    }
    const p = buildTsKernelPlan({
      kernelEntry: fakeKernel, packaged: true, port, shellEnv,
      nodeRuntime: { command: process.execPath, extraEnv: {} }, workspaceDir,
    });
    return { ...p, cwd: root };
  };
  return {
    root, eventsFile, logs, launcher, workspaceDir,
    start: () => launcher.start({ mode, preferredPort, plan }),
    events: () => readEvents(eventsFile),
    scopes: () => logs.map(l => l.scope),
  };
}

// ---------------------------------------------------------------------------
// The switch, the plans and the binary lookup (pure)

test('AF_DESKTOP_KERNEL：不设或为空是 rust，ts/rust 不分大小写，其他值报错', () => {
  assert.equal(resolveKernelMode({}), 'rust');
  assert.equal(resolveKernelMode({ AF_DESKTOP_KERNEL: '' }), 'rust');
  assert.equal(resolveKernelMode({ AF_DESKTOP_KERNEL: ' TS ' }), 'ts');
  assert.equal(resolveKernelMode({ AF_DESKTOP_KERNEL: 'Rust' }), 'rust');
  assert.throws(() => resolveKernelMode({ AF_DESKTOP_KERNEL: 'node' }), /AF_DESKTOP_KERNEL 只能是 ts 或 rust/);
});

test('时限：TS 就绪 15 秒、Rust 就绪 30 秒；TS 关闭 3 秒强杀；Rust 关 stdin 后 10 秒强杀，POSIX 在 8 秒补 SIGTERM', () => {
  const ts = defaultKernelTimings('ts', 'linux');
  assert.deepEqual(ts, { readyTimeoutMs: 15000, healthPollMs: 150, healthRequestTimeoutMs: 600, readyFilePollMs: 50, stopGraceMs: 3000, stopSigtermAtMs: null, killWaitMs: 0 });
  assert.deepEqual(defaultKernelTimings('ts', 'win32'), ts);
  const rust = defaultKernelTimings('rust', 'darwin');
  assert.equal(rust.readyTimeoutMs, 30000);
  assert.equal(rust.stopGraceMs, 10000);
  assert.equal(rust.stopSigtermAtMs, 8000);
  assert.equal(defaultKernelTimings('rust', 'linux').stopSigtermAtMs, 8000);
  assert.equal(defaultKernelTimings('rust', 'win32').stopSigtermAtMs, null, 'Windows: SIGTERM would be TerminateProcess');
});

test('TS 启动计划与抽出前逐项相同（打包态直接跑入口，开发态经 tsx；cwd 是内核包目录）', () => {
  const entry = path.join(path.sep + 'r', 'kernel', 'dist', 'index.js');
  const shellEnv = { PATH: '/bin', KEEP: '1' };
  const common = { kernelEntry: entry, port: 3005, shellEnv, workspaceDir: '/ws', uiDistDir: '/ui' };
  const packaged = buildTsKernelPlan({ ...common, packaged: true, nodeRuntime: { command: '/node', extraEnv: {} } });
  assert.equal(packaged.mode, 'ts');
  assert.equal(packaged.command, '/node');
  assert.deepEqual(packaged.args, [entry]);
  assert.equal(packaged.cwd, path.join(path.sep + 'r', 'kernel'));
  assert.deepEqual(packaged.env, { PATH: '/bin', KEEP: '1', HOST: '127.0.0.1', PORT: '3005', AGENT_OFFICE_WORKSPACE: '/ws', AGENT_OFFICE_UI_DIST: '/ui' });
  assert.deepEqual(packaged.logDetail, { command: '/node', kernelEntry: entry, uiDistDir: '/ui', workspaceDir: '/ws' });

  const dev = buildTsKernelPlan({ ...common, uiDistDir: undefined, packaged: false, nodeRuntime: { command: '/electron', extraEnv: { ELECTRON_RUN_AS_NODE: '1' } } });
  assert.deepEqual(dev.args, ['--import', 'tsx', entry]);
  assert.equal(dev.env.ELECTRON_RUN_AS_NODE, '1');
  assert.equal('AGENT_OFFICE_UI_DIST' in dev.env, false);
  assert.equal(dev.logDetail.uiDistDir, null);

  const options = kernelSpawnOptions(packaged);
  assert.deepEqual(options.stdio, ['ignore', 'pipe', 'pipe', 'ipc']);
  assert.equal(options.windowsHide, true);
  assert.equal(options.cwd, packaged.cwd);
});

test('Rust 启动计划：直接执行二进制，传 HOST/PORT/工作区/UI，不带开关变量和 ELECTRON_RUN_AS_NODE，不弹窗', () => {
  const bin = path.join(path.sep + 'app', 'resources', 'kernel-rs', 'agentflagship-kernel');
  const plan = buildRustKernelPlan({
    bin, port: 4100, workspaceDir: '/ws', uiDistDir: '/ui',
    shellEnv: { PATH: '/bin', AF_DESKTOP_KERNEL: 'rust', AF_KERNEL_BIN: '/x', ELECTRON_RUN_AS_NODE: '1', AF_UNIT_PRICES: '{}' },
  });
  assert.equal(plan.mode, 'rust');
  assert.equal(plan.command, bin);
  assert.deepEqual(plan.args, [], 'the launcher appends --ready-file and --exit-when-stdin-closes');
  assert.equal(plan.cwd, path.dirname(bin));
  assert.deepEqual(plan.env, { PATH: '/bin', AF_UNIT_PRICES: '{}', HOST: '127.0.0.1', PORT: '4100', AGENT_OFFICE_WORKSPACE: '/ws', AGENT_OFFICE_UI_DIST: '/ui' });
  const options = kernelSpawnOptions(plan);
  assert.deepEqual(options.stdio, ['pipe', 'pipe', 'pipe']);
  assert.equal(options.windowsHide, true);
  assert.equal('AGENT_OFFICE_UI_DIST' in buildRustKernelPlan({ bin, port: 1, workspaceDir: '/ws', shellEnv: {} }).env, false);
});

test('Rust 二进制：打包态在 resources/kernel-rs；开发态 AF_KERNEL_BIN 优先，其次 target/release，不回退 debug', () => {
  assert.equal(rustKernelBinaryName('win32'), 'agentflagship-kernel.exe');
  assert.equal(rustKernelBinaryName('darwin'), 'agentflagship-kernel');
  const repoRoot = path.resolve('/repo');
  const resourcesPath = path.resolve('/app/resources');
  const packagedBin = path.join(resourcesPath, 'kernel-rs', 'agentflagship-kernel.exe');
  const has = (...files) => file => files.includes(file);

  assert.deepEqual(resolveRustKernelBinary({ packaged: true, resourcesPath, repoRoot, platform: 'win32', env: { AF_KERNEL_BIN: '/elsewhere' }, exists: has(packagedBin, path.resolve('/elsewhere')) }), { bin: packagedBin }, 'packaged ignores AF_KERNEL_BIN');
  const missing = resolveRustKernelBinary({ packaged: true, resourcesPath, repoRoot, platform: 'win32', exists: has() });
  assert.match(missing.error, /找不到 AgentFlagship 后台程序/);
  assert.ok(missing.error.includes(packagedBin));

  const release = path.join(repoRoot, 'target', 'release', 'agentflagship-kernel');
  const debug = path.join(repoRoot, 'target', 'debug', 'agentflagship-kernel');
  assert.deepEqual(resolveRustKernelBinary({ packaged: false, repoRoot, platform: 'linux', env: {}, exists: has(release) }), { bin: release });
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
  assert.match(describeRustStartFailure({ tail: '[AgentFlagship Kernel] 启动失败: 无法监听 127.0.0.1:3001: in use' }), /端口被占用/);
  assert.equal(describeRustStartFailure({ tail: '无法监听退出信号' }), null, 'the signal-watch warning is not a bind failure');
  assert.match(describeRustStartFailure({ tail: '', timedOut: true }), /杀毒软件/);
  assert.equal(describeRustStartFailure({ tail: 'something else' }), null);
});

// ---------------------------------------------------------------------------
// TS path against the fake kernel (IPC)

test('TS 路径：经 IPC 拿令牌、/api/health 通过后就绪，SIGTERM 停止', async t => {
  const h = harness(t, { mode: 'ts' });
  const result = await h.start();
  assert.deepEqual(Object.keys(result).sort(), ['baseUrl', 'managed', 'port']);
  assert.equal(result.baseUrl, `http://127.0.0.1:${result.port}`);
  assert.equal(result.managed, true);
  const token = h.launcher.getSessionToken();
  assert.match(token, /^[A-Za-z0-9_-]{43}$/);
  assert.equal(await getStatus(result.port, '/api/health', token), 200);
  const [started] = h.events();
  assert.equal(started.hasIpc, true);
  assert.deepEqual(started.argv, [], 'packaged TS: node <entry>, no ready-file arguments');
  assert.equal(started.workspace, h.workspaceDir);
  assert.equal(started.host, '127.0.0.1');
  assert.deepEqual(h.scopes().slice(0, 1), ['SPAWN']);
  assert.ok(h.scopes().includes('READY'));

  const pid = h.launcher.getPid();
  const outcome = await h.launcher.stop();
  assert.equal(outcome.how, 'exited');
  assert.equal(isAlive(pid), false);
  if (!isWindows) assert.ok(h.events().some(e => e.event === 'sigterm'), 'POSIX: the kernel saw SIGTERM');
  assert.throws(() => h.launcher.getSessionToken(), /内核尚未连接/);
  assert.equal(h.scopes().includes('STOP'), false, 'the TS path logs exactly what it logged before');
});

test('TS 路径：端口不符的 IPC 消息被忽略，到时限报超时并停掉内核', async t => {
  const h = harness(t, { mode: 'ts', fakeEnv: { FAKE_MODE: 'bad-ready' }, timings: { readyTimeoutMs: 1200 } });
  await assert.rejects(h.start(), /启动 AgentFlagship 调度内核超时（端口 \d+）/);
  assert.ok(h.scopes().includes('TIMEOUT'));
  const pid = h.events()[0].pid;
  assert.ok(await waitFor(() => !isAlive(pid)), 'the timed-out kernel is gone');
});

test('TS 路径：就绪前退出，报原来的文案并带日志尾部', async t => {
  const h = harness(t, { mode: 'ts', fakeEnv: { FAKE_MODE: 'exit-early', FAKE_EXIT_CODE: '2', FAKE_STDERR: 'boom from kernel' } });
  await assert.rejects(h.start(), error => {
    // The TS path reads the tail as soon as 'exit' fires (unchanged behaviour), so on a slow machine
    // the last stderr line may not have arrived yet; when it is there it is appended verbatim.
    assert.match(error.message, /^Kernel 进程意外退出 \(code=2, signal=null\)(\nboom from kernel)?$/);
    return true;
  });
  assert.ok(await waitFor(() => h.logs.some(l => l.scope === 'STDERR' && l.level === 'WARN' && l.message === 'boom from kernel')));
  assert.ok(h.logs.some(l => l.scope === 'EXIT' && l.level === 'ERROR'));
  assert.ok(h.logs.some(l => l.scope === 'BOOT' && l.level === 'ERROR'));
});

test('TS 路径：不理 SIGTERM 的内核 3 秒后被强杀（POSIX）；Windows 上 SIGTERM 即结束进程', async t => {
  const h = harness(t, { mode: 'ts', fakeEnv: { FAKE_IGNORE_SIGTERM: '1' } });
  await h.start();
  const pid = h.launcher.getPid();
  const outcome = await h.launcher.stop();
  if (isWindows) {
    assert.equal(outcome.how, 'exited');
    assert.ok(outcome.elapsedMs < 3000);
  } else {
    assert.equal(outcome.how, 'killed');
    assert.ok(outcome.elapsedMs >= 2900, `waited ${outcome.elapsedMs} ms before SIGKILL`);
  }
  assert.ok(await waitFor(() => !isAlive(pid)));
});

// ---------------------------------------------------------------------------
// Rust path against the fake kernel (ready file, stdin)

test('Rust 路径：传 --ready-file 和 --exit-when-stdin-closes，读 ready 文件后查 /api/health 就绪', async t => {
  const h = harness(t, { mode: 'rust' });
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
  const h = harness(t, { mode: 'rust', fakeEnv: { FAKE_MODE: 'no-ready' }, timings: { readyTimeoutMs: 1200 } });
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
    mode: 'rust',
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
  const h = harness(t, { mode: 'rust', fakeEnv: { FAKE_MODE: 'bad-ready' } });
  const startedAt = Date.now();
  await assert.rejects(h.start(), /就绪文件内容无效（端口/);
  assert.ok(Date.now() - startedAt < 10000);
  const [started] = h.events();
  assert.ok(await waitFor(() => !isAlive(started.pid)));
});

test('Rust 路径：spawn 失败（二进制不存在）时给出“安装可能不完整”的提示', async t => {
  const root = tempRoot(t);
  const logs = [];
  const launcher = new KernelLauncher({ log: (level, scope, message) => logs.push({ level, scope, message }), tmpDir: root });
  const bin = path.join(root, 'missing', rustKernelBinaryName());
  await assert.rejects(
    launcher.start({ mode: 'rust', preferredPort: 3001, plan: port => buildRustKernelPlan({ bin, port, shellEnv: {}, workspaceDir: root }) }),
    /无法运行 AgentFlagship 后台程序（ENOENT）[\s\S]*内核子进程启动失败（ENOENT）/,
  );
  assert.deepEqual(await launcher.stop(), { how: 'not-running' });
  assert.equal(fs.readdirSync(root).length, 0, 'ready directory removed');
});

test('Rust 路径：探测后端口被抢占（内核报无法监听）时换端口重试一次', async t => {
  const first = await findAvailablePort(20000 + Math.floor(Math.random() * 20000));
  const h = harness(t, { mode: 'rust', preferredPort: first, fakeEnv: { FAKE_BIND_FAIL_PORT: String(first) } });
  const result = await h.start();
  assert.notEqual(result.port, first);
  assert.ok(result.port > first);
  const starts = h.events().filter(e => e.event === 'start');
  assert.deepEqual(starts.map(e => e.port), [first, result.port]);
  assert.ok(h.logs.some(l => l.scope === 'BOOT' && l.level === 'WARN' && l.message.includes(`端口 ${first} 被占用`)));
});

test('Rust 路径：就绪后崩溃走共用的重启策略（第 1 次间隔 1 秒），重启后是新进程、新令牌', async t => {
  const root = tempRoot(t);
  const h = harness(t, { mode: 'rust', fakeEnv: { FAKE_CRASH_AFTER_MS: '200', FAKE_CRASH_ONCE_FILE: path.join(root, 'crashed-once') } });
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
  t.after(() => restarter.stop());

  const first = await h.start();
  const firstPid = h.launcher.getPid();
  const firstToken = h.launcher.getSessionToken();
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
  const h = harness(t, { mode: 'rust', fakeEnv: { FAKE_IGNORE_STDIN: '1', FAKE_IGNORE_SIGTERM: '1' } });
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
  const h = harness(t, { mode: 'rust', fakeEnv: { FAKE_IGNORE_STDIN: '1' }, timings: { stopSigtermAtMs: 500, stopGraceMs: 3000 } });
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
    await launcher.start({ mode: 'rust', preferredPort: 3001, plan: port => ({ ...buildRustKernelPlan({ bin: process.execPath, port, shellEnv: { ...process.env, FAKE_EVENTS_FILE: ${JSON.stringify(eventsFile)} }, workspaceDir: ${JSON.stringify(root)} }), args: [${JSON.stringify(fakeKernel)}] }) });
    process.stdout.write('ready\\n');
    setInterval(() => {}, 1000);
  `;
  const parent = spawn(process.execPath, ['--experimental-strip-types', '--input-type=module', '-e', script], { stdio: ['ignore', 'pipe', 'inherit'], windowsHide: true });
  t.after(() => { try { parent.kill('SIGKILL'); } catch { /* gone */ } });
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
  const h = harness(t, { mode: 'rust' });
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
  const h = harness(t, { mode: 'rust', fakeEnv: { FAKE_HEALTH_FAIL: '1' }, timings: { readyTimeoutMs: 1000 } });
  await assert.rejects(h.start(), /启动 AgentFlagship 调度内核超时/);
  const events = h.events();
  assert.ok(events.some(e => e.event === 'ready'), 'the ready file had been written');
  const readyFile = events[0].argv[1];
  assert.equal(fs.existsSync(readyFile), false);
  assert.deepEqual(fs.readdirSync(h.root).filter(f => f.startsWith('af-ready-')), []);
});

test('就绪文件：删除失败不影响启动，但记一条 WARN', async t => {
  const root = tempRoot(t, false);
  const logs = [];
  const attempts = [];
  const launcher = new KernelLauncher({
    log: (level, scope, message, detail) => logs.push({ level, scope, message, detail }),
    tmpDir: root,
    removeDir: dir => { attempts.push(dir); throw Object.assign(new Error('EPERM: simulated'), { code: 'EPERM' }); },
  });
  t.after(async () => {
    await launcher.stop();
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
  });
  const result = await launcher.start({
    mode: 'rust', preferredPort: 3001,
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
  const root = tempRoot(t, false);
  const eventsFile = path.join(root, 'events.jsonl');
  const crashOnceFile = path.join(root, 'crashed-once');
  const logs = [];
  const launcher = new KernelLauncher({
    log: (level, scope, message, detail) => logs.push({ level, scope, message, detail }),
    tmpDir: root,
  });
  let holder = null;
  t.after(async () => {
    await launcher.stop();
    if (holder) await new Promise(resolve => holder.close(() => resolve()));
    removeTree(root);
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
        FAKE_CRASH_AFTER_MS: '150',
        FAKE_CRASH_ONCE_FILE: crashOnceFile,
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
      return launcher.start({ mode: 'rust', preferredPort: launcher.getPort(), plan: makePlan });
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
  t.after(() => restarter.stop());

  const first = await launcher.start({ mode: 'rust', preferredPort: preferred, plan: makePlan });
  const firstToken = launcher.getSessionToken();
  const second = await restartedPromise;

  assert.deepEqual(statuses.map(s => s.state), ['restarting', 'restarted']);
  assert.notEqual(second.port, first.port, 'moved off the port held by the lingering process');
  assert.notEqual(launcher.getSessionToken(), firstToken);
  assert.equal(await getStatus(second.port, '/api/health', launcher.getSessionToken()), 200);
  assert.equal((await launcher.stop()).how, 'exited');
});

test('Rust 路径重启：连续失败达到上限后放弃（gave-up），不再继续拉起，手动 retry 可恢复', async t => {
  const root = tempRoot(t, false);
  const eventsFile = path.join(root, 'events.jsonl');
  const crashOnceFile = path.join(root, 'crashed-once');
  const launcher = new KernelLauncher({ log: () => {}, tmpDir: root });
  t.after(async () => {
    await launcher.stop();
    removeTree(root);
  });

  let startCount = 0;
  let forceFail = true;
  const workspaceDir = path.join(root, 'workspace');
  const makePlan = port => {
    const extraEnv = startCount === 1
      ? { FAKE_CRASH_AFTER_MS: '120', FAKE_CRASH_ONCE_FILE: crashOnceFile }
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
      return launcher.start({ mode: 'rust', preferredPort: launcher.getPort(), plan: makePlan });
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
  t.after(() => restarter.stop());

  startCount = 1;
  await launcher.start({ mode: 'rust', preferredPort: 3001, plan: makePlan });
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
    const root = tempRoot(t, false);
    const eventsFile = path.join(root, 'events.jsonl');
    const launcher = new KernelLauncher({ log: () => {}, tmpDir: root });
    t.after(async () => {
      await launcher.stop();
      removeTree(root);
    });
    const workspaceDir = path.join(root, 'workspace');
    const makePlan = port => ({
      ...buildRustKernelPlan({
        bin: process.execPath,
        port,
        shellEnv: { ...process.env, FAKE_EVENTS_FILE: eventsFile, FAKE_CRASH_AFTER_MS: '120' },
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
      start: () => launcher.start({ mode: 'rust', preferredPort: launcher.getPort(), plan: makePlan }),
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

    await launcher.start({ mode: 'rust', preferredPort: 3001, plan: makePlan });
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
    const root = tempRoot(t, false);
    const eventsFile = path.join(root, 'events.jsonl');
    const crashOnceFile = path.join(root, 'crashed-once');
    const launcher = new KernelLauncher({ log: () => {}, tmpDir: root });
    t.after(async () => {
      await launcher.stop();
      removeTree(root);
    });
    const workspaceDir = path.join(root, 'workspace');
    const makePlan = port => ({
      ...buildRustKernelPlan({
        bin: process.execPath,
        port,
        shellEnv: {
          ...process.env,
          FAKE_EVENTS_FILE: eventsFile,
          FAKE_CRASH_AFTER_MS: '120',
          FAKE_CRASH_ONCE_FILE: crashOnceFile,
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
        const startPromise = launcher.start({ mode: 'rust', preferredPort: launcher.getPort(), plan: makePlan });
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
    t.after(() => restarter.stop());

    await launcher.start({ mode: 'rust', preferredPort: 3001, plan: makePlan });
    const outcome = await stopStartedPromise;
    assert.equal(outcome.how, 'exited');
    assert.equal(outcome.code, 0);
    assert.deepEqual(statuses, ['restarting'], 'must not report restarted after app quit');

    const starts = readEvents(eventsFile).filter(e => e.event === 'start');
    assert.equal(starts.length, 2);
    assert.ok(await waitFor(() => !isAlive(starts[1].pid)), 'replacement kernel exited cleanly');
  }
});
