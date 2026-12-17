import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { PROTOCOL_VERSION } from '@agent-office/shared';
import { readyFileFromArgv, writeReadyFile } from '../src/ready-file.js';

const kernelDir = path.dirname(path.dirname(fileURLToPath(import.meta.url)));

test('ready file: --ready-file <path> is read from argv, other forms are ignored', () => {
  assert.equal(readyFileFromArgv(['node', 'index.ts', '--ready-file', '/x/ready.json']), '/x/ready.json');
  assert.equal(readyFileFromArgv(['node', 'index.ts', '--ready-file=/x/ready.json']), '/x/ready.json');
  assert.equal(readyFileFromArgv(['node', 'index.ts']), undefined);
  assert.equal(readyFileFromArgv(['node', 'index.ts', '--ready-file']), undefined);
  assert.equal(readyFileFromArgv(['node', 'index.ts', '--ready-file', '--dev-ui']), undefined);
});

test('ready file: written whole through a rename, owner-only, replacing an old file', t => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'af-ready-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const file = path.join(dir, 'ready.json');
  writeFileSync(file, 'stale');
  const message = { type: 'kernel-ready', port: 4321, token: 'a'.repeat(43) } as const;
  writeReadyFile(file, message);
  assert.deepEqual(JSON.parse(readFileSync(file, 'utf8')), message);
  assert.deepEqual(readdirSync(dir), ['ready.json'], 'no temporary file is left behind');
  if (process.platform !== 'win32') assert.equal(statSync(file).mode & 0o777, 0o600);
  assert.throws(() => writeReadyFile(path.join(dir, 'missing', 'ready.json'), message));
});

test('ready file: the kernel process writes the IPC ready message to --ready-file once listening', { timeout: 60_000 }, async t => {
  const root = mkdtempSync(path.join(os.tmpdir(), 'af-ready-kernel-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const home = path.join(root, 'home');
  const workspace = path.join(root, 'project');
  const bin = path.join(root, 'bin');
  for (const dir of [home, workspace, bin]) mkdirSync(dir);
  const readyFile = path.join(root, 'ready.json');
  // PATH holds only the node binary's folder (and git's on POSIX), so no real AI CLI is found.
  const PATH = [bin, path.dirname(process.execPath)].join(path.delimiter);
  const child = spawn(process.execPath, ['--import', 'tsx', 'src/index.ts', '--ready-file', readyFile], {
    cwd: kernelDir,
    env: { PATH, HOME: home, USERPROFILE: home, PORT: '0', AGENT_OFFICE_WORKSPACE: workspace,
      SYSTEMROOT: process.env.SYSTEMROOT, TEMP: process.env.TEMP, TMP: process.env.TMP },
    stdio: ['ignore', 'pipe', 'pipe', 'ipc'],
  });
  let output = '';
  child.stdout!.on('data', b => { output += b; });
  child.stderr!.on('data', b => { output += b; });
  const ipc = new Promise<unknown>(resolve => child.once('message', resolve));
  t.after(() => { if (child.exitCode === null) child.kill(); });
  const message = await ipc;
  assert.ok(existsSync(readyFile), 'ready file exists by the time the IPC message arrives\n' + output);
  const written = JSON.parse(readFileSync(readyFile, 'utf8'));
  assert.deepEqual(written, message);
  assert.equal(written.type, 'kernel-ready');
  assert.match(written.token, /^[A-Za-z0-9_-]{43}$/);
  if (process.platform !== 'win32') assert.equal(statSync(readyFile).mode & 0o777, 0o600);
  const base = 'http://127.0.0.1:' + written.port;
  const health = await fetch(base + '/api/health', { headers: { Authorization: 'Bearer ' + written.token } });
  assert.equal(health.status, 200);
  const body = await health.json();
  assert.equal(body.ok, true);
  assert.equal(body.protocolVersion, PROTOCOL_VERSION);
  assert.ok(Number.isInteger(PROTOCOL_VERSION) && PROTOCOL_VERSION >= 1);
  const exited = new Promise(resolve => child.once('exit', resolve));
  child.disconnect();
  await exited;
});
