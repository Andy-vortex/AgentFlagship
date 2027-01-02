import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import {
  DEFAULT_FILE_SECONDS,
  FILE_SECONDS,
  FILE_TIMEOUT_MULTIPLIER,
  MAX_FILE_TIMEOUT_SECONDS,
  MIN_FILE_TIMEOUT_SECONDS,
  PLATFORM_RULES,
  TIMEOUT_DIAGNOSTIC_LINES,
  fileTimeoutSeconds,
  formatTimeoutDiagnostics,
  listSuiteFiles,
  parseShard,
  resolveFileTimeoutMs,
  runCommandWithTimeout,
  shardFiles,
  shardParts,
  snapshotConformanceDirs,
  sudoProblem,
} from './kernel-rs.mjs';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const listed = listSuiteFiles(path.join(root, 'packages', 'kernel-conformance'));

function assertExactCover(files, count, weights) {
  const parts = Array.from({ length: count }, (_, i) => shardFiles(files, i + 1, count, weights));
  const all = parts.flat();
  assert.equal(all.length, files.length, `n=${count}: a file is in more than one part or in none`);
  assert.deepEqual([...all].sort(), [...files].sort(), `n=${count}: parts do not hold exactly the listed files`);
  for (const part of parts) {
    // Each part keeps the order of the list.
    assert.deepEqual(part, files.filter(f => part.includes(f)));
  }
  return parts;
}

test('the parts of the real list cover every file exactly once for n = 1..8', () => {
  assert.ok(listed.length > 0);
  for (let n = 1; n <= 8; n++) assertExactCover(listed, n);
});

test('one part is the whole list in its order', () => {
  assert.deepEqual(shardFiles(listed, 1, 1), listed);
});

test('files missing from the weight table still run, with the default weight', () => {
  const files = [...listed, 'brand-new-a.test.ts', 'brand-new-b.test.ts', 'zz-new.test.ts'];
  for (let n = 1; n <= 6; n++) assertExactCover(files, n);
  const parts = shardParts(['new.test.ts'], 2, {});
  assert.deepEqual(parts.map(p => p.files), [['new.test.ts'], []]);
  assert.equal(parts[0].seconds, DEFAULT_FILE_SECONDS);
});

test('random lists and weights are covered exactly once for n = 1..6', () => {
  let seed = 12345;
  const random = () => (seed = (seed * 1103515245 + 12345) % 2147483648) / 2147483648;
  for (let round = 0; round < 200; round++) {
    const size = Math.floor(random() * 40);
    const files = Array.from({ length: size }, (_, i) => `f${i}-${Math.floor(random() * 1000)}.test.ts`);
    const weights = Object.fromEntries(files.filter(() => random() < 0.7).map(f => [f, Math.floor(random() * 5) * 10]));
    for (let n = 1; n <= 6; n++) assertExactCover(files, n, weights);
  }
});

test('more parts than files leaves the extra parts empty, still covering every file', () => {
  const parts = assertExactCover(['a.test.ts', 'b.test.ts'], 5, {});
  assert.equal(parts.filter(p => p.length === 0).length, 3);
});

test('parts are balanced by time, not by number of files', () => {
  const weights = { 'big.test.ts': 100, 'a.test.ts': 10, 'b.test.ts': 10, 'c.test.ts': 10, 'd.test.ts': 10 };
  const files = Object.keys(weights);
  const parts = shardParts(files, 2, weights);
  assert.deepEqual(parts.map(p => p.files), [['big.test.ts'], ['a.test.ts', 'b.test.ts', 'c.test.ts', 'd.test.ts']]);
  // On the real table no part of a 4-way split is more than the largest file over the ideal.
  const real = shardParts(listed, 4);
  const total = real.reduce((s, p) => s + p.seconds, 0);
  const largest = Math.max(...listed.map(f => FILE_SECONDS[f] ?? DEFAULT_FILE_SECONDS));
  for (const p of real) assert.ok(p.seconds <= total / 4 + largest, JSON.stringify(real));
});

test('the split depends only on names and weights', () => {
  const reversed = [...listed].reverse();
  for (let n = 1; n <= 6; n++) {
    for (let i = 1; i <= n; i++) {
      assert.deepEqual([...shardFiles(reversed, i, n)].sort(), [...shardFiles(listed, i, n)].sort());
    }
  }
});

test('--shard values', () => {
  assert.deepEqual(parseShard('1/1'), { index: 1, count: 1 });
  assert.deepEqual(parseShard('3/4'), { index: 3, count: 4 });
  for (const bad of ['0/2', '3/2', '1/0', '1', 'a/b', '', undefined, '-1/2', '1/2/3']) {
    assert.throws(() => parseShard(bad), /--shard/, String(bad));
  }
});

test('the script refuses a bad --shard and --shard with --only before building anything', () => {
  const script = path.join(root, 'scripts', 'kernel-rs.mjs');
  const bad = spawnSync(process.execPath, [script, '--shard', '5/4'], { encoding: 'utf8' });
  assert.equal(bad.status, 1);
  assert.match(bad.stderr, /--shard wants/);
  const both = spawnSync(process.execPath, [script, '--shard', '1/2', '--only', 'access.test.ts'], { encoding: 'utf8' });
  assert.equal(both.status, 1);
  assert.match(both.stderr, /do not go together/);
});

test('--only with a name that is no file of the suite fails instead of running nothing', () => {
  const script = path.join(root, 'scripts', 'kernel-rs.mjs');
  for (const name of ['access', 'nothing.test.ts']) {
    const run = spawnSync(process.execPath, [script, '--skip-build', '--only', name], { encoding: 'utf8' });
    assert.equal(run.status, 1, name);
    assert.match(run.stderr, /there is no/);
  }
});

test('fileTimeoutSeconds applies floor, multiplier, fallback, and ceiling', () => {
  assert.equal(fileTimeoutSeconds('shutdown-idle-connection.test.ts'), MIN_FILE_TIMEOUT_SECONDS);
  assert.equal(fileTimeoutSeconds('flow-checkpoint.test.ts'), FILE_SECONDS['flow-checkpoint.test.ts'] * FILE_TIMEOUT_MULTIPLIER);
  assert.equal(fileTimeoutSeconds('unlisted-new.test.ts'), DEFAULT_FILE_SECONDS * FILE_TIMEOUT_MULTIPLIER);
  assert.equal(fileTimeoutSeconds('huge.test.ts', { 'huge.test.ts': 600 }), MAX_FILE_TIMEOUT_SECONDS);
  for (const file of listed) {
    const limit = fileTimeoutSeconds(file);
    assert.ok(limit >= MIN_FILE_TIMEOUT_SECONDS && limit <= MAX_FILE_TIMEOUT_SECONDS, `${file}: ${limit}`);
  }
});

test('runCommandWithTimeout returns normal output when the command finishes before the limit', async () => {
  const res = await runCommandWithTimeout(process.execPath, ['-e', 'console.log("hello-ok")'], { timeoutMs: 10_000 });
  assert.equal(res.timedOut, false);
  assert.equal(res.status, 0);
  assert.match(res.output, /hello-ok/);
});

test('runCommandWithTimeout terminates a hanging child process tree and resolves as timedOut', async t => {
  // The runner's clock stands still until the whole tree is up, then jumps past the limit: how long a busy
  // machine takes to start two node processes does not matter.
  const { setTimeout: realSetTimeout, clearTimeout: realClearTimeout } = globalThis;
  const dir = mkdtempSync(path.join(os.tmpdir(), 'af-kernel-rs-tree-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const upFile = path.join(dir, 'tree-is-up');
  t.mock.timers.enable({ apis: ['setTimeout'] });
  // Spawn a parent that spawns a long-lived child holding stdout open, then both sleep. The child itself says it
  // runs, and only once the parent's line is in the pipe.
  const script = [
    "const { spawn } = require('node:child_process');",
    "const ch = spawn(process.execPath, ['-e', 'process.send(1); setInterval(() => {}, 60000)'], { stdio: ['ignore', 'inherit', 'inherit', 'ipc'], windowsHide: true });",
    "ch.once('message', () => process.stdout.write('CHILD_PID=' + ch.pid + '\\n', () => require('node:fs').writeFileSync(process.argv[1], '')));",
    'setInterval(() => {}, 60000);',
  ].join(' ');
  const running = runCommandWithTimeout(process.execPath, ['-e', script, upFile], { timeoutMs: 1_500 });
  const hangGuard = Date.now() + 120_000; // only against a hang; starting takes well under a second
  while (!existsSync(upFile)) {
    assert.ok(Date.now() < hangGuard, 'the process tree never came up');
    await new Promise(r => realSetTimeout(r, 20));
  }
  // The line reached the pipe before the file appeared; let the event loop hand it to the runner.
  for (let i = 0; i < 2; i++) await new Promise(r => setImmediate(r));
  t.mock.timers.tick(1_499);
  // Half a second for a wrong early stop to show; a slow machine can only make this look longer, not fail.
  const early = await Promise.race([running, new Promise(r => realSetTimeout(r, 500, 'still running'))]);
  assert.equal(early, 'still running', 'nothing is stopped before the limit');
  const startedAt = Date.now();
  t.mock.timers.tick(1);
  // The runner's own 5 s fallback, should the kill not end the parent, also runs on the stopped clock.
  const fallback = realSetTimeout(() => t.mock.timers.tick(5_000), 5_000);
  const res = await running;
  realClearTimeout(fallback);
  t.mock.timers.reset();
  const elapsedMs = Date.now() - startedAt;
  assert.equal(res.timedOut, true);
  assert.ok(elapsedMs < 15_000, `expected prompt cleanup after timeout, took ${elapsedMs}ms`);
  const match = /CHILD_PID=(\d+)/.exec(res.output);
  assert.ok(match, 'captured child pid before timeout: ' + res.output);
  const childPid = Number(match[1]);
  // Give the OS a brief moment to reap the killed grandchild.
  const deadline = Date.now() + 5_000;
  let alive = true;
  while (Date.now() < deadline) {
    try {
      process.kill(childPid, 0);
      await new Promise(r => setTimeout(r, 100));
    } catch {
      alive = false;
      break;
    }
  }
  assert.equal(alive, false, `grandchild pid ${childPid} should be terminated with the process tree`);
});

test('runner reports TIMEOUT on a hanging test file, continues to the next passing file, and exits 1', t => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'af-kernel-rs-timeout-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  writeFileSync(path.join(dir, 'package.json'), JSON.stringify({ type: 'module' }));
  mkdirSync(path.join(dir, 'test'), { recursive: true });
  writeFileSync(
    path.join(dir, 'test', '01-hang.test.ts'),
    "import test from 'node:test';\ntest('hangs forever', async () => { await new Promise(() => { setInterval(() => {}, 60_000); }); });\n",
  );
  writeFileSync(
    path.join(dir, 'test', '02-pass.test.ts'),
    "import assert from 'node:assert/strict';\nimport test from 'node:test';\ntest('passes normally', () => { assert.equal(1 + 1, 2); });\n",
  );
  const script = path.join(root, 'scripts', 'kernel-rs.mjs');
  const childEnv = { ...process.env };
  delete childEnv.NODE_TEST_CONTEXT;
  const res = spawnSync(
    process.execPath,
    [script, '--skip-build', '--bin', process.execPath, '--suite-dir', dir, '--file-timeout-ms', '01-hang.test.ts=1500'],
    { encoding: 'utf8', env: childEnv, timeout: 30_000, windowsHide: true },
  );
  assert.equal(res.status, 1, `expected exit 1, got ${res.status}\nstdout:\n${res.stdout}\nstderr:\n${res.stderr}`);
  assert.match(res.stdout, /^TIMEOUT\s+01-hang\.test\.ts: timed out after/m);
  assert.match(res.stdout, /^ok\s+02-pass\.test\.ts \(tests 1, pass 1, fail 0, skipped 0, exit 0\)/m);
});

test('what a system may leave out is this and no more', () => {
  // P1 to P3 run on every Mac and every Linux. The last two files hold the end of a killed kernel's
  // processes: macOS once left that out, and may not any more.
  assert.deepEqual(PLATFORM_RULES, {
    'flow-containment-posix.test.ts': { platforms: ['linux', 'darwin'] },
    'flow-containment-windows.test.ts': { platforms: ['win32'] },
    'flow-local-folder-posix.test.ts': { platforms: ['linux', 'darwin'] },
    'flow-local-folder-posix-links.test.ts': { platforms: ['linux', 'darwin'] },
    'flow-local-folder-windows.test.ts': { platforms: ['win32'] },
    'flow-local-folder-windows-case.test.ts': { platforms: ['win32'] },
    'flow-local-folder-windows-files.test.ts': { platforms: ['win32'] },
    'flow-local-folder-windows-names.test.ts': { platforms: ['win32'] },
    'flow-long-prompt.test.ts': { platforms: ['win32'] },
    'flow-containment.test.ts': { allowSkippedByPlatform: { darwin: 0 } },
    'flow-pause.test.ts': { allowSkippedByPlatform: { darwin: 0 } },
  });
});

test('a machine that cannot do sudo without a password fails with the reason, and runs nothing', t => {
  const asked = [];
  const problem = (platform, value, result) => sudoProblem({ platform, env: { AO_TEST_SUDO: value }, spawn: (...call) => { asked.push(call.slice(0, 2)); return result; } });
  const refused = { status: 1, stderr: 'sudo: a password is required\n' };
  assert.match(problem('darwin', '1', refused), /P3 and D1.*`sudo -n true`.*: sudo: a password is required$/);
  assert.match(problem('linux', '1', { status: null, error: new Error('spawnSync sudo ENOENT') }), /ENOENT$/);
  assert.equal(problem('darwin', '1', { status: 0 }), undefined);
  assert.deepEqual(asked, Array(3).fill(['sudo', ['-n', 'true']]));
  // Not asked for, or no such tests on this system.
  assert.deepEqual([problem('darwin', '', refused), problem('win32', '1', refused), asked.length], [undefined, undefined, 3]);

  // main() asks before it builds or runs anything. The run below shows it, but not on Windows.
  const source = readFileSync(path.join(root, 'scripts', 'kernel-rs.mjs'), 'utf8').replaceAll('\r\n', '\n');
  assert.match(source, /\n {2}const problem = sudoProblem\(\);\n {2}if \(problem\) \{\n {4}console\.error\(problem\);\n {4}process\.exit\(1\);\n {2}\}\n\n {2}if \(!skipBuild /);

  if (process.platform === 'win32') return;
  const dir = mkdtempSync(path.join(os.tmpdir(), 'af-kernel-rs-sudo-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  mkdirSync(path.join(dir, 'test'));
  mkdirSync(path.join(dir, 'bin'));
  writeFileSync(path.join(dir, 'package.json'), JSON.stringify({ type: 'module' }));
  writeFileSync(path.join(dir, 'test', '01-pass.test.ts'), "import test from 'node:test';\ntest('runs', () => {});\n");
  const run = code => {
    writeFileSync(path.join(dir, 'bin', 'sudo'), `#!/bin/sh\necho no password for you >&2\nexit ${code}\n`);
    chmodSync(path.join(dir, 'bin', 'sudo'), 0o755);
    const env = { ...process.env, AO_TEST_SUDO: '1', PATH: path.join(dir, 'bin') + path.delimiter + process.env.PATH };
    delete env.NODE_TEST_CONTEXT;
    return spawnSync(process.execPath, [path.join(root, 'scripts', 'kernel-rs.mjs'), '--skip-build', '--bin', process.execPath, '--suite-dir', dir],
      { encoding: 'utf8', env, timeout: 30_000 });
  };
  const bad = run(1);
  assert.equal(bad.status, 1);
  assert.match(bad.stderr, /no password for you/);
  assert.doesNotMatch(bad.stdout, /01-pass/);
  const good = run(0);
  assert.equal(good.status, 0, good.stdout + good.stderr);
});

test('a per-file timeout applies to that file only; --timeout-ms to every file; otherwise the computed ceiling', () => {
  const perFile = { '01-hang.test.ts': 1500 };
  assert.equal(resolveFileTimeoutMs('01-hang.test.ts', { perFile }), 1500);
  assert.equal(resolveFileTimeoutMs('02-pass.test.ts', { perFile }), fileTimeoutSeconds('02-pass.test.ts') * 1000);
  assert.ok(resolveFileTimeoutMs('02-pass.test.ts', { perFile }) >= MIN_FILE_TIMEOUT_SECONDS * 1000);
  assert.equal(resolveFileTimeoutMs('01-hang.test.ts', { perFile, all: 9000 }), 1500);
  assert.equal(resolveFileTimeoutMs('02-pass.test.ts', { perFile, all: 9000 }), 9000);
  assert.equal(resolveFileTimeoutMs('02-pass.test.ts'), fileTimeoutSeconds('02-pass.test.ts') * 1000);
});

test('timeout diagnostics print bounded tails of kernel.log and stub-calls.log, and report when missing', t => {
  const tmpDir = mkdtempSync(path.join(os.tmpdir(), 'af-kernel-rs-diag-'));
  t.after(() => rmSync(tmpDir, { recursive: true, force: true }));
  const preExisting = path.join(tmpDir, 'af-conformance-old');
  mkdirSync(path.join(preExisting, 'home', '.agenthub', 'logs'), { recursive: true });
  writeFileSync(path.join(preExisting, 'stub-calls.log'), '{"name":"old-ignored"}\n');
  const before = snapshotConformanceDirs(tmpDir);

  // Nothing new created: reports not found.
  const missing = formatTimeoutDiagnostics({ tmpDir, before });
  assert.match(missing, /no new af-conformance-\* directory found/);
  assert.match(missing, /kernel\.log and stub-calls\.log not found/);

  // New folder with both logs exceeding TIMEOUT_DIAGNOSTIC_LINES: only the last 60 lines appear.
  const runDir = path.join(tmpDir, 'af-conformance-new1');
  mkdirSync(path.join(runDir, 'home', '.agenthub', 'logs'), { recursive: true });
  const total = TIMEOUT_DIAGNOSTIC_LINES + 25;
  writeFileSync(
    path.join(runDir, 'home', '.agenthub', 'logs', 'kernel.log'),
    Array.from({ length: total }, (_, i) => `kline-${i + 1}`).join('\n') + '\n',
  );
  writeFileSync(
    path.join(runDir, 'stub-calls.log'),
    Array.from({ length: total }, (_, i) => JSON.stringify({ event: 'worker', name: 'aider', seq: i + 1 })).join('\n') + '\n',
  );
  const printed = formatTimeoutDiagnostics({ tmpDir, before });
  assert.doesNotMatch(printed, /old-ignored/);
  assert.match(printed, new RegExp(`kernel\\.log \\(last ${TIMEOUT_DIAGNOSTIC_LINES} of ${total} lines`));
  assert.match(printed, new RegExp(`stub-calls\\.log \\(last ${TIMEOUT_DIAGNOSTIC_LINES} of ${total} lines`));
  assert.doesNotMatch(printed, /\bkline-1\b/);
  assert.match(printed, new RegExp(`\\bkline-${total}\\b`));
  assert.doesNotMatch(printed, /"seq":1\b/);
  assert.match(printed, new RegExp(`"seq":${total}\\b`));

  // End-to-end: a timed-out test file that leaves kernel.log and stub-calls.log in its temp dir prints both tails.
  const suiteDir = mkdtempSync(path.join(os.tmpdir(), 'af-kernel-rs-e2e-diag-'));
  const childTmp = mkdtempSync(path.join(os.tmpdir(), 'af-kernel-rs-e2e-tmp-'));
  t.after(() => rmSync(suiteDir, { recursive: true, force: true }));
  t.after(() => rmSync(childTmp, { recursive: true, force: true }));
  writeFileSync(path.join(suiteDir, 'package.json'), JSON.stringify({ type: 'module' }));
  mkdirSync(path.join(suiteDir, 'test'), { recursive: true });
  writeFileSync(
    path.join(suiteDir, 'test', '01-hang-with-logs.test.ts'),
    [
      "import { mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';",
      "import os from 'node:os';",
      "import path from 'node:path';",
      "import test from 'node:test';",
      "test('writes logs then hangs', async () => {",
      "  const root = mkdtempSync(path.join(os.tmpdir(), 'af-conformance-'));",
      "  mkdirSync(path.join(root, 'home', '.agenthub', 'logs'), { recursive: true });",
      "  writeFileSync(path.join(root, 'home', '.agenthub', 'logs', 'kernel.log'), 'DISPATCH line-from-kernel\\n');",
      "  writeFileSync(path.join(root, 'stub-calls.log'), JSON.stringify({ event: 'worker', name: 'aider', task: 'again' }) + '\\n');",
      '  await new Promise(() => { setInterval(() => {}, 60_000); });',
      '});',
      '',
    ].join('\n'),
  );
  const script = path.join(root, 'scripts', 'kernel-rs.mjs');
  const childEnv = { ...process.env, TEMP: childTmp, TMP: childTmp, TMPDIR: childTmp };
  delete childEnv.NODE_TEST_CONTEXT;
  const res = spawnSync(
    process.execPath,
    [script, '--skip-build', '--bin', process.execPath, '--suite-dir', suiteDir, '--file-timeout-ms', '01-hang-with-logs.test.ts=1500'],
    { encoding: 'utf8', env: childEnv, timeout: 30_000, windowsHide: true },
  );
  assert.equal(res.status, 1, `expected exit 1, got ${res.status}\nstdout:\n${res.stdout}\nstderr:\n${res.stderr}`);
  assert.match(res.stdout, /^TIMEOUT\s+01-hang-with-logs\.test\.ts: timed out after/m);
  assert.match(res.stdout, /DISPATCH line-from-kernel/);
  assert.match(res.stdout, /"name":"aider"/);
});
