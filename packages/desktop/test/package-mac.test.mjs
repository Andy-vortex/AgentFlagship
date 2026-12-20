import assert from 'node:assert/strict';
import fs from 'node:fs';
import { join, resolve } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import test from 'node:test';
import * as mac from '../scripts/package-mac.mjs';
import {
  findLocalRustKernelBinary,
  put,
  temporary,
  tinyApp,
  writeStandinKernelScript,
} from './mac-fixture.mjs';

const desktopPkg = JSON.parse(fs.readFileSync(resolve(import.meta.dirname, '../package.json'), 'utf8'));

// signingTargets finds Mach-O binaries by their POSIX execute bits, which Windows does not keep,
// and it is only used to package for macOS.
const posixOnly = process.platform === 'win32'
  && 'depends on POSIX execute bits; signingTargets is only used for macOS packaging';

test('先签原生组件再签 framework、Helper 和主应用，包含 Rust 内核并忽略链接和其他平台文件', { skip: posixOnly }, (t) => {
  const root = temporary(t);
  const app = join(root, 'Sample.app');
  const helper = join(app, 'Contents/Frameworks/Helper.app');
  const framework = join(helper, 'Contents/Frameworks/Lib.framework');
  const binary = join(framework, 'Versions/A/Lib');
  const native = join(app, 'Contents/Resources/darwin/pty.node');
  const rustKernel = join(app, 'Contents/Resources/kernel-rs/agentflagship-kernel');
  put(binary, Buffer.from('cffaedfe', 'hex'));
  fs.chmodSync(binary, 0o755);
  put(native, Buffer.from('cafebabe', 'hex'));
  put(rustKernel, Buffer.from('cffaedfe', 'hex'));
  fs.chmodSync(rustKernel, 0o755);
  put(join(app, 'Contents/Resources/win/pty.node'), 'MZ');
  fs.symlinkSync('A', join(framework, 'Versions/Current'));
  fs.symlinkSync(root, join(app, 'external'));
  const targets = mac.signingTargets(app);
  assert.deepEqual(targets, [binary, framework, helper, native, rustKernel, app]);
});

test('校验文件与镜像名及内容绑定，镜像损坏时拒绝验包', async (t) => {
  const dmg = join(temporary(t), 'sample.dmg');
  put(dmg, 'abc');
  const line = await mac.checksumLine(dmg);
  assert.equal(line, 'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  sample.dmg\n');
  put(`${dmg}.sha256`, line);
  await mac.verifyChecksum(dmg);
  put(dmg, 'modified');
  await assert.rejects(mac.verifyChecksum(dmg), /SHA-256/);
});

test('读取 Rust 内核 --version 输出并拒绝非预期格式', () => {
  const realBin = findLocalRustKernelBinary();
  if (realBin) {
    assert.equal(mac.readKernelVersion(realBin), desktopPkg.version);
  }
  assert.throws(() => mac.readKernelVersion(process.execPath), /格式异常/);
});

test('备份 v1.2.0 样本，再用 Rust 内核打开升级副本，保留可回退并可读的旧库', async (t) => {
  const root = temporary(t);
  const realBin = findLocalRustKernelBinary();
  if (realBin) {
    await mac.rehearseUpgrade(root, realBin);
  } else {
    const script = writeStandinKernelScript(root);
    await mac.rehearseUpgrade(root, script, {
      spawnPlan: ({ args, env, cwd }) => ({ command: process.execPath, args: [script, ...args], env, cwd }),
    });
  }
  const backup = new DatabaseSync(join(root, 'backup.db'), { readOnly: true });
  try {
    assert.equal(backup.prepare('PRAGMA user_version').get().user_version, 4);
    assert.equal(backup.prepare('SELECT content FROM messages').get().content, '旧版历史消息');
    assert.equal(backup.prepare('SELECT COUNT(*) AS n FROM schema_migrations').get().n, 4);
  } finally {
    backup.close();
  }
  const restored = new DatabaseSync(join(root, 'restore.db'), { readOnly: true });
  try {
    assert.equal(restored.prepare('PRAGMA user_version').get().user_version, 4);
    assert.equal(restored.prepare('SELECT content FROM messages').get().content, '旧版历史消息');
  } finally {
    restored.close();
  }
});

test('迁移丢失历史记录时验收失败', async (t) => {
  const root = temporary(t);
  const script = writeStandinKernelScript(root);
  await assert.rejects(
    mac.rehearseUpgrade(root, script, {
      spawnPlan: ({ args, env, cwd }) => ({ command: process.execPath, args: [script, ...args], env, cwd }),
      extraEnv: { STANDIN_MODE: 'drop-messages' },
    }),
    /历史消息/,
  );
});

test('内核就绪前退出或非零退出时验收失败', async (t) => {
  const root1 = temporary(t);
  const script1 = writeStandinKernelScript(root1);
  await assert.rejects(
    mac.rehearseUpgrade(root1, script1, {
      spawnPlan: ({ args, env, cwd }) => ({ command: process.execPath, args: [script1, ...args], env, cwd }),
      extraEnv: { STANDIN_MODE: 'exit-early' },
    }),
    /就绪前退出/,
  );

  const root2 = temporary(t);
  const script2 = writeStandinKernelScript(root2);
  await assert.rejects(
    mac.rehearseUpgrade(root2, script2, {
      spawnPlan: ({ args, env, cwd }) => ({ command: process.execPath, args: [script2, ...args], env, cwd }),
      extraEnv: { STANDIN_MODE: 'bad-exit' },
    }),
    /未干净退出/,
  );
});

test('在临时小应用上验证真实 macOS 签名、版本和资源篡改检查', { skip: process.platform !== 'darwin' }, (t) => {
  const app = join(temporary(t), 'Sample.app');
  const { resources } = tinyApp(app, { version: '1.3.0' });
  mac.signApp(app);
  mac.verifyApp(app, '1.3.0');
  assert.throws(() => mac.verifyApp(app, '1.2.0'), /版本/);
  put(join(resources, 'ui/build-info.json'), '{"version":"1.2.0"}');
  assert.throws(() => mac.verifyApp(app, '1.3.0'), /codesign/);
  mac.signApp(app);
  assert.throws(() => mac.verifyApp(app, '1.3.0'), /版本/);
});
