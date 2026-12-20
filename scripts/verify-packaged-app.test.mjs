import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import {
  buildIsolatedAppEnv,
  findDescendantProcesses,
  isKernelProcessEntry,
  isProcessAlive,
  parseCliArgs,
  parseDevToolsActivePort,
  parseDevToolsStderrLine,
  resolvePackagedAppExecutable,
  sanitizeLogText,
  verifyPackagedApp,
} from './verify-packaged-app.mjs';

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

    // macOS (parent dir containing .app)
    const macDir = path.join(root, 'mac-arm64');
    const macBin = path.join(macDir, 'AgentFlagship.app', 'Contents', 'MacOS', 'AgentFlagship');
    fs.mkdirSync(path.dirname(macBin), { recursive: true });
    fs.writeFileSync(macBin, 'mach-o', 'utf8');
    const macRes = resolvePackagedAppExecutable(macDir, { platform: 'darwin' });
    assert.equal(macRes.executable, macBin);
    // macOS (direct .app path)
    const macDirectRes = resolvePackagedAppExecutable(path.join(macDir, 'AgentFlagship.app'), { platform: 'darwin' });
    assert.equal(macDirectRes.executable, macBin);

    // Linux (named candidate)
    const linuxDir = path.join(root, 'linux-unpacked');
    fs.mkdirSync(linuxDir, { recursive: true });
    const linuxBin = path.join(linuxDir, '@agent-office-desktop');
    fs.writeFileSync(linuxBin, Buffer.from([0x7f, 0x45, 0x4c, 0x46, 0x02]));
    fs.writeFileSync(path.join(linuxDir, 'chrome-sandbox'), Buffer.from([0x7f, 0x45, 0x4c, 0x46, 0x02]));
    const linuxRes = resolvePackagedAppExecutable(linuxDir, { platform: 'linux' });
    assert.equal(linuxRes.executable, linuxBin);

    // Linux (ELF fallback when executable name differs, ignoring chrome-sandbox & .so)
    const linuxAltDir = path.join(root, 'linux-alt');
    fs.mkdirSync(linuxAltDir, { recursive: true });
    const altBin = path.join(linuxAltDir, 'custom-electron-app');
    fs.writeFileSync(altBin, Buffer.from([0x7f, 0x45, 0x4c, 0x46, 0x02]));
    fs.writeFileSync(path.join(linuxAltDir, 'chrome-sandbox'), Buffer.from([0x7f, 0x45, 0x4c, 0x46, 0x02]));
    fs.writeFileSync(path.join(linuxAltDir, 'libffmpeg.so'), Buffer.from([0x7f, 0x45, 0x4c, 0x46, 0x02]));
    const linuxAltRes = resolvePackagedAppExecutable(linuxAltDir, { platform: 'linux' });
    assert.equal(linuxAltRes.executable, altBin);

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
    { pid: 101, ppid: 100, name: 'agentflagship-kernel.exe', executablePath: 'C:\\app\\resources\\kernel-rs\\agentflagship-kernel.exe' },
    { pid: 102, ppid: 100, name: 'AgentFlagship.exe', executablePath: 'C:\\app\\AgentFlagship.exe' },
    { pid: 103, ppid: 102, name: 'agentflagship-kernel.exe', executablePath: 'C:\\app\\resources\\kernel-rs\\agentflagship-kernel.exe' },
    // Unrelated process with the same binary name owned by another PID:
    { pid: 999, ppid: 50, name: 'agentflagship-kernel.exe', executablePath: 'C:\\other\\agentflagship-kernel.exe' },
  ];

  const descendants = findDescendantProcesses(100, snapshot);
  const kernelPids = descendants
    .filter((entry) => isKernelProcessEntry(entry, 'win32'))
    .map((entry) => entry.pid);

  assert.deepEqual(kernelPids, [101, 103]);
  assert.ok(!kernelPids.includes(999));

  assert.equal(isKernelProcessEntry({ name: 'agentflagship-kernel', executablePath: '/opt/app/resources/kernel-rs/agentflagship-kernel' }, 'linux'), true);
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

test('verifyPackagedApp: 模拟完整冒烟链路（DevTools -> 断言 a-e -> 正常退出 0）', async () => {
  const root = makeTempDir('af-app-happy-');
  const logDir = path.join(root, 'logs');
  const quitFlagFile = path.join(root, 'quit.flag');
  const appPidFile = path.join(root, 'app.pid');

  // Fake app process: writes isolated .agenthub files, its own PID, and DevToolsActivePort,
  // then waits for quitFlagFile to exit 0.
  const fakeAppScript = `
    const fs = require('node:fs');
    const path = require('node:path');
    fs.writeFileSync(${JSON.stringify(appPidFile)}, String(process.pid), 'utf8');
    const home = process.env.HOME || process.env.USERPROFILE;
    const dataDir = path.join(home, '.agenthub');
    const logsDir = path.join(dataDir, 'logs');
    fs.mkdirSync(logsDir, { recursive: true });
    fs.writeFileSync(path.join(dataDir, 'history.db'), 'sqlite-placeholder');
    fs.writeFileSync(path.join(logsDir, 'desktop-main.log'), 'BOOT ok\\n');
    fs.writeFileSync(path.join(logsDir, 'desktop-kernel.log'), 'READY ok\\n');
    fs.writeFileSync(path.join(logsDir, 'kernel.log'), '{"msg":"started"}\\n');
    const userDataArg = process.argv.find((a) => a.startsWith('--user-data-dir='));
    const userDataDir = userDataArg.slice('--user-data-dir='.length);
    fs.writeFileSync(path.join(userDataDir, 'DevToolsActivePort'), '45678\\n/devtools/browser/fake-guid\\n');
    setInterval(() => {
      if (fs.existsSync(${JSON.stringify(quitFlagFile)})) {
        process.exit(0);
      }
    }, 30);
  `;

  try {
    const fakeKernelPid = 99999999; // Non-existent PID so post-exit alive check sees it exited.
    const result = await verifyPackagedApp(root, {
      totalTimeoutMs: 10_000,
      logDir,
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
              ? 'C:\\app\\resources\\kernel-rs\\agentflagship-kernel.exe'
              : '/app/resources/kernel-rs/agentflagship-kernel',
          },
        ];
      },
      createCdp: () => ({
        async open() {},
        async send(method, params) {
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
          if (method === 'Browser.close') {
            fs.writeFileSync(quitFlagFile, '1');
            return {};
          }
          return {};
        },
        close() {},
      }),
    });

    assert.equal(result.exitCode, 0);
    assert.equal(result.pageUrl, 'http://127.0.0.1:3001/');
    assert.equal(result.kernelPort, 3001);
    assert.deepEqual(result.kernelPids, [fakeKernelPid]);

    const summary = JSON.parse(fs.readFileSync(path.join(logDir, 'smoke-summary.json'), 'utf8'));
    assert.equal(summary.ok, true);
    assert.equal(summary.step, 'done');
    assert.ok(fs.existsSync(path.join(logDir, 'kernel.log')));
    assert.ok(fs.existsSync(path.join(logDir, 'desktop-main.log')));
    assert.ok(fs.existsSync(path.join(logDir, 'desktop-kernel.log')));
  } finally {
    cleanupDir(root);
  }
});
