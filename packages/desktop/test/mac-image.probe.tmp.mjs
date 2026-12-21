// TEMPORARY probe, lives only on a throwaway branch and is never merged.
// Builds the mac image fixture in several ways and runs the product's verifyImage
// (positive path) on each, printing PASS/FAIL with full output. It never asserts on
// a candidate's result, so read the PROBE-SUMMARY lines, not the step colour.
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';
import * as mac from '../scripts/package-mac.mjs';
import { requireLocalRustKernelBinary, temporary, tinyApp } from './mac-fixture.mjs';

const N = 2;
const APP = 'AgentFlagship.app';
const VOL = 'AgentFlagship Test';
const MOUNT_WORDS = /attach|mount|detach|eject|newfs|DIHLDiskImage/i;

function hdiutil(args, tag) {
  const r = spawnSync('hdiutil', args, { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 });
  if (tag) {
    const lines = `${r.stdout ?? ''}\n${r.stderr ?? ''}`.split('\n').filter(line => MOUNT_WORDS.test(line));
    for (const line of lines.slice(0, 40)) console.log(`  [${tag}] ${line.trim()}`);
  }
  if (r.error) throw r.error;
  if (r.status !== 0) {
    const error = new Error(`hdiutil ${args.join(' ')} exited ${r.status}`);
    error.stdout = r.stdout;
    error.stderr = r.stderr;
    throw error;
  }
}

function treeBytes(path) {
  const stat = fs.lstatSync(path);
  if (!stat.isDirectory()) return stat.size;
  return fs.readdirSync(path).reduce((sum, name) => sum + treeBytes(join(path, name)), 0);
}

function hybrid(fsArgs) {
  return (root, dir, dmg) => {
    const before = new Set(fs.readdirSync(dir));
    hdiutil(['makehybrid', ...fsArgs, '-o', join(dir, 'raw'), root]);
    const made = fs.readdirSync(dir).filter((name) => !before.has(name));
    console.log(`PROBE hybrid-output ${JSON.stringify(made)}`);
    if (made.length !== 1) throw new Error(`makehybrid left ${made.length} new files: ${JSON.stringify(made)}`);
    hdiutil(['convert', join(dir, made[0]), '-format', 'UDZO', '-o', dmg]);
  };
}

function blank(fsType, tag) {
  return (root, dir, dmg) => {
    const rw = join(dir, 'rw.dmg');
    // Named .verify-* so temporary() keeps the directory if the volume stays mounted.
    const mnt = join(dir, '.verify-probe-mnt');
    const megabytes = Math.ceil(treeBytes(root) / 1048576 * 1.5) + 64;
    hdiutil(['create', '-verbose', '-size', `${megabytes}m`, '-fs', fsType, '-volname', VOL, rw], tag);
    fs.mkdirSync(mnt);
    hdiutil(['attach', rw, '-nobrowse', '-noautoopen', '-noverify', '-mountpoint', mnt]);
    try {
      fs.writeFileSync(join(mnt, '.metadata_never_index'), '');
      execFileSync('ditto', [join(root, APP), join(mnt, APP)]);
    } finally {
      hdiutil(['detach', mnt]);
    }
    hdiutil(['convert', rw, '-format', 'UDZO', '-o', dmg]);
  };
}

const candidates = [
  ['C0-create-srcfolder', (root, _dir, dmg) =>
    hdiutil(['create', '-verbose', '-srcfolder', join(root, APP), '-format', 'UDZO', '-volname', VOL, dmg], 'C0')],
  ['C1-makehybrid-hfs', hybrid(['-hfs', '-hfs-volume-name', VOL])],
  ['C2-makehybrid-iso-joliet', hybrid(['-iso', '-joliet', '-default-volume-name', 'AgentFlagship_Test'])],
  ['C3-makehybrid-udf', hybrid(['-udf', '-udf-volume-name', 'AgentFlagship_Test'])],
  ['C6-makehybrid-iso-joliet-udf', hybrid(['-iso', '-joliet', '-udf', '-default-volume-name', 'AgentFlagship_Test'])],
  ['C4-blank-hfsplus-own-mount', blank('HFS+', 'C4')],
  ['C5-blank-apfs-own-mount', blank('APFS', 'C5')],
];

test('PROBE mac image fixture builders (temporary, do not merge)', { skip: process.platform !== 'darwin' }, async (t) => {
  const base = temporary(t);
  const root = join(base, 'image-root');
  const realBin = requireLocalRustKernelBinary('darwin');
  const version = mac.readKernelVersion(realBin);
  const { kernelBin } = tinyApp(join(root, APP), { version, kernelBin: realBin });
  mac.signApp(join(root, APP));
  const local = join(base, 'agentflagship-kernel');
  fs.copyFileSync(kernelBin, local);

  const summary = [];
  for (const [name, build] of candidates) {
    for (let i = 1; i <= N; i += 1) {
      const dir = temporary(t);
      const dmg = join(dir, 'fixture.dmg');
      const started = Date.now();
      let stage = 'build';
      try {
        build(root, dir, dmg);
        stage = 'verifyImage';
        await mac.verifyImage(dmg, version, local);
        summary.push(`${name} #${i} PASS ${Date.now() - started}ms`);
        console.log(`PROBE ${name} #${i} PASS ${Date.now() - started}ms`);
      } catch (error) {
        summary.push(`${name} #${i} FAIL at ${stage}`);
        console.log(`PROBE ${name} #${i} FAIL at ${stage} ${Date.now() - started}ms`);
        console.log(`  message: ${error?.message}`);
        console.log(`  stdout: ${String(error?.stdout ?? '')}`);
        console.log(`  stderr: ${String(error?.stderr ?? '')}`);
      }
    }
  }
  for (const line of summary) console.log(`PROBE-SUMMARY ${line}`);
});
