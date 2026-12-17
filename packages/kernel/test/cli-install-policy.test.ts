import assert from 'node:assert/strict';
import test from 'node:test';
import type { CliInstallProgress } from '@agent-office/shared';
import type { PtyManager, SpawnPtyOptions } from '../src/pty/pty-manager.js';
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

function fakeInstaller(options?: { timeoutMs?: number }) {
  const spawned: SpawnPtyOptions[] = [];
  const killed: string[] = [];
  const pty = {
    spawnProcess: async (opts: SpawnPtyOptions) => { spawned.push(opts); return { id: opts.id!, mode: 'child-process', paused: false }; },
    kill: (id: string) => { killed.push(id); spawned.find(s => s.id === id)?.onExit(143); return true; },
  } as unknown as PtyManager;
  const scanner = { setInstallingProgress: () => {}, scanCliTools: async () => [] } as unknown as CliScanner;
  const installer = new CliInstaller(scanner, pty, options);
  const progress: CliInstallProgress[] = [];
  const callbacks = { onProgress: (p: CliInstallProgress) => progress.push(p), onCompleted: () => {} };
  return { installer, spawned, killed, progress, callbacks };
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

test('包管理器安装直接启动包管理器本身，超时后停止进程', async () => {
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

  const slow = fakeInstaller({ timeoutMs: 20 });
  await slow.installer.installCli(def.id, slow.callbacks);
  assert.deepEqual(slow.killed, [slow.spawned[0].id]);
  assert.equal(slow.progress.at(-1)?.status, 'FAILED');
  assert.match(slow.progress.at(-1)?.logLine ?? '', /超时/);
  assert.equal(slow.installer.isInstalling(def.id), false);
});
