// pnpm test:kernel-rs: builds the Rust kernel (release) and runs the conformance suite against it,
// file by file, as docs/kernel-contract/rust-kernel-progress.json says. Not part of `pnpm test`.
//
//   node scripts/kernel-rs.mjs [--skip-build] [--bin <path>] [--only <file>] [--repeat <n>]
//
// A file marked "pass" must pass in full (no failure, no skip). A file marked "not-yet" must not
// pass in full; when it does, the list is out of date and this script fails until it is moved.
import { spawnSync } from 'node:child_process';
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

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

// Every test file of the suite must be listed, so a new file cannot be forgotten.
const onDisk = readdirSync(path.join(suiteDir, 'test')).filter(f => f.endsWith('.test.ts')).sort();
const listed = Object.keys(progress.files).sort();
const unlisted = onDisk.filter(f => !listed.includes(f));
const missing = listed.filter(f => !onDisk.includes(f));
if (unlisted.length || missing.length) {
  console.error('rust-kernel-progress.json is out of date. Not listed: ' + (unlisted.join(', ') || '-') + '; no such file: ' + (missing.join(', ') || '-'));
  process.exit(1);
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

function run(file, entry) {
  const env = { ...process.env, AO_KERNEL_FEATURES: (progress.features ?? []).join(',') };
  if (entry.pair === 'typescript') {
    // The TypeScript kernel is A (AO_KERNEL_CMD unset), the Rust kernel is B.
    delete env.AO_KERNEL_CMD;
    delete env.AO_KERNEL_CWD;
    env.AO_KERNEL_CMD_B = JSON.stringify([bin]);
  } else {
    env.AO_KERNEL_CMD = JSON.stringify([bin]);
    delete env.AO_KERNEL_CWD;
  }
  const result = spawnSync(process.execPath, [tsxCli, '--test', '--test-concurrency=2', path.join('test', file)], {
    cwd: suiteDir, env, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024,
  });
  const output = (result.stdout ?? '') + (result.stderr ?? '');
  const tests = count(output, 'tests') ?? 0;
  const pass = count(output, 'pass') ?? 0;
  const fail = count(output, 'fail') ?? 0;
  const skipped = count(output, 'skipped') ?? 0;
  const full = result.status === 0 && fail === 0 && skipped === 0 && pass > 0 && pass === tests;
  return { full, tests, pass, fail, skipped, status: result.status, output };
}

let problems = 0;
for (const [file, entry] of Object.entries(progress.files)) {
  if (only && file !== only) continue;
  for (let round = 1; round <= repeat; round++) {
    const r = run(file, entry);
    const counts = `tests ${r.tests}, pass ${r.pass}, fail ${r.fail}, skipped ${r.skipped}, exit ${r.status}`;
    const tag = repeat > 1 ? ` [run ${round}/${repeat}]` : '';
    if (entry.status === 'pass' && !r.full) {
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
      console.log(`${entry.status === 'pass' ? 'ok       ' : 'not yet  '} ${file}${tag} (${counts})`);
    }
  }
}
if (problems) {
  console.error(problems + ' file run(s) do not match rust-kernel-progress.json');
  process.exit(1);
}
