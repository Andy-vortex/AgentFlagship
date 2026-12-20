// pnpm test:kernel-rs: builds the Rust kernel (release) and runs the conformance suite against it,
// file by file, as docs/kernel-contract/rust-kernel-progress.json says. Not part of `pnpm test`.
//
//   node scripts/kernel-rs.mjs [--skip-build] [--bin <path>] [--only <file>] [--repeat <n>] [--shard <i>/<n>]
//
// A file marked "pass" must pass in full (no failure, no skip). A file marked "not-yet" must not
// pass in full; when it does, the list is out of date and this script fails until it is moved.
//
// --shard <i>/<n> runs only the i-th of n parts of the list (CI runs the parts as separate jobs).
// The parts are balanced by the expected run time of each file (FILE_SECONDS below) and together
// they hold every listed file exactly once; a file missing from FILE_SECONDS still runs, with
// DEFAULT_FILE_SECONDS as its weight. Within a part the rules above are unchanged.
import { spawn, spawnSync } from 'node:child_process';
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

// Seconds each file took on the windows-2025 runner (the slowest of the three), used only to
// balance --shard parts. Taken from the "ok / not yet" line times of the pnpm test:kernel-rs step,
// the largest value of runs 50404885320, 50409594829, 50423389780, 50428263142 and 50432328589 on
// Andy-vortex/AgentFlagship (the last three: the windows-2025 parts; 50432328589 is the first with
// real world-economy, world-salary, world-catalog, flow-delivery and flow-review-integrity cases).
// flow-usage is still a shell there and carries a guess.
// Refresh it when the parts drift apart; a stale value only costs balance, never a file.
export const FILE_SECONDS = {
  'access.test.ts': 8,
  'lifecycle.test.ts': 28,
  'sessions.test.ts': 6,
  'stdin-exit.test.ts': 21,
  'shutdown-idle-connection.test.ts': 1,
  'cross-kernel-db.test.ts': 668,
  'independence.test.ts': 1,
  'bench.test.ts': 1,
  'process.test.ts': 1,
  'settings.test.ts': 10,
  'uploads.test.ts': 8,
  'workbench.test.ts': 88,
  'workspace.test.ts': 6,
  'consent.test.ts': 8,
  'consent-runs.test.ts': 90,
  'contract-coverage.test.ts': 1,
  'dev-ui.test.ts': 10,
  'flow-answers.test.ts': 25,
  'mcp-stdio.test.ts': 58,
  'flow-api-worker.test.ts': 29,
  'flow-approval.test.ts': 73,
  'flow-checkpoint.test.ts': 90,
  'flow-containment-posix.test.ts': 1,
  'flow-containment-windows.test.ts': 35,
  'flow-containment.test.ts': 140,
  'flow-delivery.test.ts': 55,
  'flow-insights.test.ts': 39,
  'flow-plan.test.ts': 6,
  'flow-review-integrity.test.ts': 86,
  'flow-rework.test.ts': 90,
  'flow-run.test.ts': 37,
  'flow-team.test.ts': 34,
  'flow-usage.test.ts': 30,
  'flow-workers.test.ts': 64,
  'flow-recovery.test.ts': 49,
  'parity.test.ts': 123,
  'world-catalog.test.ts': 42,
  'world-economy.test.ts': 150,
  'world-migration.test.ts': 46,
  'world-persona.test.ts': 169,
  'world-profile.test.ts': 116,
  'world-salary.test.ts': 190,
};
// Weight of a file that FILE_SECONDS does not list yet (a new file); every file runs regardless.
export const DEFAULT_FILE_SECONDS = 60;

// Per-file wall-clock ceiling: 3x the worst windows-2025 time in FILE_SECONDS, clamped to
// [120s, 1200s]. 120s leaves headroom for tsx + kernel cold start on fast files; 1200s (20 min)
// gives cross-kernel-db.test.ts (668s) ~1.8x headroom while keeping a hung file from burning a
// 45-minute CI job before the remaining files run.
export const FILE_TIMEOUT_MULTIPLIER = 3;
export const MIN_FILE_TIMEOUT_SECONDS = 120;
export const MAX_FILE_TIMEOUT_SECONDS = 1200;

/** Wall-clock timeout (seconds) for one conformance test file. */
export function fileTimeoutSeconds(file, weights = FILE_SECONDS, fallback = DEFAULT_FILE_SECONDS) {
  const expected = Object.hasOwn(weights, file) ? weights[file] : fallback;
  return Math.max(
    MIN_FILE_TIMEOUT_SECONDS,
    Math.min(MAX_FILE_TIMEOUT_SECONDS, Math.ceil(expected * FILE_TIMEOUT_MULTIPLIER)),
  );
}

/** Terminates `pid` and its entire descendant process tree. */
export function killProcessTree(pid, platform = process.platform) {
  if (!Number.isInteger(pid) || pid <= 0) return;
  if (platform === 'win32') {
    try {
      spawnSync('taskkill', ['/PID', String(pid), '/T', '/F'], {
        stdio: 'ignore',
        windowsHide: true,
        timeout: 15_000,
      });
    } catch { /* process may already have exited */ }
    return;
  }
  try {
    process.kill(-pid, 'SIGKILL');
  } catch {
    try { process.kill(pid, 'SIGKILL'); } catch { /* already dead */ }
  }
}

/**
 * Runs a command with a wall-clock timeout. On timeout, kills the entire child process tree,
 * destroys stdio pipes so the parent never waits on inherited handles, and resolves with
 * `timedOut: true`.
 */
export function runCommandWithTimeout(command, args, options = {}) {
  const {
    cwd,
    env,
    timeoutMs,
    maxBuffer = 64 * 1024 * 1024,
  } = options;
  return new Promise(resolve => {
    const child = spawn(command, args, {
      cwd,
      env,
      stdio: ['ignore', 'pipe', 'pipe'],
      detached: process.platform !== 'win32',
      windowsHide: true,
    });
    const chunks = [];
    let buffered = 0;
    const onData = chunk => {
      if (buffered >= maxBuffer) return;
      const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
      const remaining = maxBuffer - buffered;
      chunks.push(buf.length <= remaining ? buf : buf.subarray(0, remaining));
      buffered += Math.min(buf.length, remaining);
    };
    child.stdout?.on('data', onData);
    child.stderr?.on('data', onData);

    let settled = false;
    let timedOut = false;
    let killFallbackTimer;
    const finish = (status, signal) => {
      if (settled) return;
      settled = true;
      if (timeoutTimer) clearTimeout(timeoutTimer);
      if (killFallbackTimer) clearTimeout(killFallbackTimer);
      child.stdout?.destroy();
      child.stderr?.destroy();
      child.unref();
      resolve({
        status,
        signal,
        timedOut,
        output: Buffer.concat(chunks).toString('utf8'),
      });
    };

    const timeoutTimer = Number.isFinite(timeoutMs) && timeoutMs > 0
      ? setTimeout(() => {
          timedOut = true;
          if (child.pid) killProcessTree(child.pid);
          try { child.kill('SIGKILL'); } catch { /* already dead */ }
          child.stdout?.destroy();
          child.stderr?.destroy();
          killFallbackTimer = setTimeout(() => finish(null, 'SIGKILL'), 5_000);
          killFallbackTimer.unref();
        }, timeoutMs)
      : undefined;
    timeoutTimer?.unref();

    child.once('error', err => {
      onData(Buffer.from(`\nspawn error: ${err.message}\n`, 'utf8'));
      finish(1, null);
    });
    child.once('close', (code, signal) => finish(code, signal));
  });
}

/** Parses "<i>/<n>" (1 <= i <= n); throws on anything else. */
export function parseShard(text) {
  const match = /^(\d+)\/(\d+)$/.exec(String(text ?? ''));
  const index = match ? Number(match[1]) : NaN;
  const count = match ? Number(match[2]) : NaN;
  if (!(count >= 1 && index >= 1 && index <= count)) {
    throw new Error('--shard wants <i>/<n> with 1 <= i <= n, got: ' + text);
  }
  return { index, count };
}

/**
 * Splits `files` into `count` parts of about equal expected time and returns all parts, each in
 * the order of `files`. Longest file first, each into the part with the least time so far (ties:
 * the lower part); the order only depends on the names and weights, so every job of a run agrees.
 */
export function shardParts(files, count, weights = FILE_SECONDS, fallback = DEFAULT_FILE_SECONDS) {
  const weight = f => (Object.hasOwn(weights, f) ? weights[f] : fallback);
  const byTime = [...files].sort((a, b) => weight(b) - weight(a) || (a < b ? -1 : a > b ? 1 : 0));
  const totals = new Array(count).fill(0);
  const partOf = new Map();
  for (const f of byTime) {
    let best = 0;
    for (let p = 1; p < count; p++) if (totals[p] < totals[best]) best = p;
    totals[best] += weight(f);
    partOf.set(f, best);
  }
  return totals.map((seconds, p) => ({ files: files.filter(f => partOf.get(f) === p), seconds }));
}

/** The files of part `index` (1-based) of `count`, in the order of `files`. */
export function shardFiles(files, index, count, weights, fallback) {
  return shardParts(files, count, weights, fallback)[index - 1].files;
}

async function main() {
  const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
  const suiteDir = path.join(root, 'packages', 'kernel-conformance');
  const progress = JSON.parse(readFileSync(path.join(root, 'docs', 'kernel-contract', 'rust-kernel-progress.json'), 'utf8'));

  const args = process.argv.slice(2);
  const option = name => {
    const i = args.indexOf(name);
    return i >= 0 ? args[i + 1] : undefined;
  };
  const skipBuild = args.includes('--skip-build');
  const only = option('--only');
  const repeat = Math.max(1, Number(option('--repeat') ?? 1) || 1);
  const exe = process.platform === 'win32' ? '.exe' : '';
  const bin = path.resolve(option('--bin') ?? path.join(root, 'target', 'release', 'agentflagship-kernel' + exe));
  let shard;
  if (args.includes('--shard')) {
    try {
      shard = parseShard(option('--shard'));
    } catch (error) {
      console.error(error.message);
      process.exit(1);
    }
    if (only) {
      console.error('--shard and --only do not go together');
      process.exit(1);
    }
  }

  // Every test file of the suite must be listed, so a new file cannot be forgotten.
  const onDisk = readdirSync(path.join(suiteDir, 'test')).filter(f => f.endsWith('.test.ts')).sort();
  const listed = Object.keys(progress.files).sort();
  const unlisted = onDisk.filter(f => !listed.includes(f));
  const missing = listed.filter(f => !onDisk.includes(f));
  if (unlisted.length || missing.length) {
    console.error('rust-kernel-progress.json is out of date. Not listed: ' + (unlisted.join(', ') || '-') + '; no such file: ' + (missing.join(', ') || '-'));
    process.exit(1);
  }

  let selected = Object.keys(progress.files);
  if (shard) {
    const parts = shardParts(selected, shard.count);
    selected = parts[shard.index - 1].files;
    console.log(`shard ${shard.index}/${shard.count}: ${selected.length} of ${listed.length} files, about ${parts[shard.index - 1].seconds}s on windows-2025`);
    console.log('  ' + (selected.join(' ') || '(none)'));
  }

  if (!skipBuild && !option('--bin')) {
    const build = spawnSync('cargo', ['build', '--release', '-p', 'agentflagship-kernel'], { cwd: root, stdio: 'inherit' });
    if (build.status !== 0) process.exit(build.status ?? 1);
  }
  if (!existsSync(bin)) {
    console.error('Rust kernel binary not found: ' + bin);
    process.exit(1);
  }

  const tsxCli = path.join(suiteDir, 'node_modules', 'tsx', 'dist', 'cli.mjs');
  const count = (text, label) => {
    const match = text.match(new RegExp('^\\u2139 ' + label + ' (\\d+)$', 'm'));
    return match ? Number(match[1]) : undefined;
  };

  async function run(file, entry) {
    const env = { ...process.env, AO_KERNEL_FEATURES: (progress.features ?? []).join(',') };
    if (entry.pair === 'typescript') {
      // The TypeScript kernel is A (AO_KERNEL_MODE=ts), the Rust kernel is B.
      delete env.AO_KERNEL_CMD;
      delete env.AO_KERNEL_CWD;
      env.AO_KERNEL_MODE = 'ts';
      env.AO_KERNEL_CMD_B = JSON.stringify([bin]);
    } else {
      delete env.AO_KERNEL_MODE;
      env.AO_KERNEL_CMD = JSON.stringify([bin]);
      delete env.AO_KERNEL_CWD;
    }
    const timeoutSeconds = fileTimeoutSeconds(file);
    const result = await runCommandWithTimeout(
      process.execPath,
      [tsxCli, '--test', '--test-concurrency=2', path.join('test', file)],
      { cwd: suiteDir, env, timeoutMs: timeoutSeconds * 1000, maxBuffer: 64 * 1024 * 1024 },
    );
    const output = result.output ?? '';
    const tests = count(output, 'tests') ?? 0;
    const pass = count(output, 'pass') ?? 0;
    const fail = count(output, 'fail') ?? 0;
    const skipped = count(output, 'skipped') ?? 0;
    const platformMismatch = Array.isArray(entry.platforms) && !entry.platforms.includes(process.platform);
    const allowedSkipped = Number(entry.allowSkippedByPlatform?.[process.platform] ?? 0);
    const full = !result.timedOut && (platformMismatch
      ? result.status === 0 && fail === 0 && pass === 0 && skipped === tests
      : result.status === 0 && fail === 0 && skipped <= allowedSkipped && pass > 0 && pass + skipped === tests);
    return { full, timedOut: result.timedOut, timeoutSeconds, platformMismatch, tests, pass, fail, skipped, status: result.status, output };
  }

  let problems = 0;
  for (const file of selected) {
    const entry = progress.files[file];
    if (only && file !== only) continue;
    for (let round = 1; round <= repeat; round++) {
      const r = await run(file, entry);
      const counts = `tests ${r.tests}, pass ${r.pass}, fail ${r.fail}, skipped ${r.skipped}, exit ${r.status}`;
      const tag = repeat > 1 ? ` [run ${round}/${repeat}]` : '';
      if (r.timedOut) {
        problems++;
        console.log(`TIMEOUT   ${file}${tag}: timed out after ${r.timeoutSeconds}s (${counts})`);
        const tail = r.output.split('\n').filter(Boolean).slice(-40);
        if (tail.length) console.log(tail.join('\n'));
      } else if (entry.status === 'pass' && !r.full) {
        problems++;
        console.log(`FAIL      ${file}${tag}: expected to pass (${counts})`);
        console.log(r.output.split('\n').filter(l => /^\s*\u2716|Error/.test(l)).slice(0, 20).join('\n'));
        // The reporter's details of each failure (message, kernel log lines the test added, stack).
        const lines = r.output.split('\n');
        const details = lines.findIndex(l => /^\u2716 failing tests:/.test(l));
        if (details >= 0) console.log(lines.slice(details, details + 150).join('\n'));
      } else if (entry.status === 'not-yet' && r.full) {
        problems++;
        console.log(`NOW PASS  ${file}${tag}: marked not-yet but passes in full; mark it pass (${counts})`);
      } else {
        const label = r.platformMismatch ? 'skip-os  ' : entry.status === 'pass' ? 'ok       ' : 'not yet  ';
        console.log(`${label} ${file}${tag} (${counts})`);
      }
    }
  }
  if (problems) {
    console.error(problems + ' file run(s) do not match rust-kernel-progress.json');
    process.exit(1);
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  main().catch(err => {
    console.error(err);
    process.exit(1);
  });
}
