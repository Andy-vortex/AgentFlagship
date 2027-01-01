import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import {
  assertDesktopKernelStopLog,
  assertKernelShutdownLog,
  buildIsolatedAppEnv,
  findDescendantProcesses,
  isKernelProcessEntry,
  isProcessAlive,
  killProcessTree,
  listSystemProcesses,
  parseCliArgs,
  parseDesktopKernelStopRecords,
  parseDevToolsActivePort,
  parseDevToolsStderrLine,
  resolvePackagedAppExecutable,
  sanitizeLogText,
  verifyPackagedApp,
  resultLines,
} from './verify-packaged-app.mjs';
import { directorySize, kernelStartMs, measurementLines, parsePidRss, readTreeMemory, treeMemory } from './app-measure.mjs';
import { isBelow, kernelFileLine, locateKernel, outsideMessage, plainExecutablePath, realLocation, unknownMessage } from './kernel-in-package.mjs';

function makeTempDir(prefix = 'af-app-test-') {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

/** Windows may hold a program for a moment after it has ended. `fs.rmSync` gives up at once then, whatever its
 *  `maxRetries` (node 24: "permission denied" is not among the errors it retries); `fs.promises.rm` does retry, but anew
 *  at every level of a tree, which multiplies. So one entry at a time, what is inside first: each has these retries
 *  once, and the first that cannot be removed is the error. */
async function cleanupDir(dir) {
  const inside = fs.readdirSync(dir, { recursive: true, withFileTypes: true }).map((entry) => path.join(entry.parentPath, entry.name));
  for (const entry of [dir, ...inside].reverse()) {
    await fs.promises.rm(entry, { recursive: true, force: true, maxRetries: 10, retryDelay: 50 });
  }
}

test('resolvePackagedAppExecutable: Windows、macOS、Linux 三平台路径解析与缺失报错', async () => {
  const root = makeTempDir();
  try {
    // Windows
    const winDir = path.join(root, 'win-unpacked');
    fs.mkdirSync(winDir, { recursive: true });
    const winExe = path.join(winDir, 'AgentFlagship.exe');
    fs.writeFileSync(winExe, 'MZ', 'utf8');
    const winRes = resolvePackagedAppExecutable(winDir, { platform: 'win32' });
    assert.equal(winRes.executable, winExe);
    assert.equal(winRes.platform, 'win32');
    assert.equal(winRes.resolution, 'preferred');

    // macOS (parent dir containing .app)
    const macDir = path.join(root, 'mac-arm64');
    const macBin = path.join(macDir, 'AgentFlagship.app', 'Contents', 'MacOS', 'AgentFlagship');
    fs.mkdirSync(path.dirname(macBin), { recursive: true });
    fs.writeFileSync(macBin, 'mach-o', 'utf8');
    const macRes = resolvePackagedAppExecutable(macDir, { platform: 'darwin' });
    assert.equal(macRes.executable, macBin);
    assert.equal(macRes.resolution, 'preferred');
    // macOS (direct .app path)
    const macDirectRes = resolvePackagedAppExecutable(path.join(macDir, 'AgentFlagship.app'), { platform: 'darwin' });
    assert.equal(macDirectRes.executable, macBin);
    assert.equal(macDirectRes.resolution, 'preferred');

    // Linux (preferred executableName `agentflagship`)
    const linuxDir = path.join(root, 'linux-unpacked');
    fs.mkdirSync(linuxDir, { recursive: true });
    const linuxBin = path.join(linuxDir, 'agentflagship');
    fs.writeFileSync(linuxBin, Buffer.from([0x7f, 0x45, 0x4c, 0x46, 0x02]));
    fs.writeFileSync(path.join(linuxDir, 'chrome-sandbox'), Buffer.from([0x7f, 0x45, 0x4c, 0x46, 0x02]));
    fs.writeFileSync(path.join(linuxDir, 'other-elf'), Buffer.from([0x7f, 0x45, 0x4c, 0x46, 0x02]));
    const linuxRes = resolvePackagedAppExecutable(linuxDir, { platform: 'linux' });
    assert.equal(linuxRes.executable, linuxBin);
    assert.equal(linuxRes.resolution, 'preferred');

    // Linux (ELF fallback when executable name differs, ignoring chrome-sandbox & .so)
    const linuxAltDir = path.join(root, 'linux-alt');
    fs.mkdirSync(linuxAltDir, { recursive: true });
    const altBin = path.join(linuxAltDir, 'custom-electron-app');
    fs.writeFileSync(altBin, Buffer.from([0x7f, 0x45, 0x4c, 0x46, 0x02]));
    fs.writeFileSync(path.join(linuxAltDir, 'chrome-sandbox'), Buffer.from([0x7f, 0x45, 0x4c, 0x46, 0x02]));
    fs.writeFileSync(path.join(linuxAltDir, 'libffmpeg.so'), Buffer.from([0x7f, 0x45, 0x4c, 0x46, 0x02]));
    const linuxAltRes = resolvePackagedAppExecutable(linuxAltDir, { platform: 'linux' });
    assert.equal(linuxAltRes.executable, altBin);
    assert.equal(linuxAltRes.resolution, 'fallback');

    // Missing executable throws
    const emptyDir = path.join(root, 'empty');
    fs.mkdirSync(emptyDir, { recursive: true });
    assert.throws(() => resolvePackagedAppExecutable(emptyDir, { platform: 'win32' }), /未在 Windows 解包目录中找到/);
    assert.throws(() => resolvePackagedAppExecutable(emptyDir, { platform: 'darwin' }), /未在 macOS 解包目录中找到/);
    assert.throws(() => resolvePackagedAppExecutable(emptyDir, { platform: 'linux' }), /未在 Linux 解包目录中找到/);
  } finally {
    await cleanupDir(root);
  }
});

test('buildIsolatedAppEnv: 隔离用户目录、收窄 PATH、剥离敏感与覆盖变量', () => {
  const dirs = {
    homeDir: '/tmp/iso/home',
    appDataDir: '/tmp/iso/appdata',
    localAppDataDir: '/tmp/iso/localappdata',
    xdgConfigDir: '/tmp/iso/xdg-config',
    xdgDataDir: '/tmp/iso/xdg-data',
    xdgCacheDir: '/tmp/iso/xdg-cache',
    xdgStateDir: '/tmp/iso/xdg-state',
    xdgRuntimeDir: '/tmp/iso/xdg-runtime',
    tmpDir: '/tmp/iso/tmp',
  };
  const pollutedHost = {
    SystemRoot: 'C:\\Windows',
    PATH: '/custom/user/bin:/usr/bin',
    HOME: '/home/real-user',
    USERPROFILE: 'C:\\Users\\RealUser',
    APPDATA: 'C:\\Users\\RealUser\\AppData\\Roaming',
    LOCALAPPDATA: 'C:\\Users\\RealUser\\AppData\\Local',
    AF_DESKTOP_KERNEL: 'ts',
    AF_KERNEL_BIN: '/fake/bin',
    ELECTRON_RUN_AS_NODE: '1',
    GITHUB_TOKEN: 'ghp_secret_value_1234567890',
    HTTP_PROXY: 'http://proxy.internal:8080',
    DISPLAY: ':99',
    XAUTHORITY: '/tmp/xvfb-auth',
    USER: 'runner',
  };

  const winEnv = buildIsolatedAppEnv(dirs, { platform: 'win32', hostEnv: pollutedHost });
  assert.equal(winEnv.HOME, dirs.homeDir);
  assert.equal(winEnv.USERPROFILE, dirs.homeDir);
  assert.equal(winEnv.APPDATA, dirs.appDataDir);
  assert.equal(winEnv.LOCALAPPDATA, dirs.localAppDataDir);
  assert.equal(winEnv.TEMP, dirs.tmpDir);
  assert.equal(winEnv.TMP, dirs.tmpDir);
  assert.ok(!winEnv.PATH.includes('/custom/user/bin'));
  assert.ok(winEnv.PATH.includes('C:\\Windows\\System32'));
  assert.equal(winEnv.AF_DESKTOP_KERNEL, undefined);
  assert.equal(winEnv.AF_KERNEL_BIN, undefined);
  assert.equal(winEnv.ELECTRON_RUN_AS_NODE, undefined);
  assert.equal(winEnv.GITHUB_TOKEN, undefined);
  assert.equal(winEnv.HTTP_PROXY, undefined);
  assert.equal(winEnv.DISPLAY, undefined);

  const linuxEnv = buildIsolatedAppEnv(dirs, { platform: 'linux', hostEnv: pollutedHost });
  assert.equal(linuxEnv.HOME, dirs.homeDir);
  assert.equal(linuxEnv.XDG_CONFIG_HOME, dirs.xdgConfigDir);
  assert.equal(linuxEnv.XDG_DATA_HOME, dirs.xdgDataDir);
  assert.equal(linuxEnv.XDG_CACHE_HOME, dirs.xdgCacheDir);
  assert.equal(linuxEnv.XDG_STATE_HOME, dirs.xdgStateDir);
  assert.equal(linuxEnv.XDG_RUNTIME_DIR, dirs.xdgRuntimeDir);
  assert.equal(linuxEnv.PATH, '/usr/bin:/bin:/usr/sbin:/sbin');
  assert.equal(linuxEnv.DISPLAY, ':99');
  assert.equal(linuxEnv.XAUTHORITY, '/tmp/xvfb-auth');
  assert.equal(linuxEnv.SHELL, '/bin/sh');
  assert.equal(linuxEnv.GITHUB_TOKEN, undefined);

  const macEnv = buildIsolatedAppEnv(dirs, { platform: 'darwin', hostEnv: pollutedHost });
  assert.equal(macEnv.HOME, dirs.homeDir);
  assert.equal(macEnv.TMPDIR, dirs.tmpDir);
  assert.equal(macEnv.PATH, '/usr/bin:/bin:/usr/sbin:/sbin');
  assert.equal(macEnv.DISPLAY, undefined);
  assert.equal(macEnv.AF_DESKTOP_KERNEL, undefined);
});

test('parseDevToolsActivePort 与 parseDevToolsStderrLine: 正确解析端口与路径并拒绝畸形输入', () => {
  assert.deepEqual(
    parseDevToolsActivePort('43210\n/devtools/browser/aaaa-bbbb\n'),
    { port: 43210, wsPath: '/devtools/browser/aaaa-bbbb', wsUrl: 'ws://127.0.0.1:43210/devtools/browser/aaaa-bbbb' },
  );
  assert.deepEqual(
    parseDevToolsActivePort('9222\r\n/devtools/browser/win-guid\r\n'),
    { port: 9222, wsPath: '/devtools/browser/win-guid', wsUrl: 'ws://127.0.0.1:9222/devtools/browser/win-guid' },
  );
  assert.equal(parseDevToolsActivePort('not-a-port\n/devtools/browser/x'), null);
  assert.equal(parseDevToolsActivePort('9222\n/not-devtools/x'), null);
  assert.equal(parseDevToolsActivePort('9222'), null);

  assert.deepEqual(
    parseDevToolsStderrLine('DevTools listening on ws://127.0.0.1:51234/devtools/browser/1111-2222'),
    { port: 51234, wsPath: '/devtools/browser/1111-2222', wsUrl: 'ws://127.0.0.1:51234/devtools/browser/1111-2222' },
  );
  assert.deepEqual(
    parseDevToolsStderrLine('[1234] DevTools listening on ws://[::1]:55555/devtools/browser/ipv6-id'),
    { port: 55555, wsPath: '/devtools/browser/ipv6-id', wsUrl: 'ws://127.0.0.1:55555/devtools/browser/ipv6-id' },
  );
  assert.equal(parseDevToolsStderrLine('ordinary stderr message'), null);
});

test('sanitizeLogText: 脱敏令牌、Authorization 头、Bearer 与 URL 查询参数', () => {
  const sampleToken = 'AbCdEfGhIjKlMnOpQrStUvWxYz0123456789_-abcde';
  const raw = [
    `Authorization: Bearer ${sampleToken}`,
    `authorization: ${sampleToken}`,
    `request header Bearer ${sampleToken} ok`,
    `{"type":"kernel-ready","port":3001,"token":"${sampleToken}"}`,
    `ws://127.0.0.1:3001/ws?token=${sampleToken}&foo=bar`,
    `session_token=${sampleToken}`,
    'normal log line: port=3001 status=200',
  ].join('\n');

  const sanitized = sanitizeLogText(raw);
  assert.ok(!sanitized.includes(sampleToken), '脱敏后日志不应包含任何令牌原文');
  assert.ok(sanitized.includes('Authorization: [REDACTED]'));
  assert.ok(sanitized.includes('Bearer [REDACTED]'));
  assert.ok(sanitized.includes('"token":"[REDACTED]"'));
  assert.ok(sanitized.includes('?token=[REDACTED]&foo=bar'));
  assert.ok(sanitized.includes('normal log line: port=3001 status=200'));
});

test('findDescendantProcesses 与 isKernelProcessEntry: 仅按父子关系找内核子进程，不按全机进程名误匹配', () => {
  const snapshot = [
    { pid: 100, ppid: 1, name: 'AgentFlagship.exe', executablePath: 'C:\\app\\AgentFlagship.exe' },
    { pid: 101, ppid: 100, name: 'agentflagship-kernel.exe', executablePath: 'C:\\app\\resources\\kernel\\agentflagship-kernel.exe' },
    { pid: 102, ppid: 100, name: 'AgentFlagship.exe', executablePath: 'C:\\app\\AgentFlagship.exe' },
    { pid: 103, ppid: 102, name: 'agentflagship-kernel.exe', executablePath: 'C:\\app\\resources\\kernel\\agentflagship-kernel.exe' },
    // Unrelated process with the same binary name owned by another PID:
    { pid: 999, ppid: 50, name: 'agentflagship-kernel.exe', executablePath: 'C:\\other\\agentflagship-kernel.exe' },
  ];

  const descendants = findDescendantProcesses(100, snapshot);
  const kernelPids = descendants
    .filter((entry) => isKernelProcessEntry(entry, 'win32'))
    .map((entry) => entry.pid);

  assert.deepEqual(kernelPids, [101, 103]);
  assert.ok(!kernelPids.includes(999));

  assert.equal(isKernelProcessEntry({ name: 'agentflagship-kernel', executablePath: '/opt/app/resources/kernel/agentflagship-kernel' }, 'linux'), true);
  assert.equal(isKernelProcessEntry({ name: 'chrome-sandbox', executablePath: '/opt/app/chrome-sandbox' }, 'linux'), false);
});

test('isKernelProcessEntry: 有可执行文件路径时只看它的文件名，读不到时才看命令行和进程名', () => {
  const file = 'agentflagship-kernel';
  for (const [platform, entry, expected] of [
    // The name changed or cut, the file right.
    ['linux', { name: 'MainThread', executablePath: `/opt/app/${file}`, command: 'x' }, true],
    ['linux', { name: 'agentflagship-k', executablePath: `/opt/Agent Flagship/${file}`, command: `/opt/Agent Flagship/${file}` }, true],
    ['linux', { name: 'agentflagship-k', executablePath: `/opt/app/${file} (deleted)` }, true],
    ['win32', { name: 'x', executablePath: `C:\\Program Files\\app\\${file}.exe` }, true],
    ['darwin', { name: file, executablePath: `/Volumes/My Disk/A.app/Contents/Resources/kernel/${file}` }, true],
    // The name or the command line right, the file another one.
    ['linux', { name: file, executablePath: '/usr/bin/sleep', command: 'sleep 9' }, false],
    ['linux', { name: 'sleep', executablePath: '/usr/bin/sleep', command: `${file} 9` }, false],
    ['linux', { name: 'sleep', executablePath: `/opt/${file} old/sleep` }, false],
    ['win32', { name: `${file}.exe`, executablePath: 'C:\\x\\other.exe' }, false],
    // The file not readable.
    ['linux', { name: 'agentflagship-k', executablePath: '', command: `/opt/app/${file} --port 0` }, true],
    ['win32', { name: `${file}.exe`, executablePath: '', command: `${file}.exe` }, true],
    ['linux', { name: 'agentflagship-k', executablePath: '', command: '' }, false],
  ]) {
    assert.equal(isKernelProcessEntry(entry, platform), expected, JSON.stringify([platform, entry]));
  }
});

test('parseCliArgs: 支持 --log-dir 与 --timeout-ms', () => {
  const parsed = parseCliArgs(['packages/desktop/release/win-unpacked', '--log-dir', '/tmp/logs', '--timeout-ms', '90000']);
  assert.equal(parsed.targetDir, 'packages/desktop/release/win-unpacked');
  assert.equal(parsed.logDir, '/tmp/logs');
  assert.equal(parsed.totalTimeoutMs, 90000);
  assert.throws(() => parseCliArgs(['dir', '--timeout-ms', '-5']), /正整数/);
});

test('verifyPackagedApp: 超时后结束假子进程树、报出卡住步骤并写出脱敏日志', async () => {
  const root = makeTempDir('af-app-timeout-');
  const logDir = path.join(root, 'logs');
  const grandchildPidFile = path.join(root, 'grandchild.pid');
  const secretToken = 'ZzYyXxWwVvUuTtSsRrQqPpOoNnMmLlKkJjIiHhGg123';

  // Fake app process: prints a line with a fake Bearer token, spawns a grandchild process, says so in a
  // file and hangs without ever creating DevToolsActivePort. The grandchild runs outside of `root`: a
  // process keeps its working directory from being deleted for a while after its pid is gone.
  const parentScript = `
    const { spawn } = require('node:child_process');
    const fs = require('node:fs');
    fs.writeSync(2, 'Authorization: Bearer ${secretToken}\\n');
    const child = spawn(process.execPath, ['-e', 'setInterval(() => {}, 10000)'], { stdio: 'ignore', windowsHide: true, cwd: ${JSON.stringify(os.tmpdir())} });
    fs.writeFileSync(${JSON.stringify(grandchildPidFile + '.part')}, String(child.pid), 'utf8');
    fs.renameSync(${JSON.stringify(grandchildPidFile + '.part')}, ${JSON.stringify(grandchildPidFile)});
    setInterval(() => {}, 10000);
  `;

  // The limit runs out when the fake app has done all that, however long this machine takes to start it.
  // The two minutes only end a hang.
  const startedAt = Date.now();
  const now = () => startedAt + (fs.existsSync(grandchildPidFile) || Date.now() - startedAt > 120_000 ? 1200 : 0);

  try {
    await assert.rejects(
      () =>
        verifyPackagedApp(root, {
          now,
          totalTimeoutMs: 1200,
          devToolsTimeoutMs: 1200,
          logDir,
          spawnPlan: ({ env }) => ({
            command: process.execPath,
            args: ['-e', parentScript],
            env,
            cwd: root,
          }),
        }),
      (err) => {
        assert.match(err.message, /wait-devtools-port/);
        assert.ok(!err.message.includes(secretToken), '错误信息中不应泄露令牌');
        return true;
      },
    );

    // Wait briefly for OS to reap the killed grandchild.
    assert.ok(fs.existsSync(grandchildPidFile), '假应用还没起好孙进程就超时了');
    const grandchildPid = Number(fs.readFileSync(grandchildPidFile, 'utf8').trim());
    assert.ok(grandchildPid > 0, String(grandchildPid));
    const deadline = Date.now() + 3000;
    while (isProcessAlive(grandchildPid) && Date.now() < deadline) {
      await new Promise((r) => setTimeout(r, 50));
    }
    assert.equal(isProcessAlive(grandchildPid), false, `超时收尾后孙进程 PID=${grandchildPid} 应已退出`);

    // Verify sanitized diagnostic artifacts were written.
    const appOutput = fs.readFileSync(path.join(logDir, 'app-output.log'), 'utf8');
    assert.ok(!appOutput.includes(secretToken), '收集的 app-output.log 不应包含令牌');
    assert.ok(appOutput.includes('[REDACTED]'));
    const summary = JSON.parse(fs.readFileSync(path.join(logDir, 'smoke-summary.json'), 'utf8'));
    assert.equal(summary.ok, false);
    assert.equal(summary.step, 'wait-devtools-port');
  } finally {
    await cleanupDir(root);
  }
});

test('parseDesktopKernelStopRecords 与 assertDesktopKernelStopLog: 校验正常 STOP 记录并拒绝缺失/强杀/异常退出码', () => {
  const validLog = [
    '[2026-12-20T10:00:00.000Z] [pid:4200] [INFO] [READY] 内核就绪 http://127.0.0.1:3001',
    '[2026-12-20T10:00:02.123Z] [pid:4200] [INFO] [STOP] 内核已停止（exited，38 ms，code=0, signal=null）',
    '{"pid":4201}',
  ].join('\n');

  const records = parseDesktopKernelStopRecords(validLog);
  assert.equal(records.length, 1);
  assert.equal(records[0].appPid, 4200);
  assert.equal(records[0].how, 'exited');
  assert.equal(records[0].elapsedMs, 38);
  assert.equal(records[0].code, 0);
  assert.equal(records[0].signal, null);
  assert.equal(records[0].kernelPid, 4201);

  const ok = assertDesktopKernelStopLog(validLog, { appPid: 4200, kernelPids: [4201] });
  assert.equal(ok.summary, 'self-exit (exited) code=0 signal=null in 38 ms');

  // Missing STOP record (e.g. killed directly without before-quit)
  const noStopLog = '[2026-12-20T10:00:00.000Z] [pid:4200] [INFO] [READY] 内核就绪 http://127.0.0.1:3001\n';
  assert.throws(
    () => assertDesktopKernelStopLog(noStopLog, { appPid: 4200, kernelPids: [4201] }),
    /未找到 \[STOP\] 记录/,
  );

  // Forced kill (how=killed)
  const killedLog = [
    '[2026-12-20T10:00:12.000Z] [pid:4200] [WARN] [STOP] 内核已停止（killed，10002 ms，code=null, signal=SIGKILL）',
    '{"pid":4201}',
  ].join('\n');
  assert.throws(
    () => assertDesktopKernelStopLog(killedLog, { appPid: 4200, kernelPids: [4201] }),
    /超时被强杀/,
  );

  // Fallback SIGTERM (not clean stdin-EOF self-exit)
  const sigtermLog = [
    '[2026-12-20T10:00:09.000Z] [pid:4200] [INFO] [STOP] 内核已停止（sigterm，8120 ms，code=0, signal=null）',
    '{"pid":4201}',
  ].join('\n');
  assert.throws(
    () => assertDesktopKernelStopLog(sigtermLog, { appPid: 4200, kernelPids: [4201] }),
    /未在关闭 stdin 后自行退出/,
  );

  // Non-zero exit code
  const nonZeroLog = [
    '[2026-12-20T10:00:02.000Z] [pid:4200] [INFO] [STOP] 内核已停止（exited，50 ms，code=1, signal=null）',
    '{"pid":4201}',
  ].join('\n');
  assert.throws(
    () => assertDesktopKernelStopLog(nonZeroLog, { appPid: 4200, kernelPids: [4201] }),
    /退出码异常/,
  );

  // Mismatched appPid or kernelPid
  assert.throws(
    () => assertDesktopKernelStopLog(validLog, { appPid: 9999, kernelPids: [4201] }),
    /不属于本次主进程/,
  );
  assert.throws(
    () => assertDesktopKernelStopLog(validLog, { appPid: 4200, kernelPids: [9999] }),
    /内核 PID 不匹配/,
  );
});

test('assertKernelShutdownLog: 校验 kernel.log 的正常收尾记录并拒绝缺失/Fatal/PID 不匹配', () => {
  const validKernelLog = [
    JSON.stringify({ time: '2026-12-20T10:00:00.000Z', level: 'INFO', pid: 4201, component: 'KERNEL', message: '内核已启动', fields: { port: 3001 } }),
    JSON.stringify({ time: '2026-12-20T10:00:02.100Z', level: 'INFO', pid: 4201, component: 'KERNEL', message: '内核正在退出', fields: { reason: 'StdinClosed' } }),
  ].join('\n');

  const ok = assertKernelShutdownLog(validKernelLog, { kernelPids: [4201] });
  assert.equal(ok.reason, 'StdinClosed');
  assert.equal(ok.pid, 4201);
  assert.equal(ok.summary, 'reason=StdinClosed pid=4201');

  // Missing shutdown entry
  const noShutdownLog = JSON.stringify({
    time: '2026-12-20T10:00:00.000Z',
    level: 'INFO',
    pid: 4201,
    component: 'KERNEL',
    message: '内核已启动',
    fields: { port: 3001 },
  });
  assert.throws(
    () => assertKernelShutdownLog(noShutdownLog, { kernelPids: [4201] }),
    /未找到内核正常收尾记录/,
  );

  // Fatal panic entry
  const fatalLog = [
    JSON.stringify({ time: '2026-12-20T10:00:01.000Z', level: 'ERROR', pid: 4201, component: 'KERNEL', message: '内核内部错误，正在退出', fields: { panic: 'boom' } }),
    JSON.stringify({ time: '2026-12-20T10:00:01.001Z', level: 'INFO', pid: 4201, component: 'KERNEL', message: '内核正在退出', fields: { reason: 'Fatal' } }),
  ].join('\n');
  assert.throws(
    () => assertKernelShutdownLog(fatalLog, { kernelPids: [4201] }),
    /致命错误退出记录/,
  );

  // Unexpected reason (Signal instead of StdinClosed)
  const signalLog = JSON.stringify({
    time: '2026-12-20T10:00:02.100Z',
    level: 'INFO',
    pid: 4201,
    component: 'KERNEL',
    message: '内核正在退出',
    fields: { reason: 'Signal' },
  });
  assert.throws(
    () => assertKernelShutdownLog(signalLog, { kernelPids: [4201] }),
    /原因异常/,
  );

  // Mismatched PID
  assert.throws(
    () => assertKernelShutdownLog(validKernelLog, { kernelPids: [9999] }),
    /不属于本次内核进程/,
  );
});

function buildFakeAppHarness(root, { fakeKernelPid, stopBehavior = 'clean' }) {
  const quitFlagFile = path.join(root, 'quit.flag');
  const appPidFile = path.join(root, 'app.pid');
  const fakeAppScript = `
    const fs = require('node:fs');
    const path = require('node:path');
    fs.writeFileSync(${JSON.stringify(appPidFile)}, String(process.pid), 'utf8');
    const home = process.env.HOME || process.env.USERPROFILE;
    const dataDir = path.join(home, '.agenthub');
    const logsDir = path.join(dataDir, 'logs');
    fs.mkdirSync(logsDir, { recursive: true });
    fs.writeFileSync(path.join(dataDir, 'history.db'), 'sqlite-placeholder');
    fs.writeFileSync(path.join(logsDir, 'desktop-main.log'), '[2026-12-20T10:00:00.000Z] [pid:' + process.pid + '] [INFO] [BOOT] ok\\n');
    fs.writeFileSync(path.join(logsDir, 'desktop-kernel.log'), '[2026-12-20T10:00:00.000Z] [pid:' + process.pid + '] [INFO] [READY] 内核就绪 http://127.0.0.1:3001\\n');
    fs.writeFileSync(path.join(logsDir, 'kernel.log'), JSON.stringify({ time: '2026-12-20T10:00:00.000Z', level: 'INFO', pid: ${fakeKernelPid}, component: 'KERNEL', message: '内核已启动', fields: { port: 3001 } }) + '\\n');
    const userDataArg = process.argv.find((a) => a.startsWith('--user-data-dir='));
    const userDataDir = userDataArg.slice('--user-data-dir='.length);
    fs.writeFileSync(path.join(userDataDir, 'DevToolsActivePort'), '45678\\n/devtools/browser/fake-guid\\n');
    setInterval(() => {
      if (fs.existsSync(${JSON.stringify(quitFlagFile)})) {
        const mode = ${JSON.stringify(stopBehavior)};
        if (mode === 'clean') {
          fs.appendFileSync(
            path.join(logsDir, 'desktop-kernel.log'),
            '[2026-12-20T10:00:01.000Z] [pid:' + process.pid + '] [INFO] [STOP] 内核已停止（exited，25 ms，code=0, signal=null）\\n' +
            JSON.stringify({ pid: ${fakeKernelPid} }) + '\\n',
          );
          fs.appendFileSync(
            path.join(logsDir, 'kernel.log'),
            JSON.stringify({ time: '2026-12-20T10:00:00.990Z', level: 'INFO', pid: ${fakeKernelPid}, component: 'KERNEL', message: '内核正在退出', fields: { reason: 'StdinClosed' } }) + '\\n',
          );
        } else if (mode === 'killed-stop') {
          fs.appendFileSync(
            path.join(logsDir, 'desktop-kernel.log'),
            '[2026-12-20T10:00:11.000Z] [pid:' + process.pid + '] [WARN] [STOP] 内核已停止（killed，10001 ms，code=null, signal=SIGKILL）\\n' +
            JSON.stringify({ pid: ${fakeKernelPid} }) + '\\n',
          );
          fs.appendFileSync(
            path.join(logsDir, 'kernel.log'),
            JSON.stringify({ time: '2026-12-20T10:00:00.990Z', level: 'INFO', pid: ${fakeKernelPid}, component: 'KERNEL', message: '内核正在退出', fields: { reason: 'StdinClosed' } }) + '\\n',
          );
        } else if (mode === 'missing-kernel-shutdown') {
          fs.appendFileSync(
            path.join(logsDir, 'desktop-kernel.log'),
            '[2026-12-20T10:00:01.000Z] [pid:' + process.pid + '] [INFO] [STOP] 内核已停止（exited，25 ms，code=0, signal=null）\\n' +
            JSON.stringify({ pid: ${fakeKernelPid} }) + '\\n',
          );
        }
        // mode === 'missing-stop': exit 0 without writing [STOP] (simulates bypassing before-quit)
        process.exit(0);
      }
    }, 30);
  `;

  return {
    quitFlagFile,
    appPidFile,
    spawnPlan: ({ args, env }) => ({
      command: process.execPath,
      args: ['-e', fakeAppScript, '--', ...args],
      env,
      cwd: root,
    }),
    listProcesses: () => {
      const fakeChildPid = Number(fs.readFileSync(appPidFile, 'utf8').trim());
      return [
        { pid: fakeChildPid, ppid: process.pid, name: 'node', executablePath: process.execPath },
        {
          pid: fakeKernelPid,
          ppid: fakeChildPid,
          name: process.platform === 'win32' ? 'agentflagship-kernel.exe' : 'agentflagship-kernel',
          executablePath: path.join(root, 'resources', 'kernel', process.platform === 'win32' ? 'agentflagship-kernel.exe' : 'agentflagship-kernel'),
        },
      ];
    },
  };
}

function createMockCdp(onCloseTarget) {
  return () => ({
    async open() {},
    async send(method, params) {
      if (method === 'Page.getNavigationHistory') return { currentIndex: 0, entries: [{ url: 'http://127.0.0.1:3001/' }] };
      if (method === 'Target.getTargets') {
        return { targetInfos: [{ targetId: 't-1', type: 'page', url: 'http://127.0.0.1:3001/' }] };
      }
      if (method === 'Target.attachToTarget') {
        return { sessionId: 's-1' };
      }
      if (method === 'Runtime.enable') return {};
      if (method === 'Runtime.evaluate') {
        if (String(params.expression).includes('hasAppShell')) {
          return { result: { value: { hasAppShell: true, bridgeReady: true, rootText: '' } } };
        }
        return {
          result: {
            value: {
              kernelStatus: 'connected',
              hasCenterColumn: true,
              hasComposer: true,
              alertText: null,
            },
          },
        };
      }
      if (method === 'Target.closeTarget') {
        onCloseTarget?.(params);
        return { success: true };
      }
      return {};
    },
    close() {},
  });
}

test('verifyPackagedApp: 模拟完整冒烟链路（DevTools -> 断言 a-e -> Target.closeTarget -> 正常退出日志断言）', async () => {
  const root = makeTempDir('af-app-happy-');
  const logDir = path.join(root, 'logs');
  const fakeKernelPid = 99999999;
  const harness = buildFakeAppHarness(root, { fakeKernelPid, stopBehavior: 'clean' });
  const closedTargets = [];

  try {
    const result = await verifyPackagedApp('/app', {
      platform: 'linux',
      totalTimeoutMs: 10_000,
      logDir,
      spawnPlan: harness.spawnPlan,
      listProcesses: () => {
        const fakeChildPid = Number(fs.readFileSync(harness.appPidFile, 'utf8').trim());
        return [
          { pid: fakeChildPid, ppid: process.pid, name: 'node', executablePath: process.execPath },
          { pid: fakeKernelPid, ppid: fakeChildPid, name: 'agentflagship-kernel', executablePath: '/app/resources/kernel/agentflagship-kernel' },
        ];
      },
      createCdp: createMockCdp((params) => {
        closedTargets.push(params.targetId);
        fs.writeFileSync(harness.quitFlagFile, '1');
      }),
    });

    assert.equal(result.exitCode, 0);
    assert.equal(result.pageUrl, 'http://127.0.0.1:3001/');
    assert.equal(result.kernelPort, 3001);
    assert.deepEqual(result.kernelPids, [fakeKernelPid]);
    assert.equal(result.shutdownMethod, 'cdp-close-target');
    assert.deepEqual(closedTargets, ['t-1']);
    assert.equal(result.stopRecord, 'self-exit (exited) code=0 signal=null in 25 ms');
    assert.equal(result.kernelShutdown, `reason=StdinClosed pid=${fakeKernelPid}`);

    const summary = JSON.parse(fs.readFileSync(path.join(logDir, 'smoke-summary.json'), 'utf8'));
    assert.equal(summary.ok, true);
    assert.equal(summary.step, 'done');
    assert.equal(summary.shutdownMethod, 'cdp-close-target');
    assert.equal(summary.stopRecord, result.stopRecord);
    assert.equal(summary.kernelShutdown, result.kernelShutdown);
    assert.ok(fs.existsSync(path.join(logDir, 'kernel.log')));
    assert.ok(fs.existsSync(path.join(logDir, 'desktop-main.log')));
    assert.ok(fs.existsSync(path.join(logDir, 'desktop-kernel.log')));
  } finally {
    await cleanupDir(root);
  }
});

test('verifyPackagedApp: macOS 路径通过 SIGTERM 触发退出并校验正常退出日志', async () => {
  const root = makeTempDir('af-app-mac-');
  const logDir = path.join(root, 'logs');
  const fakeKernelPid = 99999998;
  const harness = buildFakeAppHarness(root, { fakeKernelPid, stopBehavior: 'clean' });
  const signals = [];

  try {
    const result = await verifyPackagedApp('/app', {
      platform: 'darwin',
      totalTimeoutMs: 10_000,
      logDir,
      spawnPlan: harness.spawnPlan,
      listProcesses: () => {
        const fakeChildPid = Number(fs.readFileSync(harness.appPidFile, 'utf8').trim());
        return [
          { pid: fakeChildPid, ppid: process.pid, name: 'node', executablePath: process.execPath },
          { pid: fakeKernelPid, ppid: fakeChildPid, name: 'agentflagship-kernel', executablePath: '/app/Contents/Resources/kernel/agentflagship-kernel' },
        ];
      },
      sendSignal: (pid, signal) => {
        signals.push({ pid, signal });
        fs.writeFileSync(harness.quitFlagFile, '1');
      },
      createCdp: createMockCdp(() => {
        throw new Error('macOS 不应调用 Target.closeTarget');
      }),
    });

    assert.equal(result.exitCode, 0);
    assert.equal(result.shutdownMethod, 'sigterm');
    assert.equal(signals.length, 1);
    assert.equal(signals[0].signal, 'SIGTERM');
    assert.equal(result.stopRecord, 'self-exit (exited) code=0 signal=null in 25 ms');
    assert.equal(result.kernelShutdown, `reason=StdinClosed pid=${fakeKernelPid}`);
  } finally {
    await cleanupDir(root);
  }
});

test('verifyPackagedApp: 退出痕迹缺失或内核被强杀时在 assert-shutdown-logs 明确失败', async () => {
  const cases = [
    { name: 'missing-stop', pattern: /assert-shutdown-logs.*未找到 \[STOP\] 记录/ },
    { name: 'killed-stop', pattern: /assert-shutdown-logs.*超时被强杀/ },
    { name: 'missing-kernel-shutdown', pattern: /assert-shutdown-logs.*未找到内核正常收尾记录/ },
  ];

  for (const tc of cases) {
    const root = makeTempDir(`af-app-${tc.name}-`);
    const fakeKernelPid = 99999997;
    const harness = buildFakeAppHarness(root, { fakeKernelPid, stopBehavior: tc.name });
    try {
      await assert.rejects(
        () =>
          verifyPackagedApp(root, {
            totalTimeoutMs: 10_000,
            spawnPlan: harness.spawnPlan,
            listProcesses: harness.listProcesses,
            // The platform is left to the host on purpose (the harness names the fake
            // kernel after it), so on macOS the shutdown goes through SIGTERM instead of
            // Target.closeTarget. Route that path to the same quit flag: a real signal
            // would kill the fake app before the shutdown-log assertions are reached.
            sendSignal: () => {
              fs.writeFileSync(harness.quitFlagFile, '1');
            },
            createCdp: createMockCdp(() => {
              fs.writeFileSync(harness.quitFlagFile, '1');
            }),
          }),
        tc.pattern,
        `场景 ${tc.name} 应明确失败`,
      );
    } finally {
      await cleanupDir(root);
    }
  }
});

// A real child that never answers, stopped by the limit it was given.
const neverAnswers = (_command, _args, options) => execFileSync(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], options);

test('listSystemProcesses: 读不成就抛出并说明原因，绝不返回空表', () => {
  const asked = [];
  const answer = (text) => (command, _args, options) => {
    asked.push([command, options.timeout]);
    return text;
  };
  const one = { ProcessId: 7, ParentProcessId: 1, Name: 'a.exe', ExecutablePath: 'C:\\x\\a.exe' };
  const entry = { pid: 7, ppid: 1, name: 'a.exe', executablePath: 'C:\\x\\a.exe', command: 'C:\\x\\a.exe' };
  assert.deepEqual(listSystemProcesses('win32', { exec: answer(JSON.stringify([one, { ...one, ProcessId: 8 }])) }), [entry, { ...entry, pid: 8 }]);
  assert.deepEqual(listSystemProcesses('win32', { exec: answer(JSON.stringify(one)), timeoutMs: 1234 }), [entry]);
  assert.deepEqual(listSystemProcesses('darwin', { exec: answer('    7     1 /x/a b\n') }), [{ pid: 7, ppid: 1, name: 'a b', executablePath: '/x/a b', command: '/x/a b' }]);
  assert.deepEqual(asked, [['powershell', 60_000], ['powershell', 1234], ['ps', 5_000]]);

  const node = (script) => (_command, _args, options) => execFileSync(process.execPath, ['-e', script], options);
  for (const [platform, exec, reason] of [
    ['win32', neverAnswers, /^powershell 在 200 ms 内没有回答$/],
    ['win32', (_command, args, options) => execFileSync('af-no-such-command', args, options), /^powershell 没有运行成（ENOENT）$/],
    ['win32', node('console.error("access denied"); process.exit(3)'), /^powershell 运行失败（code=3, signal=null）: access denied$/],
    ['win32', answer('\r\n'), /^powershell 的输出为空$/],
    ['win32', answer('ProcessId Name'), /^powershell 的输出不是 JSON: "ProcessId Name"$/],
    ['win32', answer('[{"Name":"x"}]'), /^powershell 的输出里认不出任何进程: /],
    ['darwin', neverAnswers, /^ps 在 200 ms 内没有回答$/],
    ['darwin', answer('PID PPID'), /^ps 的输出里认不出任何进程: "PID PPID"$/],
    ['aix', answer(''), /^不会读 aix 的进程列表$/],
  ]) {
    // Only the child that never answers is given a short limit.
    assert.throws(() => listSystemProcesses(platform, { exec, timeoutMs: exec === neverAnswers ? 200 : undefined }), { message: reason });
  }
});

test('listSystemProcesses: Linux 从 /proc 读出每个进程；读不成或一个也认不出时抛出', () => {
  const kernel = '/opt/Agent Flagship/resources/kernel/agentflagship-kernel';
  const gone = (file) => { throw Object.assign(new Error(`ENOENT: ${file}`), { code: 'ENOENT' }); };
  const procOf = (files) => {
    const read = (file) => files[file] ?? gone(file);
    return { readdirSync: (dir) => { assert.equal(dir, '/proc'); return ['1', '20', '21', '22', '23', 'self', 'meminfo']; }, readFileSync: read, readlinkSync: read };
  };
  const list = listSystemProcesses('linux', { proc: procOf({
    '/proc/1/status': 'Name:\tsystemd\nPid:\t1\nPPid:\t0\n', // Somebody else's: exe and cmdline are refused.
    '/proc/20/status': 'Name:\tMainThread\nPid:\t20\nPPid:\t1\n',
    '/proc/20/exe': '/opt/node/bin/node',
    '/proc/20/cmdline': 'node\0a.mjs\0',
    '/proc/21/status': 'Name:\tagentflagship-k\nPid:\t21\nPPid:\t20\n',
    '/proc/21/exe': kernel,
    '/proc/21/cmdline': `${kernel}\0--port=0\0`,
    '/proc/22/status': 'Name:\tno-parent-line\n',
    // 23 ended while the list was read.
  }) });
  assert.deepEqual(list, [
    { pid: 1, ppid: 0, name: 'systemd', executablePath: '', command: '' },
    { pid: 20, ppid: 1, name: 'MainThread', executablePath: '/opt/node/bin/node', command: 'node a.mjs' },
    { pid: 21, ppid: 20, name: 'agentflagship-k', executablePath: kernel, command: `${kernel} --port=0` },
  ]);
  assert.deepEqual(findDescendantProcesses(20, list).filter((proc) => isKernelProcessEntry(proc, 'linux')).map((proc) => proc.pid), [21]);
  assert.throws(() => listSystemProcesses('linux', { proc: { readdirSync: gone } }), { message: 'ENOENT: /proc' });
  assert.throws(() => listSystemProcesses('linux', { proc: procOf({}) }), { message: '/proc 里认不出任何进程' });
});

test('listSystemProcesses: 在 CI 的每个平台上真读一次，列表里有本进程和它的父进程', () => {
  // Whether the command and its output are right, not how fast the machine starts it: the limit only ends a hang.
  const self = listSystemProcesses(process.platform, { timeoutMs: 120_000 }).find((proc) => proc.pid === process.pid);
  assert.equal(self?.ppid, process.ppid);
  // The file, by which the kernel is recognised too: /proc/<pid>/exe, ExecutablePath, and the command of
  // `ps`. Not the name: on Linux that is the main thread's, and node 24 calls it MainThread.
  assert.equal(path.basename(self.executablePath).toLowerCase(), path.basename(process.execPath).toLowerCase());
});

test('killProcessTree: 读不到进程列表时仍结束根进程，不抛出，并说明后代可能还在', async (t) => {
  const said = t.mock.method(console, 'error', () => {});
  const child = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], { stdio: 'ignore' });
  const exited = new Promise((resolve) => { child.once('exit', resolve); });
  try {
    killProcessTree(child.pid, { platform: 'linux', listProcesses: () => { throw new Error('ps 的输出为空'); } });
  } finally {
    child.kill('SIGKILL');
  }
  await exited;
  assert.equal(said.mock.callCount(), 1);
  assert.match(said.mock.calls[0].arguments[0], new RegExp(`只结束 PID=${child.pid}，它的后代进程可能还在: ps 的输出为空`));
});

/**
 * Runs the whole check against a fake app whose page answers through `answer(method, params, timeoutMs, next)`;
 * `next` gives the answer of a page that is fine. `listFrom` makes the process reader from the harness's own. Returns the result or error, and what the summary says.
 */
async function runWithPage(answer, { listFrom = (processes) => processes, packageDir, ...options } = {}) {
  const root = makeTempDir('af-app-page-');
  const logDir = path.join(root, 'logs');
  const harness = buildFakeAppHarness(root, { fakeKernelPid: 99999995, stopBehavior: 'clean' });
  const quit = () => fs.writeFileSync(harness.quitFlagFile, '1');
  try {
    const outcome = await verifyPackagedApp(packageDir ?? root, {
      totalTimeoutMs: 10_000,
      logDir,
      spawnPlan: (plan) => {
        const launch = harness.spawnPlan(plan);
        return { ...launch, args: [launch.args[0], `console.error('fake app line');${launch.args[1]}`, ...launch.args.slice(2)] };
      },
      listProcesses: listFrom(harness.listProcesses),
      sendSignal: quit,
      createCdp: () => {
        const cdp = createMockCdp(quit)();
        const fine = cdp.send;
        cdp.send = async (method, params, sessionId, timeoutMs) => {
          if (/^(Page|Runtime)\./.test(method)) assert.equal(sessionId, 's-1', method);
          return answer(method, params, timeoutMs, () => fine(method, params));
        };
        return cdp;
      },
      ...options,
    }).then((result) => ({ result }), (error) => ({ error }));
    return { ...outcome, summary: JSON.parse(fs.readFileSync(path.join(logDir, 'smoke-summary.json'), 'utf8')) };
  } finally {
    await cleanupDir(root);
  }
}
const pageIsFine = (_method, _params, _timeoutMs, next) => next();

test('verifyPackagedApp: 进程列表查不成时失败并说出原因；查成了而没有内核时才说未找到', async () => {
  const row = (proc, name, file = null) => ({ ProcessId: proc.pid, ParentProcessId: proc.ppid, Name: name, ExecutablePath: file });
  // The app, one more child of it, a kernel of somebody else and, when asked for, the app's own kernel.
  const table = (own) => ([app, kernel]) => JSON.stringify([
    row(app, 'AgentFlagship.exe'),
    row({ pid: 99999993, ppid: app.pid }, 'AgentFlagship.exe'),
    row({ pid: 99999992, ppid: 99999991 }, 'agentflagship-kernel.exe'),
    ...(own ? [row(kernel, 'agentflagship-kernel.exe', 'C:\\app\\resources\\kernel\\agentflagship-kernel.exe')] : []),
  ]);
  for (const [name, print, expected] of [
    ['永远不答', null, /读不到进程列表，无法判断内核子进程是否在运行: powershell 在 300 ms 内没有回答/],
    ['输出为空', () => '', /读不到进程列表，无法判断内核子进程是否在运行: powershell 的输出为空/],
    ['输出不是 JSON', () => 'Access denied', /读不到进程列表，无法判断内核子进程是否在运行: powershell 的输出不是 JSON: "Access denied"/],
    ['没有内核进程', table(false), /未找到 Rust 内核子进程（后代进程: 99999993:AgentFlagship\.exe）/],
    ['有内核进程', table(true), null],
  ]) {
    let reads = 0;
    const { result, error, summary } = await runWithPage(pageIsFine, {
      platform: 'win32',
      packageDir: 'C:\\app',
      processListTimeoutMs: 300,
      listFrom: (processes) => (platform, limits) => listSystemProcesses(platform, {
        ...limits,
        exec: (...call) => {
          reads += 1;
          return print ? print(processes()) : neverAnswers(...call);
        },
      }),
    });
    assert.equal(reads, 1, name);
    if (!expected) {
      assert.equal(error, undefined, name);
      assert.deepEqual(result.kernelPids, [99999995]);
      continue;
    }
    assert.match(error?.message ?? '通过了', expected, name);
    assert.equal(summary.step, 'assert-kernel-child-running', name);
    assert.match(summary.error, expected, name);
    assert.equal(summary.error.includes('未找到'), name === '没有内核进程', name);
  }
});

test('verifyPackagedApp: 读进程列表的时限不超过剩余总时限；空闲后读不到列表时内存记为没有值并写明原因', async () => {
  const given = [];
  const { result, error } = await runWithPage(pageIsFine, {
    platform: 'win32',
    packageDir: 'C:\\app',
    idleMs: 50,
    listFrom: (processes) => (_platform, { timeoutMs }) => {
      given.push(timeoutMs);
      if (given.length === 2) throw new Error('powershell 的输出为空');
      return processes().map((proc) => (proc.pid === 99999995 ? { ...proc, name: 'agentflagship-kernel.exe', executablePath: 'C:\\app\\resources\\kernel\\agentflagship-kernel.exe' } : proc));
    },
    readMemory: () => assert.fail('没有进程列表就不该去读内存'),
  });
  assert.equal(error, undefined);
  assert.equal(given.length, 2);
  assert.ok(given.every((ms) => Number.isInteger(ms) && ms > 0 && ms <= 10_050), String(given));
  assert.equal(result.memory, null);
  assert.equal(measurementLines(result)[2], '  - idle memory:    n/a in n/a, kernel n/a, after 50 ms idle (powershell 的输出为空)');
});

/** A `realpath` that knows these places and what lies below them, and refuses every other path. */
const realpathOf = (places, sep) => (file) => {
  const from = Object.keys(places).find((place) => file === place || file.startsWith(place + sep));
  if (!from) throw Object.assign(new Error(`ENOENT: ${file}`), { code: 'ENOENT' });
  return places[from] + file.slice(from.length);
};
const notThere = realpathOf({}, '/');

test('locateKernel: 三平台的路径形状——包内、包外同名、大小写、短名、链接、(deleted)、前缀相同的邻居、没有路径', () => {
  const mac = '/Users/dev/release/mac-arm64/AgentFlagship.app';
  const inMac = 'Contents/Resources/kernel/agentflagship-kernel';
  const winKernel = 'resources\\kernel\\agentflagship-kernel.exe';
  const shortNames = realpathOf({ 'C:\\PROGRA~1': 'C:\\Program Files', 'C:\\Program Files': 'C:\\Program Files' }, '\\');
  const linked = realpathOf({ '/srv/current': '/srv/builds/7', '/srv/builds': '/srv/builds', '/opt/app/resources/kernel': '/opt/old', '/opt': '/opt' }, '/');
  const macLinks = realpathOf({ '/var': '/private/var', '/private/var': '/private/var' }, '/');
  for (const [name, platform, packageDir, executablePath, place, realpath = notThere] of [
    ['包内', 'win32', 'C:\\app', `C:\\app\\${winKernel}`, 'inside'],
    ['包外同名', 'win32', 'C:\\app', 'D:\\src\\target\\release\\agentflagship-kernel.exe', 'outside'],
    ['前缀相同的邻居', 'win32', 'C:\\app', 'C:\\app2\\kernel.exe', 'outside'],
    ['大小写不同', 'win32', 'C:\\App', `c:\\aPP\\${winKernel.toUpperCase()}`, 'inside'],
    ['目录带尾分隔符', 'win32', 'C:\\app\\', `C:\\app\\${winKernel}`, 'inside'],
    ['斜杠方向不同', 'win32', 'C:/app', `C:\\app\\${winKernel}`, 'inside'],
    ['包就是盘根', 'win32', 'X:\\', `X:\\${winKernel}`, 'inside'],
    ['包目录是短名', 'win32', 'C:\\PROGRA~1\\app', `C:\\Program Files\\app\\${winKernel}`, 'inside', shortNames],
    ['内核路径是短名', 'win32', 'C:\\Program Files\\app', `C:\\PROGRA~1\\app\\${winKernel}`, 'inside', shortNames],
    ['带 \\\\?\\ 前缀', 'win32', 'C:\\app', `\\\\?\\C:\\app\\${winKernel}`, 'inside'],
    ['带 \\\\?\\UNC\\ 前缀', 'win32', '\\\\nas\\builds\\app', `\\\\?\\UNC\\nas\\builds\\app\\${winKernel}`, 'inside'],
    ['没有路径', 'win32', 'C:\\app', '', 'unknown'],

    ['包内', 'darwin', mac, `${mac}/${inMac}`, 'inside'],
    ['包外同名', 'darwin', mac, '/usr/local/bin/agentflagship-kernel', 'outside'],
    ['.app 旁边的', 'darwin', mac, '/Users/dev/release/mac-arm64/agentflagship-kernel', 'outside'],
    ['前缀相同的邻居', 'darwin', mac, `${mac}.old/${inMac}`, 'outside'],
    ['包在 /var，内核报 /private/var', 'darwin', '/var/t/A.app', `/private/var/t/A.app/${inMac}`, 'inside', macLinks],
    ['包在 /private/var，内核报 /var', 'darwin', '/private/var/t/A.app', `/var/t/A.app/${inMac}`, 'inside', macLinks],
    ['只有命令名，不是路径', 'darwin', mac, 'agentflagship-kernel', 'unknown'],

    ['包内', 'linux', '/opt/app', '/opt/app/resources/kernel/agentflagship-kernel', 'inside'],
    ['包外同名', 'linux', '/opt/app', '/usr/bin/agentflagship-kernel', 'outside'],
    ['前缀相同的邻居', 'linux', '/opt/app', '/opt/app2/agentflagship-kernel', 'outside'],
    ['包路径只出现在中间', 'linux', '/opt/app', '/mnt/opt/app/agentflagship-kernel', 'outside'],
    ['大小写不同就是另一个目录', 'linux', '/opt/app', '/opt/App/resources/kernel/agentflagship-kernel', 'outside'],
    ['运行中被删', 'linux', '/opt/app', '/opt/app/resources/kernel/agentflagship-kernel (deleted)', 'inside'],
    ['包外的运行中被删', 'linux', '/opt/app', '/opt/old/agentflagship-kernel (deleted)', 'outside'],
    ['包目录是链接', 'linux', '/srv/current', '/srv/builds/7/resources/kernel/agentflagship-kernel', 'inside', linked],
    ['包内的链接指到包外', 'linux', '/opt/app', '/opt/app/resources/kernel/agentflagship-kernel', 'outside', linked],
    ['AppImage 挂载目录', 'linux', '/tmp/.mount_AgentFxYz12', '/tmp/.mount_AgentFxYz12/resources/kernel/agentflagship-kernel', 'inside'],
    ['另一个 AppImage 挂载目录', 'linux', '/tmp/.mount_AgentFxYz12', '/tmp/.mount_AgentFQrs34/resources/kernel/agentflagship-kernel', 'outside'],
    ['读不到 exe', 'linux', '/opt/app', undefined, 'unknown'],
  ]) {
    const found = locateKernel({ pid: 7, executablePath }, { packageDir, platform, realpath });
    assert.equal(found.place, place, `${platform} ${name}: ${JSON.stringify(found)}`);
    assert.equal(found.pid, 7);
  }

  assert.equal(plainExecutablePath('\\\\?\\Volume{1}\\a.exe', 'win32'), '\\\\?\\Volume{1}\\a.exe');
  assert.equal(plainExecutablePath('/a/b (deleted)', 'linux'), '/a/b');
  assert.equal(plainExecutablePath('/a/b (deleted)', 'darwin'), '/a/b (deleted)');
  // The file is gone, its folder is not: what is left still decides where it was.
  assert.equal(realLocation('/srv/current/gone/kernel', 'linux', (file) => (file === '/srv/current' ? '/srv/builds/7' : notThere(file))), '/srv/builds/7/gone/kernel');
  assert.equal(isBelow('/opt/app', '/opt/app', 'linux'), false);
});

test('realLocation: 不另给就用系统自己的 realpath，它才会展开 Windows 的 8.3 短名', (t) => {
  // The other one, fs.realpathSync, leaves RUNNER~1 as it is. Not every machine has a short name to try.
  const native = t.mock.method(fs.realpathSync, 'native', realpathOf({ 'C:\\Users\\RUNNER~1': 'C:\\Users\\runneradmin' }, '\\'));
  assert.equal(realLocation('C:\\Users\\RUNNER~1\\app', 'win32'), 'C:\\Users\\runneradmin\\app');
  assert.equal(native.mock.callCount(), 1);
});

test('kernelFileLine、outsideMessage、unknownMessage: 包内的写明在包内，包外的写出两边的实际位置，没拿到路径的写明原因', () => {
  const find = (executablePath, realpath = notThere) => locateKernel({ pid: 7, executablePath }, { packageDir: '/opt/app', platform: 'linux', realpath });
  const inside = find('/opt/app/k');
  assert.equal(kernelFileLine(inside), '  - kernel file:    /opt/app/k (PID=7，在被测的包内)');
  assert.equal(outsideMessage([inside, find('')], '/opt/app'), null);
  assert.equal(outsideMessage([inside, find('/usr/bin/k')], '/opt/app'), '桌面端起的内核不在被测的包里：/usr/bin/k（包在 /opt/app）');
  const moved = find('/opt/app/k', realpathOf({ '/opt/app/k': '/old/k', '/opt/app': '/data/app' }, '/'));
  assert.equal(outsideMessage([moved], '/opt/app'), '桌面端起的内核不在被测的包里：/opt/app/k，实际位置 /old/k（包在 /opt/app，实际位置 /data/app）');

  assert.equal(unknownMessage([inside, moved], '/opt/app', 'linux'), null);
  for (const [platform, entry, why] of [
    ['linux', { pathError: 'EACCES' }, '没有权限读 /proc/7/exe（EACCES）'],
    ['linux', { pathError: 'EIO' }, '读 /proc/7/exe 出错（EIO）'],
    ['linux', {}, '/proc/7/exe 不存在，进程已退出'],
    ['win32', { executablePath: '' }, 'Win32_Process 的 ExecutablePath 为空：没有权限读取，或进程已退出'],
    ['darwin', { executablePath: 'k' }, '系统给出的 "k" 不是完整路径，解析不了'],
  ]) {
    const kernel = locateKernel({ pid: 7, ...entry }, { packageDir: '/opt/app', platform, realpath: notThere });
    assert.equal(unknownMessage([inside, kernel], '/opt/app', platform), `没拿到内核的可执行文件路径，没法核对它是否在被测的包里：PID=7（${platform}）${why}（包在 /opt/app）`);
  }
  // Why the path could not be read comes from the reader itself.
  for (const [code, why] of [
    ['EACCES', '没有权限读 /proc/7/exe（EACCES）'],
    ['EIO', '读 /proc/7/exe 出错（EIO）'],
    ['ENOENT', '/proc/7/exe 不存在，进程已退出'],
    ['ESRCH', '/proc/7/exe 不存在，进程已退出'],
  ]) {
    const refused = (file) => { throw Object.assign(new Error(file), { code }); };
    const [entry] = listSystemProcesses('linux', { proc: { readdirSync: () => ['7'], readFileSync: (file) => (file.endsWith('/status') ? 'Name:\tk\nPPid:\t1\n' : 'k\0'), readlinkSync: refused } });
    assert.equal(locateKernel(entry, { packageDir: '/opt/app', platform: 'linux', realpath: notThere }).why, why);
  }
});

test('listSystemProcesses: 路径里的中文、空格和其他字母原样读回，包内包外都认对', () => {
  // The commands write such letters only when told to. These stand-ins garble them otherwise, as the real
  // ones do, whatever the code page or locale of this machine is.
  const garbled = (text) => text.replace(/\P{ASCII}/gu, '?');
  const windows = (_command, args) => {
    const text = JSON.stringify(files.win32.map((file, i) => ({ ProcessId: 7 + i, ParentProcessId: 1, Name: 'agentflagship-kernel.exe', ExecutablePath: file })));
    return /^\[Console\]::OutputEncoding = New-Object System\.Text\.UTF8Encoding \$false; /.test(args.at(-1)) ? text : garbled(text);
  };
  const mac = (_command, _args, options) => {
    const text = files.darwin.map((file, i) => `  ${7 + i}     1 ${file}\n`).join('');
    // All of it: PATH too, which Windows may spell Path.
    const inherited = Object.keys(process.env).every((key) => key === 'LC_ALL' || options.env[key] === process.env[key]);
    return options.env.LC_ALL === 'en_US.UTF-8' && inherited ? text : garbled(text);
  };
  const files = {
    win32: ['C:\\用户\\测试 目录 é\\app\\resources\\kernel\\agentflagship-kernel.exe', 'C:\\用户\\测试 目录 è\\app\\agentflagship-kernel.exe'],
    darwin: ['/Users/用户/测试 目录 é/A.app/Contents/Resources/kernel/agentflagship-kernel', '/Users/用户/测试 目录 è/A.app/agentflagship-kernel'],
  };
  for (const [platform, exec, packageDir] of [['win32', windows, 'C:\\用户\\测试 目录 é\\app'], ['darwin', mac, '/Users/用户/测试 目录 é/A.app']]) {
    const list = listSystemProcesses(platform, { exec });
    assert.deepEqual(list.map((proc) => proc.executablePath), files[platform]);
    assert.ok(list.every((proc) => isKernelProcessEntry(proc, platform)));
    assert.deepEqual(list.map((proc) => locateKernel(proc, { packageDir, platform, realpath: notThere }).place), ['inside', 'outside']);
  }
});

/** A copy of node under another name and in another place, running. Resolves once it says so itself: a program that the
 *  system started but could not load (`spawn` comes all the same) is refused with the reason. */
async function startStandIn(file, script = 'setInterval(() => {}, 1000)') {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.copyFileSync(process.execPath, file, fs.constants.COPYFILE_FICLONE);
  // The node of Homebrew is a small program that looks for libnode beside itself: tell the copy where that is.
  const lib = path.join(path.dirname(fs.realpathSync(process.execPath)), '..', 'lib');
  const libraries = { darwin: ['DYLD_FALLBACK_LIBRARY_PATH', '/usr/local/lib', '/usr/lib'], linux: ['LD_LIBRARY_PATH'] }[process.platform];
  const env = { ...process.env };
  if (libraries) env[libraries[0]] = [lib, process.env[libraries[0]], ...libraries.slice(1)].filter(Boolean).join(':');
  const child = spawn(file, ['-e', `process.stdout.write('up'); ${script}`], { stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true, env });
  let said = '';
  child.stderr.on('data', (data) => { said += data; });
  const up = new Promise((resolve) => { child.stdout.once('data', () => resolve(null)); });
  const ended = new Promise((resolve) => {
    child.once('error', (error) => resolve(error.message)).once('close', (code, signal) => resolve(`退出码 ${code}，信号 ${signal}：${said.trim()}`));
  });
  const why = await Promise.race([up, ended]);
  if (why !== null) throw new Error(`替身没起来：${file}：${why}`);
  return { child, ended };
}

/** Said before the list of processes is read: a stand-in that is gone is not one in the wrong place. */
async function stillThere({ child, ended }) {
  if (child.exitCode !== null || child.signalCode !== null) throw new Error(`替身没起来：${child.spawnfile}：${await ended}`);
}

test('替身程序起不来，或起来后就没了，要照实说是它没起来', async () => {
  const root = makeTempDir('af-app-standin-');
  const file = path.join(root, process.platform === 'win32' ? 'stand-in.exe' : 'stand-in');
  try {
    const gone = await startStandIn(file, "console.error('no libnode'); process.exitCode = 3;");
    await gone.ended;
    await assert.rejects(stillThere(gone), /替身没起来：.*stand-in.*退出码 3，信号 null：no libnode/);
    // It never gets as far as to say that it is up.
    await assert.rejects(startStandIn(path.join(root, 'b', path.basename(file)), '}'), /替身没起来：.*退出码 1，信号 null：[^]*SyntaxError/);
  } finally {
    await cleanupDir(root);
  }
});

test('cleanupDir: 程序还占着就等它放开，一直不放就报错', { skip: process.platform !== 'win32' && '只有 Windows 不让删正在运行的程序' }, async () => {
  const root = makeTempDir('af-app-held-');
  const file = path.join(root, 'a', 'b', 'stand-in.exe');
  const { child, ended } = await startStandIn(file);
  try {
    await assert.rejects(cleanupDir(root), { code: 'EPERM', path: file });
  } finally {
    // Asked for while the program is still running, which ends only now.
    const cleaned = cleanupDir(root);
    child.kill('SIGKILL');
    await Promise.all([cleaned, ended]);
  }
  assert.equal(fs.existsSync(root), false);
});

test('locateKernel: 在 CI 的每个平台上真起一个包内的和一个包外的同名程序，从真的进程列表里认对', async () => {
  // Letters of no single code page, and a blank: the path has to come back whole from the real list too.
  const root = makeTempDir('af-app-place-测试 目录-');
  const name = process.platform === 'win32' ? 'agentflagship-kernel.exe' : 'agentflagship-kernel';
  const packageDir = path.join(root, 'app');
  // The check is given a link to the package; a junction needs no right that a Windows user lacks.
  const link = path.join(root, 'link');
  const files = [path.join(packageDir, 'resources', 'kernel', name), path.join(root, 'app2', name)];
  const standIns = [];
  try {
    for (const file of files) standIns.push(await startStandIn(file));
    fs.symlinkSync(packageDir, link, 'junction');
    for (const standIn of standIns) await stillThere(standIn);
    // The limit only ends a hang, as above.
    const list = listSystemProcesses(process.platform, { timeoutMs: 120_000 });
    const kernels = findDescendantProcesses(process.pid, list).filter((proc) => isKernelProcessEntry(proc));
    // On Windows the temporary folder is often a short name (RUNNER~1 in CI); the last one is spelled in full.
    for (const dir of [packageDir, link, fs.realpathSync.native(packageDir)]) {
      const places = new Map(kernels.map((proc) => [proc.pid, locateKernel(proc, { packageDir: dir, platform: process.platform }).place]));
      assert.deepEqual(standIns.map(({ child }) => places.get(child.pid)), ['inside', 'outside'], JSON.stringify([dir, kernels]));
    }
  } finally {
    for (const { child } of standIns) child.kill('SIGKILL');
    await Promise.all(standIns.map(({ ended }) => ended));
    await cleanupDir(root);
  }
});

test('verifyPackagedApp: 内核在包外就失败并写出两边路径；在包内通过；没拿到路径也失败并写明原因', async () => {
  const pid = 99999995;
  const shapes = {
    win32: ['C:\\app', 'C:\\app\\resources\\kernel\\agentflagship-kernel.exe', 'C:\\app2\\agentflagship-kernel.exe'],
    darwin: ['/T/A.app', '/T/A.app/Contents/Resources/kernel/agentflagship-kernel', '/usr/local/bin/agentflagship-kernel'],
    linux: ['/opt/app', '/opt/app/resources/kernel/agentflagship-kernel', '/usr/bin/agentflagship-kernel'],
  };
  for (const [platform, [packageDir, inside, outside]] of Object.entries(shapes)) {
    const command = path.win32.basename(inside);
    const run = (...files) => runWithPage(pageIsFine, {
      platform,
      packageDir,
      realpath: notThere,
      listFrom: (processes) => () => {
        const [app] = processes();
        return [app, ...files.map((executablePath, i) => ({ pid: pid - i, ppid: app.pid, name: command, command, executablePath }))];
      },
    });
    const lineOf = (result) => resultLines(result).filter((line) => line.includes('kernel file:'));

    const good = await run(inside);
    assert.equal(good.error, undefined, platform);
    assert.deepEqual(lineOf(good.result), [`  - kernel file:    ${inside} (PID=${pid}，在被测的包内)`]);
    assert.equal(good.summary.kernels[0].place, 'inside');

    // Not named at all, and the bare name that `ps` gives of a kernel started from PATH.
    for (const [files, why] of [[[''], platform === 'darwin' ? 'ps 没有给出' : '进程已退出'], [[command], '不是完整路径，解析不了'], [[inside, ''], '（包在 ']]) {
      const { error, summary } = await run(...files);
      const said = `步骤 [assert-kernel-child-running] 没拿到内核的可执行文件路径，没法核对它是否在被测的包里：PID=${pid - files.length + 1}（${platform}）`;
      assert.ok(error?.message.startsWith(said) && error.message.includes(why), `${platform}: ${error?.message ?? '通过了'}`);
      assert.equal(summary.ok, false);
      assert.equal(summary.kernels.at(-1).place, 'unknown');
      assert.ok(summary.error.startsWith(said), summary.error);
    }

    // One of the package's own beside it does not make up for it.
    for (const files of [[outside], [inside, outside], ['', outside]]) {
      const { error, summary } = await run(...files);
      const said = `步骤 [assert-kernel-child-running] 桌面端起的内核不在被测的包里：${outside}（包在 ${packageDir}）`;
      assert.ok(error?.message.startsWith(said), `${platform}: ${error?.message ?? '通过了'}`);
      assert.equal(summary.ok, false);
      assert.equal(summary.step, 'assert-kernel-child-running');
      assert.ok(summary.error.startsWith(said), summary.error);
    }
  }
});

test('verifyPackagedApp: macOS 上从 PATH 用裸命令名起的内核，ps 只给出名字，必须失败', async () => {
  const { error, summary } = await runWithPage(pageIsFine, {
    platform: 'darwin',
    packageDir: '/T/A.app',
    realpath: notThere,
    listFrom: (processes) => (platform, limits) => listSystemProcesses(platform, {
      ...limits,
      exec: () => processes().map((proc, i) => `${proc.pid} ${proc.ppid} ${i === 0 ? '/T/A.app/Contents/MacOS/AgentFlagship' : 'agentflagship-kernel'}\n`).join(''),
    }),
  });
  assert.match(error?.message ?? '通过了', /没拿到内核的可执行文件路径.*PID=99999995（darwin）系统给出的 "agentflagship-kernel" 不是完整路径/);
  assert.equal(summary.step, 'assert-kernel-child-running');
});

const historyOf = (currentIndex, ...urls) => ({ currentIndex, entries: urls.map((url) => ({ url })) });

test('verifyPackagedApp: 应用界面的文档就位之前不向页面问话，就位用时打印在结果里', async () => {
  const steps = [historyOf(-1), new Error('Not attached to an active page'), historyOf(0, ''), historyOf(0, 'http://127.0.0.1:3001.example/'), historyOf(0, 'about:blank', 'http://127.0.0.1:3001/')];
  let inPlace = false;
  const { result, error, summary } = await runWithPage(async (method, _params, timeoutMs, next) => {
    if (method === 'Page.getNavigationHistory') {
      const step = steps.shift();
      if (step instanceof Error) throw step;
      if (step) return step;
      inPlace = true;
    } else if (/^(Page|Runtime)\./.test(method) && !inPlace) {
      // The answer that never came in the failed CI run.
      throw new Error(`CDP 调用 ${method} 超时（${timeoutMs} ms）`);
    }
    return next();
  });
  assert.equal(error, undefined);
  assert.equal(steps.length, 0);
  assert.equal(result.exitCode, 0);
  assert.equal(summary.startup.documentMs, result.startup.documentMs);
  // No log folder is needed to see it: the line goes to standard output with the result.
  assert.deepEqual(resultLines(result).filter((l) => l.includes('page document:')), [`  - page document:  ${result.startup.documentMs} ms after spawn`]);
  assert.deepEqual(resultLines(result).slice(-3), measurementLines(result));
});

test('verifyPackagedApp: 文档一直不就位，在 wait-app-document 失败，写明当前文档并带上应用输出', async () => {
  const { error, summary } = await runWithPage(
    async (method, _params, _timeoutMs, next) => (method === 'Page.getNavigationHistory' ? historyOf(0, 'about:blank') : next()),
    { uiTimeoutMs: 1000 },
  );
  assert.match(error?.message ?? '通过了', /步骤 \[wait-app-document\].*没有切换到应用界面的文档.*about:blank[\s\S]*fake app line/);
  assert.equal(summary.step, 'wait-app-document');
  assert.equal(summary.startup.documentMs, undefined);
});

test('verifyPackagedApp: 等文档时浏览器自己不回答，立即失败而不是接着等', async () => {
  const { error, summary } = await runWithPage(async (method, _params, timeoutMs, next) => {
    if (method === 'Page.getNavigationHistory') throw new Error(`CDP 调用 ${method} 超时（${timeoutMs} ms）`);
    return next();
  });
  assert.match(error?.message ?? '通过了', /Page\.getNavigationHistory 超时（5000 ms）/);
  assert.equal(summary.step, 'wait-app-document');
});

test('verifyPackagedApp: 文档就位后界面卡住 5.5 秒必须失败，不算在等文档上', async () => {
  // The page's own clock: whatever its thread has to answer waits until the thread is free again. The
  // navigation history is not among it, the browser process answers that.
  let busyMs = 5500;
  const { error, summary } = await runWithPage(async (method, _params, timeoutMs, next) => {
    if (/^(Page|Runtime)\./.test(method) && method !== 'Page.getNavigationHistory') {
      if (timeoutMs < busyMs) throw new Error(`CDP 调用 ${method} 超时（${timeoutMs} ms）`);
      busyMs = 0;
    }
    return next();
  });
  assert.match(error?.message ?? '通过了', /CDP 调用 Runtime\.\w+ 超时（5000 ms）/);
  assert.equal(summary.step, 'assert-ui-root-marker');
  assert.equal(typeof summary.startup.documentMs, 'number');
});

test('verifyPackagedApp: 文档就位但没有 app-shell 或 preload 桥接，在 assert-ui-root-marker 失败', async () => {
  for (const [hasAppShell, bridgeReady] of [[false, true], [true, false]]) {
    const { error, summary } = await runWithPage(
      async (_method, params, _timeoutMs, next) =>
        String(params.expression).includes('hasAppShell') ? { result: { value: { hasAppShell, bridgeReady, rootText: '白屏' } } } : next(),
      { uiTimeoutMs: 1000 },
    );
    assert.match(error?.message ?? '通过了', /步骤 \[assert-ui-root-marker\] 页面未出现/);
    assert.equal(summary.step, 'assert-ui-root-marker');
  }
});

test('verifyPackagedApp: Target.getTargets 不回时失败信息与摘要带上步骤名、耗时、成功次数、目标列表与输出末尾', async () => {
  const secretToken = 'SecretTokenValue12345678';
  let getTargetsCalls = 0;
  const { error, summary } = await runWithPage(async (method, _params, timeoutMs, next) => {
    if (method === 'Target.getTargets') {
      getTargetsCalls += 1;
      if (getTargetsCalls <= 2) {
        return {
          targetInfos: [
            { targetId: 't-blank', type: 'page', url: 'about:blank' },
            { targetId: 't-sw', type: 'service_worker', url: `http://127.0.0.1:3001/sw.js?token=${secretToken}` },
          ],
        };
      }
      throw new Error(`CDP 调用 ${method} 超时（${timeoutMs} ms）`);
    }
    return next();
  });

  const msg = error?.message ?? '通过了';
  assert.match(msg, /步骤 \[assert-page-target\] CDP 调用 Target\.getTargets 超时（5000 ms）/);
  assert.match(msg, /耗时: \d+ ms（调试端口=\d+ ms, 连上=\d+ ms, 页面目标=没走到, 文档就位=没走到, 界面壳=没走到, 首屏就绪=没走到）/);
  assert.match(msg, /Target\.getTargets: 成功 2 次，最后一次成功距失败 \d+ ms，最后一次目标 page:about:blank, service_worker:http:\/\/127\.0\.0\.1:3001\/sw\.js\?token=\[REDACTED\]/);
  assert.match(msg, /--- app output \(sanitized\) ---[\s\S]*fake app line/);
  assert.ok(!msg.includes(secretToken), '失败信息不应泄露目标 URL 中的令牌');

  assert.equal(summary.ok, false);
  assert.equal(summary.step, 'assert-page-target');
  assert.equal(typeof summary.elapsedMs, 'number');
  assert.match(summary.error, /步骤 \[assert-page-target\] CDP 调用 Target\.getTargets 超时（5000 ms）/);
  assert.match(summary.error, /Target\.getTargets: 成功 2 次/);
  assert.match(summary.error, /fake app line/);
  assert.ok(!summary.error.includes(secretToken), 'summary.error 不应泄露目标 URL 中的令牌');
  assert.equal(summary.diagnostics?.step, 'assert-page-target');
  assert.equal(typeof summary.diagnostics?.elapsedMs, 'number');
  assert.equal(typeof summary.diagnostics?.stages?.devToolsMs, 'number');
  assert.equal(typeof summary.diagnostics?.stages?.connectMs, 'number');
  assert.equal(summary.diagnostics?.stages?.pageMs, null);
  assert.equal(summary.diagnostics?.stages?.documentMs, null);
  assert.equal(summary.diagnostics?.stages?.shellMs, null);
  assert.equal(summary.diagnostics?.stages?.connectedMs, null);
  assert.equal(summary.diagnostics?.targetGetTargets?.okCount, 2);
  assert.equal(typeof summary.diagnostics?.targetGetTargets?.lastOkAgoMs, 'number');
  assert.deepEqual(summary.diagnostics?.targetGetTargets?.lastTargets, [
    { type: 'page', url: 'about:blank' },
    { type: 'service_worker', url: 'http://127.0.0.1:3001/sw.js?token=[REDACTED]' },
  ]);
  assert.ok(summary.diagnostics?.appOutputTail?.some((line) => line.includes('fake app line')));
});

test('verifyPackagedApp: 失败时带上隔离日志末尾（最多 40 行、脱敏、超长行截断）并写入摘要 diagnostics', async () => {
  const root = makeTempDir('af-app-logtails-');
  const logDir = path.join(root, 'logs');
  const secretToken = 'MainLogSecretToken987654321';
  const longLine = `LONG_PREFIX_${'x'.repeat(450)}_END`;
  const fakeAppScript = `
    const fs = require('node:fs');
    const path = require('node:path');
    const home = process.env.HOME || process.env.USERPROFILE;
    const logsDir = path.join(home, '.agenthub', 'logs');
    fs.mkdirSync(logsDir, { recursive: true });
    fs.writeFileSync(
      path.join(logsDir, 'desktop-main.log'),
      '[BOOT] load http://127.0.0.1:3001/?token=${secretToken}\\n' + ${JSON.stringify(longLine)} + '\\n',
    );
    const kernelLines = Array.from({ length: 55 }, (_, i) => 'desktop-kernel-line-' + String(i + 1).padStart(2, '0'));
    fs.writeFileSync(path.join(logsDir, 'desktop-kernel.log'), kernelLines.join('\\n') + '\\n');
    fs.writeFileSync(path.join(logsDir, 'kernel.log'), '{"message":"kernel-log-tail-line"}\\n');
    const userDataArg = process.argv.find((a) => a.startsWith('--user-data-dir='));
    const userDataDir = userDataArg.slice('--user-data-dir='.length);
    fs.writeFileSync(path.join(userDataDir, 'DevToolsActivePort'), '45678\\n/devtools/browser/fake-guid\\n');
    setInterval(() => {}, 1000);
  `;

  try {
    let err;
    try {
      await verifyPackagedApp(root, {
        totalTimeoutMs: 10_000,
        logDir,
        spawnPlan: ({ args, env }) => ({
          command: process.execPath,
          args: ['-e', fakeAppScript, '--', ...args],
          env,
          cwd: root,
        }),
        createCdp: () => ({
          async open() {},
          async send(method, _params, _sessionId, timeoutMs) {
            if (method === 'Target.getTargets') throw new Error(`CDP 调用 ${method} 超时（${timeoutMs} ms）`);
            return {};
          },
          close() {},
        }),
      });
    } catch (e) {
      err = e;
    }

    assert.ok(err, '应失败');
    const msg = err.message;
    const diagIdx = msg.indexOf('--- failure diagnostics ---');
    const mainIdx = msg.indexOf('--- desktop-main.log (tail, sanitized) ---');
    const dkIdx = msg.indexOf('--- desktop-kernel.log (tail, sanitized) ---');
    const kIdx = msg.indexOf('--- kernel.log (tail, sanitized) ---');
    assert.ok(diagIdx > 0 && mainIdx > diagIdx && dkIdx > mainIdx && kIdx > dkIdx, msg);

    assert.ok(msg.includes('[BOOT] load http://127.0.0.1:3001/?token=[REDACTED]'), msg);
    assert.ok(!msg.includes(secretToken), '失败信息不应泄露 desktop-main.log 中的令牌');
    assert.ok(msg.includes('LONG_PREFIX_') && msg.includes('...(已截断)') && !msg.includes('_END'), '超长行应被截断并标出');
    assert.ok(msg.includes('desktop-kernel-line-16') && msg.includes('desktop-kernel-line-55'), '应包含最后 40 行');
    assert.ok(!msg.includes('desktop-kernel-line-15') && !msg.includes('desktop-kernel-line-01'), '不应包含倒数第 41 行之前的内容');
    assert.ok(msg.includes('kernel-log-tail-line'), '同列表中的 kernel.log 也应带上末尾');

    const summary = JSON.parse(fs.readFileSync(path.join(logDir, 'smoke-summary.json'), 'utf8'));
    assert.equal(summary.ok, false);
    assert.ok(!summary.error.includes(secretToken), 'summary.error 不应泄露令牌');
    const mainDiag = summary.diagnostics?.appLogs?.['desktop-main.log'];
    const dkDiag = summary.diagnostics?.appLogs?.['desktop-kernel.log'];
    const kDiag = summary.diagnostics?.appLogs?.['kernel.log'];
    assert.equal(mainDiag?.status, 'ok');
    assert.equal(mainDiag?.lines?.[0], '[BOOT] load http://127.0.0.1:3001/?token=[REDACTED]');
    assert.ok(mainDiag?.lines?.[1]?.length <= 400 && mainDiag?.lines?.[1]?.endsWith('...(已截断)'));
    assert.equal(dkDiag?.status, 'ok');
    assert.equal(dkDiag?.lines?.length, 40);
    assert.equal(dkDiag?.lines?.[0], 'desktop-kernel-line-16');
    assert.equal(dkDiag?.lines?.[39], 'desktop-kernel-line-55');
    assert.equal(kDiag?.status, 'ok');
    assert.deepEqual(kDiag?.lines, ['{"message":"kernel-log-tail-line"}']);
  } finally {
    await cleanupDir(root);
  }
});

test('verifyPackagedApp: 失败时隔离日志不存在写明没有、读不了写原因，且原失败原因仍在最前面', async () => {
  const root = makeTempDir('af-app-logmissing-');
  const logDir = path.join(root, 'logs');
  const fakeAppScript = `
    const fs = require('node:fs');
    const path = require('node:path');
    const home = process.env.HOME || process.env.USERPROFILE;
    const logsDir = path.join(home, '.agenthub', 'logs');
    fs.mkdirSync(path.join(logsDir, 'kernel.log'), { recursive: true });
    const userDataArg = process.argv.find((a) => a.startsWith('--user-data-dir='));
    const userDataDir = userDataArg.slice('--user-data-dir='.length);
    fs.writeFileSync(path.join(userDataDir, 'DevToolsActivePort'), '45678\\n/devtools/browser/fake-guid\\n');
    setInterval(() => {}, 1000);
  `;

  try {
    let err;
    try {
      await verifyPackagedApp(root, {
        totalTimeoutMs: 10_000,
        logDir,
        spawnPlan: ({ args, env }) => ({
          command: process.execPath,
          args: ['-e', fakeAppScript, '--', ...args],
          env,
          cwd: root,
        }),
        createCdp: () => ({
          async open() {},
          async send(method, _params, _sessionId, timeoutMs) {
            if (method === 'Target.getTargets') throw new Error(`CDP 调用 ${method} 超时（${timeoutMs} ms）`);
            return {};
          },
          close() {},
        }),
      });
    } catch (e) {
      err = e;
    }

    assert.ok(err, '应失败');
    assert.ok(
      err.message.startsWith('步骤 [assert-page-target] CDP 调用 Target.getTargets 超时（5000 ms）'),
      `原失败原因应在最前面: ${err.message}`,
    );
    assert.match(err.message, /--- desktop-main\.log \(tail, sanitized\) ---\n没有这个文件/);
    assert.match(err.message, /--- desktop-kernel\.log \(tail, sanitized\) ---\n没有这个文件/);
    assert.match(err.message, /--- kernel\.log \(tail, sanitized\) ---\n读取失败:/);

    const summary = JSON.parse(fs.readFileSync(path.join(logDir, 'smoke-summary.json'), 'utf8'));
    assert.equal(summary.ok, false);
    assert.equal(summary.diagnostics?.appLogs?.['desktop-main.log']?.status, 'missing');
    assert.equal(summary.diagnostics?.appLogs?.['desktop-main.log']?.reason, '没有这个文件');
    assert.equal(summary.diagnostics?.appLogs?.['desktop-kernel.log']?.status, 'missing');
    assert.equal(summary.diagnostics?.appLogs?.['desktop-kernel.log']?.reason, '没有这个文件');
    assert.equal(summary.diagnostics?.appLogs?.['kernel.log']?.status, 'error');
    assert.match(summary.diagnostics?.appLogs?.['kernel.log']?.reason ?? '', /^读取失败:/);
  } finally {
    await cleanupDir(root);
  }
});

// scripts/app-measure.mjs: the measurements the smoke test prints. None of them decides the result.
const logLine = (time, pid, scope) => `[2026-12-20T10:00:${time}Z] [pid:${pid}] [INFO] [${scope}] x`;

test('kernelStartMs: first SPAWN to first READY of this app only; anything else is null', () => {
  const log = [logLine('00.000', 7, 'SPAWN'), '{"pid":1}', logLine('01.000', 42, 'SPAWN'), logLine('01.250', 7, 'READY'), logLine('01.480', 42, 'READY'), logLine('09.000', 42, 'READY')].join('\r\n');
  assert.equal(kernelStartMs(log, 42), 480);
  assert.equal(kernelStartMs(log, 9), null);
  assert.equal(kernelStartMs([logLine('02.000', 42, 'READY'), logLine('03.000', 42, 'SPAWN')].join('\n'), 42), null);
  assert.equal(kernelStartMs(logLine('02.000', 42, 'SPAWN'), 42), null);
  assert.equal(kernelStartMs(undefined, 42), null);
});

test('parsePidRss: takes pid and size pairs, skips every other line', () => {
  assert.deepEqual([...parsePidRss('  12  2048\r\n\nPID RSS\n7 x\n 9 1\n', 1024)], [[12, 2097152], [9, 1024]]);
});

test('treeMemory: sums the tree, names the kernel apart, and is null when a process is missing or the reader fails', () => {
  const read = () => new Map([[1, 100], [2, 20], [3, 3]]);
  assert.deepEqual(treeMemory([1, 2, 3, 3], [2], 'linux', read), { processes: 3, totalBytes: 123, kernelBytes: 20 });
  assert.equal(treeMemory([1, 4], [], 'linux', read), null);
  assert.equal(treeMemory([], [], 'linux', read), null);
  assert.equal(treeMemory([1], [], 'linux', () => { throw new Error('no ps'); }), null);
});

test('readTreeMemory: says why there is no value; the command is given 10 seconds unless a caller says otherwise', () => {
  const ask = (exec, timeoutMs, platform = 'win32') => readTreeMemory([7], [], { platform, limits: { exec, timeoutMs } });
  const timeouts = [];
  const answer = (text) => (_command, _args, options) => {
    timeouts.push(options.timeout);
    return text;
  };
  assert.deepEqual(ask(answer('7 2048\r\n')), { memory: { processes: 1, totalBytes: 2048, kernelBytes: 0 }, reason: null });
  assert.deepEqual(ask(answer(' 7 2\n'), 60_000, 'darwin'), { memory: { processes: 1, totalBytes: 2048, kernelBytes: 0 }, reason: null });
  assert.deepEqual(timeouts, [10_000, 60_000]);
  assert.deepEqual(ask(answer('')), { memory: null, reason: 'no size for pid 7 (ended, or not visible); sizes read for: none' });
  assert.deepEqual(ask(answer('8 2048\n')), { memory: null, reason: 'no size for pid 7 (ended, or not visible); sizes read for: 8' });
  assert.deepEqual(ask(answer('Id WS\n')), { memory: null, reason: 'powershell printed no pid and size: "Id WS\\n"' });
  // A real child that never answers, stopped by the limit it was given.
  const silent = (_command, _args, options) => execFileSync(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], options);
  assert.deepEqual(ask(silent, 200), { memory: null, reason: 'powershell did not answer within 200 ms' });
  assert.deepEqual(readTreeMemory([], []), { memory: null, reason: 'no process to read' });
});

test('readTreeMemory: reads this very process on every platform CI runs on', () => {
  // Whether the command and its output are right, not how fast the machine starts PowerShell: that took
  // 1.7 to 3.1 s on windows-2025 and once more than the 10 s a measurement waits. The limit here only ends a hang.
  const { memory, reason } = readTreeMemory([process.pid], [process.pid], { limits: { timeoutMs: 120_000 } });
  assert.equal(reason, null, `memory of this process could not be read: ${reason}`);
  assert.equal(memory.processes, 1);
  assert.equal(memory.totalBytes, memory.kernelBytes);
  assert.ok(memory.totalBytes > 1024 * 1024, String(memory.totalBytes));
});

test('directorySize: regular files of all levels; a missing folder is null', () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'af-size-'));
  try {
    fs.mkdirSync(path.join(root, 'a', 'b'), { recursive: true });
    fs.writeFileSync(path.join(root, 'one'), 'x'.repeat(10));
    fs.writeFileSync(path.join(root, 'a', 'b', 'two'), 'y'.repeat(5));
    assert.deepEqual(directorySize(root), { files: 2, bytes: 15 });
    assert.equal(directorySize(path.join(root, 'none')), null);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test('measurementLines: numbers with units, n/a for what could not be read', () => {
  assert.deepEqual(measurementLines({ startup: { devToolsMs: 1, pageMs: 2, shellMs: 3, connectedMs: 4, kernelMs: 5 }, size: { files: 6, bytes: 1572864 },
    idleMs: 60000, memory: { processes: 7, totalBytes: 2097152, kernelBytes: 1048576 } }), [
    '  - startup:        devtools 1 ms, page 2 ms, shell 3 ms, connected 4 ms after spawn; kernel spawn to ready 5 ms',
    '  - unpacked size:  1.5 MiB in 6 files',
    '  - idle memory:    2.0 MiB in 7 processes, kernel 1.0 MiB, after 60000 ms idle',
  ]);
  assert.deepEqual(measurementLines({ idleMs: 60000, memory: null }).slice(1), [
    '  - unpacked size:  n/a in n/a', '  - idle memory:    n/a in n/a, kernel n/a, after 60000 ms idle']);
  assert.match(measurementLines({ idleMs: 0 })[2], /not measured/);
});

test('verifyPackagedApp: 只加测量不改判定——默认不等待；--idle-ms 只等指定时长、读不到内存也通过', async () => {
  assert.equal(parseCliArgs(['dir']).idleMs, 0);
  assert.equal(parseCliArgs(['dir', '--idle-ms', '60000']).idleMs, 60000);
  assert.throws(() => parseCliArgs(['dir', '--idle-ms', '-1']), /非负整数/);
  for (const idleMs of [undefined, 300]) {
    const root = makeTempDir('af-app-measure-');
    const fakeKernelPid = 99999996;
    const harness = buildFakeAppHarness(root, { fakeKernelPid, stopBehavior: 'clean' });
    const reads = [];
    try {
      const quit = () => fs.writeFileSync(harness.quitFlagFile, '1');
      const result = await verifyPackagedApp(root, {
        totalTimeoutMs: 10_000,
        idleMs,
        spawnPlan: harness.spawnPlan,
        listProcesses: harness.listProcesses,
        readMemory: (tree, kernels) => {
          reads.push({ tree: tree.length, kernels, closed: fs.existsSync(harness.quitFlagFile) });
          return null;
        },
        sendSignal: quit,
        createCdp: createMockCdp(quit),
      });
      assert.equal(result.exitCode, 0);
      assert.deepEqual(reads, idleMs ? [{ tree: 2, kernels: [fakeKernelPid], closed: false }] : []);
      assert.equal(result.idleMs, idleMs ?? 0);
      assert.equal(result.memory, null);
      const { devToolsMs, pageMs, shellMs, connectedMs, kernelMs } = result.startup;
      assert.ok(devToolsMs >= 0 && devToolsMs <= pageMs && pageMs <= shellMs && shellMs <= connectedMs, JSON.stringify(result.startup));
      assert.equal(kernelMs, null);
      assert.ok(result.size.files > 0);
    } finally {
      await cleanupDir(root);
    }
  }
});
