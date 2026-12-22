import assert from 'node:assert/strict';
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
  parseCliArgs,
  parseDesktopKernelStopRecords,
  parseDevToolsActivePort,
  parseDevToolsStderrLine,
  resolvePackagedAppExecutable,
  sanitizeLogText,
  verifyPackagedApp,
  resultLines,
  waitForDocumentLoad,
} from './verify-packaged-app.mjs';
import { directorySize, kernelStartMs, measurementLines, parsePidRss, treeMemory } from './app-measure.mjs';

function makeTempDir(prefix = 'af-app-test-') {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

function cleanupDir(dir) {
  fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 50 });
}

test('resolvePackagedAppExecutable: Windows、macOS、Linux 三平台路径解析与缺失报错', () => {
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
    cleanupDir(root);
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

  // Fake app process: spawns a grandchild process, prints a line with a fake Bearer token,
  // and hangs without ever creating DevToolsActivePort.
  const parentScript = `
    const { spawn } = require('node:child_process');
    const fs = require('node:fs');
    const child = spawn(process.execPath, ['-e', 'setInterval(() => {}, 10000)'], { stdio: 'ignore', windowsHide: true });
    fs.writeFileSync(${JSON.stringify(grandchildPidFile)}, String(child.pid), 'utf8');
    console.error('Authorization: Bearer ${secretToken}');
    setInterval(() => {}, 10000);
  `;

  try {
    await assert.rejects(
      () =>
        verifyPackagedApp(root, {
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
    let grandchildPid = 0;
    if (fs.existsSync(grandchildPidFile)) {
      grandchildPid = Number(fs.readFileSync(grandchildPidFile, 'utf8').trim());
    }
    if (grandchildPid > 0) {
      const deadline = Date.now() + 3000;
      while (isProcessAlive(grandchildPid) && Date.now() < deadline) {
        await new Promise((r) => setTimeout(r, 50));
      }
      assert.equal(isProcessAlive(grandchildPid), false, `超时收尾后孙进程 PID=${grandchildPid} 应已退出`);
    }

    // Verify sanitized diagnostic artifacts were written.
    const appOutput = fs.readFileSync(path.join(logDir, 'app-output.log'), 'utf8');
    assert.ok(!appOutput.includes(secretToken), '收集的 app-output.log 不应包含令牌');
    assert.ok(appOutput.includes('[REDACTED]'));
    const summary = JSON.parse(fs.readFileSync(path.join(logDir, 'smoke-summary.json'), 'utf8'));
    assert.equal(summary.ok, false);
    assert.equal(summary.step, 'wait-devtools-port');
  } finally {
    cleanupDir(root);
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
          executablePath: process.platform === 'win32'
            ? 'C:\\app\\resources\\kernel\\agentflagship-kernel.exe'
            : '/app/resources/kernel/agentflagship-kernel',
        },
      ];
    },
  };
}

function createMockCdp(onCloseTarget) {
  return () => ({
    async open() {},
    async send(method, params, sessionId) {
      if (method === 'Page.setLifecycleEventsEnabled') {
        this.onEvent({ sessionId, method: 'Page.lifecycleEvent', params: { name: 'load', loaderId: 'app' } });
        return {};
      }
      if (method === 'Page.getFrameTree') return { frameTree: { frame: { url: 'http://127.0.0.1:3001/', loaderId: 'app' } } };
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
    const result = await verifyPackagedApp(root, {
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
    cleanupDir(root);
  }
});

test('verifyPackagedApp: macOS 路径通过 SIGTERM 触发退出并校验正常退出日志', async () => {
  const root = makeTempDir('af-app-mac-');
  const logDir = path.join(root, 'logs');
  const fakeKernelPid = 99999998;
  const harness = buildFakeAppHarness(root, { fakeKernelPid, stopBehavior: 'clean' });
  const signals = [];

  try {
    const result = await verifyPackagedApp(root, {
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
    cleanupDir(root);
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
      cleanupDir(root);
    }
  }
});

/** A page that is still opening: `script` maps a CDP method to the events that arrive with its answer. */
function openingPage(script, first = { url: '', loaderId: 'empty' }) {
  const sent = [];
  return {
    sent,
    onEvent: null,
    event(method, params, sessionId = 's-1') {
      this.onEvent?.({ sessionId, method, params });
    },
    async send(method) {
      sent.push(method);
      script[method]?.(this);
      return method === 'Page.getFrameTree' ? { frameTree: { frame: first } } : {};
    },
  };
}
const APP_ORIGIN = 'http://127.0.0.1:3001';
const navigated = (page, url, loaderId, extra = {}) => page.event('Page.frameNavigated', { frame: { url, loaderId, ...extra } });
const load = (page, loaderId, sessionId) => page.event('Page.lifecycleEvent', { name: 'load', loaderId }, sessionId);
const stateOf = (promise) => Promise.race([promise.then(() => 'done'), new Promise((r) => setImmediate(() => setImmediate(() => r('waiting'))))]);

test('waitForDocumentLoad: 只认应用界面那份文档的 load，空白首文档、子框架、别的会话和别的事件都不算', async () => {
  const page = openingPage({ 'Page.setLifecycleEventsEnabled': (p) => load(p, 'empty') });
  const waiting = waitForDocumentLoad(page, 's-1', APP_ORIGIN, 60_000);
  assert.equal(await stateOf(waiting), 'waiting', '空白首文档');
  navigated(page, `${APP_ORIGIN}/`, 'app');
  assert.equal(await stateOf(waiting), 'waiting', '刚切换到应用界面');
  page.event('Page.lifecycleEvent', { name: 'DOMContentLoaded', loaderId: 'app' });
  load(page, 'app', 's-2');
  navigated(page, `${APP_ORIGIN}/frame`, 'sub', { parentId: 'main' });
  load(page, 'sub');
  assert.equal(await stateOf(waiting), 'waiting', '别的事件');
  load(page, 'app');
  assert.equal(await stateOf(waiting), 'done');
  assert.equal(page.onEvent, null);
  assert.ok(!page.sent.includes('Runtime.evaluate'));
});

test('waitForDocumentLoad: 接上时已经加载完的页面立即放行；名字相近的别的地址不算', async () => {
  const ready = () => ({ 'Page.setLifecycleEventsEnabled': (p) => load(p, 'app') });
  await waitForDocumentLoad(openingPage(ready(), { url: `${APP_ORIGIN}/`, loaderId: 'app' }), 's-1', APP_ORIGIN, 60_000);
  await assert.rejects(
    waitForDocumentLoad(openingPage(ready(), { url: `${APP_ORIGIN}0/`, loaderId: 'app' }), 's-1', APP_ORIGIN, 50),
    /没有加载完（还没有切换到应用界面的文档）/,
  );
  await assert.rejects(
    waitForDocumentLoad(openingPage({}, { url: `${APP_ORIGIN}/`, loaderId: 'app' }), 's-1', APP_ORIGIN, 50),
    /没有加载完（应用界面的文档已打开，load 事件没有到）/,
  );
});

test('verifyPackagedApp: 页面加载完之前不向它问话；一直加载不完就在 wait-page-load 失败', async () => {
  for (const loads of [true, false]) {
    const root = makeTempDir('af-app-opening-');
    const logDir = path.join(root, 'logs');
    const harness = buildFakeAppHarness(root, { fakeKernelPid: 99999995, stopBehavior: 'clean' });
    const quit = () => fs.writeFileSync(harness.quitFlagFile, '1');
    let loaded = false;
    try {
      const run = verifyPackagedApp(root, {
        totalTimeoutMs: 10_000,
        uiTimeoutMs: loads ? undefined : 100,
        logDir,
        spawnPlan: harness.spawnPlan,
        listProcesses: harness.listProcesses,
        sendSignal: quit,
        createCdp: () => {
          const cdp = createMockCdp(quit)();
          const answer = cdp.send;
          cdp.send = async function send(method, params, sessionId) {
            // The answer that never came in the failed CI run.
            if (method.startsWith('Runtime.') && !loaded) throw new Error(`CDP 调用 ${method} 超时（页面还没加载完）`);
            if (method === 'Page.setLifecycleEventsEnabled') return {};
            if (method === 'Page.getFrameTree') {
              if (loads) {
                setImmediate(() => {
                  loaded = true;
                  this.onEvent({ sessionId, method: 'Page.frameNavigated', params: { frame: { url: `${APP_ORIGIN}/`, loaderId: 'app' } } });
                  this.onEvent({ sessionId, method: 'Page.lifecycleEvent', params: { name: 'load', loaderId: 'app' } });
                });
              }
              return { frameTree: { frame: { url: '', loaderId: 'empty' } } };
            }
            return answer.call(this, method, params, sessionId);
          };
          return cdp;
        },
      });
      if (loads) {
        // No log folder is needed to see it: the line goes to standard output with the result.
        const result = await run;
        assert.equal(result.exitCode, 0);
        assert.deepEqual(resultLines(result).filter((l) => l.includes('page load:')), [`  - page load:      ${result.startup.loadMs} ms after spawn`]);
        assert.deepEqual(resultLines(result).slice(-3), measurementLines(result));
      }
      else await assert.rejects(run, /没有加载完/);
      const summary = JSON.parse(fs.readFileSync(path.join(logDir, 'smoke-summary.json'), 'utf8'));
      assert.equal(summary.step, loads ? 'done' : 'wait-page-load');
      assert.equal(typeof summary.startup.pageMs, 'number');
      assert.equal(typeof summary.startup.loadMs, loads ? 'number' : 'undefined');
    } finally {
      cleanupDir(root);
    }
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

test('treeMemory: reads this very process on every platform CI runs on', () => {
  const memory = treeMemory([process.pid], [process.pid]);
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
      cleanupDir(root);
    }
  }
});
