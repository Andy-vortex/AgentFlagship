// Self-tests for scripts/verify-packaged-kernel.mjs (and prepareRustKernelBundle).
// Runs without a real packaged bundle or Rust binary by constructing fake directory
// layouts and driving a tiny inline Node stand-in kernel in a temporary directory.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import {
  kernelBinaryName,
  resolvePackagedLayout,
  verifyPackagedKernel,
} from './verify-packaged-kernel.mjs';
import {
  prepareRustKernelBundle,
} from '../packages/desktop/scripts/prepare-bundle.mjs';

const isWindows = process.platform === 'win32';

function makeTempDir(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'af-verify-pkg-test-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }));
  return dir;
}

function writeFakeBundle(baseDir, { subdir = 'kernel', includeBin = true, includeUi = true, executable = true, nested = '' } = {}) {
  const resDir = nested ? path.join(baseDir, nested) : baseDir;
  if (includeBin) {
    const binDir = path.join(resDir, subdir);
    fs.mkdirSync(binDir, { recursive: true });
    const binPath = path.join(binDir, kernelBinaryName());
    fs.writeFileSync(binPath, 'fake-binary', 'utf8');
    if (!isWindows) {
      fs.chmodSync(binPath, executable ? 0o755 : 0o644);
    }
  }
  if (includeUi) {
    const uiDir = path.join(resDir, 'ui');
    fs.mkdirSync(uiDir, { recursive: true });
    fs.writeFileSync(path.join(uiDir, 'index.html'), '<!doctype html><html><body>ok</body></html>', 'utf8');
  }
  return resDir;
}

function writeStandinKernelScript(dir) {
  const scriptPath = path.join(dir, 'standin-kernel.mjs');
  fs.writeFileSync(
    scriptPath,
    `
import { randomBytes } from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';

const argv = process.argv.slice(2);
const readyIdx = argv.indexOf('--ready-file');
const readyFile = readyIdx >= 0 ? argv[readyIdx + 1] : null;
const mode = process.env.STANDIN_MODE || 'ok';

if (mode === 'exit-early') {
  process.stderr.write('standin fatal error\\n');
  process.exit(2);
}

const home = process.env.HOME || process.env.USERPROFILE;
if (mode !== 'no-db') {
  const dataDir = path.join(home, '.agenthub');
  fs.mkdirSync(dataDir, { recursive: true });
  const db = new DatabaseSync(path.join(dataDir, 'history.db'));
  db.exec('PRAGMA user_version = 7;');
  db.close();
}

const token = randomBytes(32).toString('base64url');
const uiIndex = path.join(process.env.AGENT_OFFICE_UI_DIST, 'index.html');
const server = http.createServer((req, res) => {
  if (req.url === '/api/health') {
    if (req.headers.authorization === 'Bearer ' + token && mode !== 'bad-health') {
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ ok: true }));
      return;
    }
    res.writeHead(500, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ ok: false }));
    return;
  }
  if (req.url === '/') {
    const headers = { 'content-type': 'text/html; charset=utf-8' };
    if (mode !== 'no-csp') headers['content-security-policy'] = "default-src 'self'";
    res.writeHead(200, headers);
    res.end(fs.readFileSync(uiIndex, 'utf8'));
    return;
  }
  if (req.url === '/api/sessions') {
    res.writeHead(401, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ error: 'unauthorized' }));
    return;
  }
  res.writeHead(404);
  res.end();
});

server.listen(Number(process.env.PORT || 0), '127.0.0.1', () => {
  const addr = server.address();
  if (readyFile && mode !== 'no-ready') {
    const payload = { type: 'kernel-ready', port: addr.port, token };
    fs.writeFileSync(readyFile + '.tmp', JSON.stringify(payload));
    fs.renameSync(readyFile + '.tmp', readyFile);
  }
});

process.stdin.on('data', () => {});
process.stdin.on('end', () => {
  if (mode === 'bad-exit') process.exit(5);
  server.close();
  process.exit(0);
});
process.stdin.resume();
`,
    'utf8',
  );
  return scriptPath;
}

test('resolvePackagedLayout：缺少目录、缺二进制、缺 ui/index.html 都会报错', (t) => {
  const root = makeTempDir(t);
  assert.throws(() => resolvePackagedLayout(path.join(root, 'missing')), /目标目录不存在/);

  const noBin = path.join(root, 'no-bin');
  writeFakeBundle(noBin, { includeBin: false, includeUi: true });
  assert.throws(() => resolvePackagedLayout(noBin), /未找到打包后的 Rust 内核二进制/);

  const noUi = path.join(root, 'no-ui');
  writeFakeBundle(noUi, { includeBin: true, includeUi: false });
  assert.throws(() => resolvePackagedLayout(noUi), /未找到打包后的前端入口文件/);
});

test('resolvePackagedLayout：支持 bundle、unpacked/resources 与 macOS .app 三种布局', (t) => {
  const root = makeTempDir(t);

  const bundle = path.join(root, 'bundle');
  writeFakeBundle(bundle);
  assert.equal(resolvePackagedLayout(bundle).kernelSubdir, 'kernel');

  const unpacked = path.join(root, 'win-unpacked');
  writeFakeBundle(unpacked, { nested: 'resources' });
  assert.equal(resolvePackagedLayout(unpacked).resourcesDir, path.join(unpacked, 'resources'));

  const macDir = path.join(root, 'mac');
  writeFakeBundle(macDir, { nested: path.join('AgentFlagship.app', 'Contents', 'Resources') });
  assert.equal(
    resolvePackagedLayout(macDir).resourcesDir,
    path.join(macDir, 'AgentFlagship.app', 'Contents', 'Resources'),
  );
});

test('resolvePackagedLayout：POSIX 上二进制缺可执行权限时报错', { skip: isWindows && 'Windows does not use POSIX X_OK permission bits' }, (t) => {
  const root = makeTempDir(t);
  const bundle = path.join(root, 'no-exec');
  writeFakeBundle(bundle, { executable: false });
  assert.throws(() => resolvePackagedLayout(bundle), /缺少可执行权限/);
});

test('verifyPackagedKernel：假 bundle + 替身内核全流程通过，异常情况均明确报错', async (t) => {
  const root = makeTempDir(t);
  const bundle = path.join(root, 'bundle');
  writeFakeBundle(bundle);
  const standin = writeStandinKernelScript(root);
  const spawnPlan = ({ args, env, cwd }) => ({
    command: process.execPath,
    args: [standin, ...args],
    env,
    cwd,
  });

  const ok = await verifyPackagedKernel(bundle, { spawnPlan });
  assert.equal(ok.exitCode, 0);
  assert.equal(ok.schemaVersion, 7);
  assert.ok(ok.port > 0);

  await assert.rejects(
    verifyPackagedKernel(bundle, { spawnPlan, extraEnv: { STANDIN_MODE: 'exit-early' } }),
    /在就绪前退出（code=2/,
  );
  await assert.rejects(
    verifyPackagedKernel(bundle, { spawnPlan, extraEnv: { STANDIN_MODE: 'bad-health' } }),
    /\/api\/health 返回非 200/,
  );
  await assert.rejects(
    verifyPackagedKernel(bundle, { spawnPlan, extraEnv: { STANDIN_MODE: 'no-csp' } }),
    /缺少 Content-Security-Policy/,
  );
  await assert.rejects(
    verifyPackagedKernel(bundle, { spawnPlan, extraEnv: { STANDIN_MODE: 'bad-exit' } }),
    /未干净退出（code=5/,
  );
  await assert.rejects(
    verifyPackagedKernel(bundle, { spawnPlan, extraEnv: { STANDIN_MODE: 'no-db' } }),
    /未生成 history\.db/,
  );
});

test('prepareRustKernelBundle：调用 cargo build --release --locked 并拷贝二进制，失败不静默跳过', (t) => {
  const root = makeTempDir(t);
  const outDir = path.join(root, 'bundle', 'kernel');
  const binName = kernelBinaryName();
  const builtPath = path.join(root, 'target', 'release', binName);

  const calls = [];
  const result = prepareRustKernelBundle({
    repoRoot: root,
    outDir,
    target: '',
    env: {},
    runCmd: (cmd, args, cwd) => {
      calls.push({ cmd, args, cwd });
      fs.mkdirSync(path.dirname(builtPath), { recursive: true });
      fs.writeFileSync(builtPath, 'rust-release-binary', 'utf8');
    },
  });

  assert.deepEqual(calls, [
    { cmd: 'cargo', args: ['build', '--release', '--locked', '-p', 'agentflagship-kernel'], cwd: root },
  ]);
  assert.equal(result.dstBin, path.join(outDir, binName));
  assert.equal(fs.readFileSync(result.dstBin, 'utf8'), 'rust-release-binary');

  // Where cargo builds when CARGO_TARGET_DIR says so.
  const elsewhere = path.join(root, 'kept build');
  fs.mkdirSync(path.join(elsewhere, 'release'), { recursive: true });
  fs.writeFileSync(path.join(elsewhere, 'release', binName), 'kept', 'utf8');
  const kept = prepareRustKernelBundle({ repoRoot: root, outDir, target: '', env: { CARGO_TARGET_DIR: elsewhere }, runCmd: () => {} });
  assert.equal(fs.readFileSync(kept.dstBin, 'utf8'), 'kept');

  assert.throws(
    () => prepareRustKernelBundle({
      repoRoot: root,
      outDir,
      target: '',
      runCmd: () => { throw new Error('cargo build failed'); },
    }),
    /cargo build failed/,
  );
});
