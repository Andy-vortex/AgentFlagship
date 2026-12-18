import assert from 'node:assert/strict';
import fs from 'node:fs';
import { join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import test from 'node:test';
import * as kernel from '../../kernel/src/db/database.ts';
import * as mac from '../scripts/package-mac.mjs';
import { temporary, put, tinyApp } from './mac-fixture.mjs';

// signingTargets finds Mach-O binaries by their POSIX execute bits, which Windows does not keep,
// and it is only used to package for macOS.
const posixOnly = process.platform === 'win32'
  && 'depends on POSIX execute bits; signingTargets is only used for macOS packaging';

test('先签原生组件再签 framework、Helper 和主应用，忽略链接和其他平台文件', { skip: posixOnly }, (t) => {
  const root = temporary(t);
  const app = join(root, 'Sample.app');
  const helper = join(app, 'Contents/Frameworks/Helper.app');
  const framework = join(helper, 'Contents/Frameworks/Lib.framework');
  const binary = join(framework, 'Versions/A/Lib');
  const native = join(app, 'Contents/Resources/darwin/pty.node');
  put(binary, Buffer.from('cffaedfe', 'hex'));
  fs.chmodSync(binary, 0o755);
  put(native, Buffer.from('cafebabe', 'hex'));
  put(join(app, 'Contents/Resources/win/pty.node'), 'MZ');
  fs.symlinkSync('A', join(framework, 'Versions/Current'));
  fs.symlinkSync(root, join(app, 'external'));
  const targets = mac.signingTargets(app);
  assert.deepEqual(targets, [binary, framework, helper, native, app]);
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

test('备份 v1.2.0 样本，再用内核打开升级副本，保留可回退并可读的旧库', async (t) => {
  const root = temporary(t);
  await mac.rehearseUpgrade(root, kernel);
  const db = new DatabaseSync(join(root, 'backup.db'), { readOnly: true });
  try {
    assert.equal(kernel.getDatabaseSchemaVersion(db), 4);
    assert.equal(db.prepare('SELECT content FROM messages').get().content, '旧版历史消息');
    assert.equal(db.prepare('SELECT COUNT(*) AS n FROM schema_migrations').get().n, 4);
  } finally {
    db.close();
  }
});

test('迁移丢失历史记录时验收失败', async (t) => {
  const root = temporary(t);
  await assert.rejects(mac.rehearseUpgrade(root, {
    ...kernel,
    initDatabase(path) {
      const db = kernel.initDatabase(path);
      db.exec('DELETE FROM messages');
      return db;
    },
  }), /历史消息/);
});

test('在临时小应用上验证真实 macOS 签名、版本和资源篡改检查', { skip: process.platform !== 'darwin' }, (t) => {
  const app = join(temporary(t), 'Sample.app');
  tinyApp(app);
  const resources = join(app, 'Contents/Resources');
  mac.signApp(app);
  mac.verifyApp(app, '1.3.0');
  assert.throws(() => mac.verifyApp(app, '1.2.0'), /版本/);
  put(join(resources, 'ui/build-info.json'), '{"version":"1.2.0"}');
  assert.throws(() => mac.verifyApp(app, '1.3.0'), /codesign/);
  mac.signApp(app);
  assert.throws(() => mac.verifyApp(app, '1.3.0'), /版本/);
});
