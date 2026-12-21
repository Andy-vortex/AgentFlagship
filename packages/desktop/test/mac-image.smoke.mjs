import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';
import * as mac from '../scripts/package-mac.mjs';
import {
  put,
  requireLocalRustKernelBinary,
  temporary,
  tinyApp,
} from './mac-fixture.mjs';

test('临时 DMG 只读挂载后执行隔离安装，成功和拒绝旧版本后均卸载并清理', { skip: process.platform !== 'darwin' }, async (t) => {
  const dir = temporary(t);
  const imageRoot = join(dir, 'image-root');
  const app = join(imageRoot, 'AgentFlagship.app');
  const dmg = join(dir, 'fixture.dmg');
  const local = join(dir, 'agentflagship-kernel');
  const wrongLocal = join(dir, 'wrong-kernel');

  const realBin = requireLocalRustKernelBinary('darwin');
  const version = mac.readKernelVersion(realBin);
  const { kernelBin } = tinyApp(app, {
    version,
    kernelBin: realBin,
  });

  mac.signApp(app);
  fs.copyFileSync(kernelBin, local);
  put(wrongLocal, 'tampered-kernel-binary');
  // `hdiutil create -srcfolder` mounts and unmounts a scratch volume internally,
  // which intermittently fails with EBUSY on CI. `makehybrid -hfs` avoids
  // mounting but adds com.apple.FinderInfo to directories, failing `codesign --strict`.
  // `makehybrid -udf` neither mounts nor adds xattrs; it picks the output suffix itself,
  // so we locate the single new file in `dir` before converting to UDZO.
  const beforeHybrid = new Set(fs.readdirSync(dir));
  execFileSync('hdiutil', ['makehybrid', '-udf', '-udf-volume-name', 'AgentFlagship_Test', '-o', join(dir, 'fixture-raw'), imageRoot]);
  const made = fs.readdirSync(dir).filter((name) => !beforeHybrid.has(name));
  assert.equal(made.length, 1, `makehybrid should leave exactly one new file, got ${JSON.stringify(made)}`);
  execFileSync('hdiutil', ['convert', join(dir, made[0]), '-format', 'UDZO', '-o', dmg]);

  const before = fs.readdirSync(dir);
  await mac.verifyImage(dmg, version, local);
  assert.deepEqual(fs.readdirSync(dir), before);
  await assert.rejects(mac.verifyImage(dmg, version, wrongLocal), /不符/);
  await assert.rejects(mac.verifyImage(dmg, version, local, 'abcdef1'), /镜像提交/);
  await assert.rejects(mac.verifyImage(dmg, '1.2.0', local), /版本/);
  assert.deepEqual(fs.readdirSync(dir), before);
});
