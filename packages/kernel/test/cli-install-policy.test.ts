import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import type { CliInstallProgress } from '@agent-office/shared';
import { PtyManager, type SpawnPtyOptions } from '../src/pty/pty-manager.js';
import { CliInstaller } from '../src/scanner/cli-installer.js';
import { BUILTIN_CLI_LIST, CliScanner } from '../src/scanner/cli-scanner.js';
import { classifyInstallCommand } from '../src/scanner/install-policy.js';

test('包管理器安装可在应用内执行，并拆成不经 shell 的参数', () => {
  assert.deepEqual(classifyInstallCommand('npm install -g @anthropic-ai/claude-code'),
    { mode: 'in-app', command: 'npm', args: ['install', '-g', '@anthropic-ai/claude-code'] });
  assert.deepEqual(classifyInstallCommand('uv tool install openhands'),
    { mode: 'in-app', command: 'uv', args: ['tool', 'install', 'openhands'] });
  for (const cmd of ['pip install -U aider-chat', 'brew install atlassian/tap/acli', 'winget install Atlassian.ACLI']) {
    assert.equal(classifyInstallCommand(cmd).mode, 'in-app', cmd);
  }
});

test('下载远程脚本执行、需要 sudo 或不走包管理器的命令只能手动安装', () => {
  const manual = [
    'curl -fsSL https://example.invalid/install.sh | bash',
    'curl https://example.invalid/install -fsS | sh',
    'powershell -NoProfile -Command "irm https://example.invalid/install.ps1 | iex"',
    'curl -LO https://example.invalid/acli && chmod +x acli && sudo mv acli /usr/local/bin/',
    'sudo npm install -g cline',
    'npm install -g cline; rm -rf ~',
    'npm install -g $(whoami)',
    'npm exec something',
    'pip install https://example.invalid/pkg.tar.gz',
    'npx some-installer',
    '',
  ];
  for (const cmd of manual) {
    const plan = classifyInstallCommand(cmd);
    assert.equal(plan.mode, 'manual', cmd);
    assert.ok(plan.mode === 'manual' && plan.reason.length > 0);
  }
  const sudo = classifyInstallCommand('curl -LO https://example.invalid/a && sudo mv a /usr/local/bin/');
  assert.match(sudo.mode === 'manual' ? sudo.reason : '', /sudo|管理员/);
});

test('内置清单中每一项都有明确的安装方式，并随 CLI 商店下发', () => {
  const store = new CliScanner().getCachedCliStore();
  assert.equal(store.length, BUILTIN_CLI_LIST.length);
  for (const item of store) {
    const plan = classifyInstallCommand(item.installCommand);
    assert.equal(item.installMode, plan.mode, item.id);
    if (/\|\s*(?:ba|z)?sh\b|\biex\b|\bsudo\b/.test(item.installCommand)) assert.equal(item.installMode, 'manual', item.id);
  }
});

// exitAfterKill: 'never' matches a kill that drops the exit event; 'late' reports exit after the kill returns.
function fakeInstaller(options?: { timeoutMs?: number; exitAfterKill?: 'never' | 'late'; scanFails?: boolean }) {
  const spawned: SpawnPtyOptions[] = [];
  const killed: string[] = [];
  const pty = {
    spawnProcess: async (opts: SpawnPtyOptions) => { spawned.push(opts); return { id: opts.id!, mode: 'child-process', paused: false }; },
    kill: (id: string) => {
      killed.push(id);
      if (options?.exitAfterKill === 'late') setTimeout(() => spawned.find(s => s.id === id)?.onExit(0), 10);
      return true;
    },
  } as unknown as PtyManager;
  const scanCliTools = async () => { if (options?.scanFails) throw new Error('scan failed'); return []; };
  const scanner = { setInstallingProgress: () => {}, scanCliTools } as unknown as CliScanner;
  const installer = new CliInstaller(scanner, pty, options);
  const progress: CliInstallProgress[] = [];
  let completed = 0;
  const callbacks = { onProgress: (p: CliInstallProgress) => progress.push(p), onCompleted: () => { completed += 1; } };
  return { installer, spawned, killed, progress, callbacks, completedCount: () => completed };
}

test('内核拒绝执行只能手动安装的条目，不启动任何进程', async () => {
  const manual = BUILTIN_CLI_LIST.filter(def => classifyInstallCommand(def.installCommand).mode === 'manual');
  assert.ok(manual.length > 0);
  for (const def of manual) {
    const { installer, spawned, progress, callbacks } = fakeInstaller();
    await installer.installCli(def.id, callbacks);
    assert.equal(spawned.length, 0, def.id);
    assert.equal(progress.at(-1)?.status, 'FAILED');
    assert.match(progress.at(-1)?.logLine ?? '', /终端/);
    assert.equal(installer.isInstalling(def.id), false);
  }
});

test('包管理器安装直接启动包管理器本身，超时后停止进程', { timeout: 5000 }, async () => {
  const def = BUILTIN_CLI_LIST.find(d => d.id === 'claude')!;
  const ok = fakeInstaller();
  const done = ok.installer.installCli(def.id, ok.callbacks);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(ok.spawned.length, 1);
  if (process.platform !== 'win32') {
    assert.equal(ok.spawned[0].command, 'npm');
    assert.deepEqual(ok.spawned[0].args, ['install', '-g', '@anthropic-ai/claude-code']);
  }
  ok.spawned[0].onExit(0);
  await done;
  assert.equal(ok.progress.at(-1)?.status, 'COMPLETED');

  for (const exitAfterKill of ['never', 'late'] as const) {
    const slow = fakeInstaller({ timeoutMs: 20, exitAfterKill });
    await slow.installer.installCli(def.id, slow.callbacks);
    assert.deepEqual(slow.killed, [slow.spawned[0].id], exitAfterKill);
    assert.equal(slow.installer.isInstalling(def.id), false, exitAfterKill);
    // A late exit report (even code 0) must not add a second result or turn the timeout into success.
    await new Promise(resolve => setTimeout(resolve, 50));
    const finals = slow.progress.filter(p => p.status === 'FAILED' || p.status === 'COMPLETED');
    assert.equal(finals.length, 1, exitAfterKill);
    assert.equal(finals[0].status, 'FAILED', exitAfterKill);
    assert.match(finals[0].logLine ?? '', /超时/, exitAfterKill);
    assert.equal(slow.completedCount(), 1, exitAfterKill);
  }
});

// The kernel exits on any unhandled rejection (fatal-exit.ts): a failure while reporting the result
// of an install (here, the re-scan) must be logged, not left to reject a promise nobody awaits.
test('安装结束后的收尾出错只记录日志，不产生未处理的拒绝', { timeout: 5000 }, async (t) => {
  const unhandled: unknown[] = [];
  const onUnhandled = (reason: unknown) => { unhandled.push(reason); };
  process.on('unhandledRejection', onUnhandled);
  t.after(() => { process.off('unhandledRejection', onUnhandled); });
  // The failure is written to the kernel log under the home directory; keep it out of the real one.
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'cli-install-log-'));
  const saved = { HOME: process.env.HOME, USERPROFILE: process.env.USERPROFILE };
  process.env.HOME = process.env.USERPROFILE = home;
  t.after(() => {
    for (const [key, value] of Object.entries(saved)) { if (value === undefined) delete process.env[key]; else process.env[key] = value; }
    fs.rmSync(home, { recursive: true, force: true });
  });
  const def = BUILTIN_CLI_LIST.find(d => d.id === 'claude')!;
  for (const code of [0, 1]) {
    const run = fakeInstaller({ scanFails: true });
    const done = run.installer.installCli(def.id, run.callbacks);
    await new Promise(resolve => setImmediate(resolve));
    run.spawned[0].onExit(code);
    await done;
    assert.equal(run.installer.isInstalling(def.id), false, String(code));
  }
  await new Promise(resolve => setTimeout(resolve, 50));
  assert.deepEqual(unhandled, []);
});

test('真实进程管理器下安装超时也会结束并报告失败', { skip: process.platform === 'win32', timeout: 15000 }, async (t) => {
  // A stand-in "npm" on PATH that never finishes, so the real package manager is never run.
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'cli-install-timeout-'));
  const pidFile = path.join(dir, 'pid');
  fs.writeFileSync(path.join(dir, 'npm'), `#!/bin/sh\necho $$ > "${pidFile}"\nexec sleep 60\n`, { mode: 0o755 });
  const oldPath = process.env.PATH;
  process.env.PATH = `${dir}${path.delimiter}${oldPath ?? ''}`;
  t.after(() => {
    process.env.PATH = oldPath;
    try { process.kill(Number(fs.readFileSync(pidFile, 'utf8')), 'SIGKILL'); } catch { /* already gone */ }
    fs.rmSync(dir, { recursive: true, force: true });
  });

  const scanner = { setInstallingProgress: () => {}, scanCliTools: async () => [] } as unknown as CliScanner;
  const installer = new CliInstaller(scanner, new PtyManager(), { timeoutMs: 300 });
  const progress: CliInstallProgress[] = [];
  let completed = 0;
  const done = installer.installCli('claude', { onProgress: p => progress.push(p), onCompleted: () => { completed += 1; } });
  let guard: NodeJS.Timeout | undefined;
  const outcome = await Promise.race([
    done.then(() => 'settled'),
    new Promise(resolve => { guard = setTimeout(() => resolve('hung'), 5000); }),
  ]);
  clearTimeout(guard);
  assert.equal(outcome, 'settled');
  assert.ok(fs.existsSync(pidFile), 'stand-in npm should have started');
  assert.equal(installer.isInstalling('claude'), false);
  assert.equal(progress.at(-1)?.status, 'FAILED');
  assert.match(progress.at(-1)?.logLine ?? '', /超时/);
  assert.equal(completed, 1);
});
