import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';
import * as mac from '../scripts/package-mac.mjs';
import {
  findLocalRustKernelBinary,
  put,
  temporary,
  tinyApp,
  writeStandinKernelScript,
} from './mac-fixture.mjs';

test('临时 DMG 只读挂载后执行隔离安装，成功和拒绝旧版本后均卸载并清理', { skip: process.platform !== 'darwin' }, async (t) => {
  const dir = temporary(t);
  const app = join(dir, 'AgentFlagship.app');
  const dmg = join(dir, 'fixture.dmg');
  const local = join(dir, 'agentflagship-kernel');
  const wrongLocal = join(dir, 'wrong-kernel');

  const realBin = findLocalRustKernelBinary('darwin');
  const version = realBin ? mac.readKernelVersion(realBin) : '1.3.0';
  const standinScript = realBin ? undefined : writeStandinKernelScript(dir);
  const { kernelBin } = tinyApp(app, {
    version,
    kernelBin: realBin ?? undefined,
    standinScript,
  });

  mac.signApp(app);
  fs.copyFileSync(kernelBin, local);
  put(wrongLocal, 'tampered-kernel-binary');
  execFileSync('hdiutil', ['create', '-srcfolder', app, '-format', 'UDZO', '-volname', 'AgentFlagship Test', dmg]);

  const before = fs.readdirSync(dir);
  await mac.verifyImage(dmg, version, local);
  assert.deepEqual(fs.readdirSync(dir), before);
  await assert.rejects(mac.verifyImage(dmg, version, wrongLocal), /不符/);
  await assert.rejects(mac.verifyImage(dmg, version, local, 'abcdef1'), /镜像提交/);
  await assert.rejects(mac.verifyImage(dmg, '1.2.0', local), /版本/);
  assert.deepEqual(fs.readdirSync(dir), before);
});
