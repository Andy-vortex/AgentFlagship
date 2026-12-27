import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { withoutScope } from './ci-changes.mjs';
import {
  SHARDS,
  matrixProblems,
  matrixRows,
  parseTestList,
  rustKernelJob,
  selects,
  shardFilters,
  shardProblems,
  claims,
  together,
} from './kernel-unit.mjs';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const script = path.join(root, 'scripts', 'kernel-unit.mjs');
const workflow = withoutScope(readFileSync(path.join(root, '.github', 'workflows', 'ci.yml'), 'utf8').replaceAll('\r\n', '\n'));

// One test of every claimed prefix, and one integration test.
const NAMES = [...SHARDS.flatMap(s => s.owns.map(p => p + (p.endsWith('_') ? 'x_tests::' : 'tests::') + 'works')), 'full_cycle'];
const CRASH = ['accept_matrix', 'r3_io_matrix', 'undo_and_matrix'].map(m => `local::writeback::tests::${m}::`);
// Written out here too: a module that is taken off the list goes back to core, whose job has no time for it.
const RUNS = ['batch_review::', 'late::', 'lineup_flow_tests::', 'recovery_', 'worker'].map(m => 'orchestrator::' + m);
const GIT = ['worktree::', 'worktree_quarantine::', 'orchestrator::git_', 'orchestrator::take_back'];
/** A copy of SHARDS in which the shard `name` is changed. */
const changed = (name, change) => SHARDS.map(s => (s.name === name ? { ...s, ...change(s) } : s));

function assertProblem(problems, pattern) {
  assert.ok(problems.some(p => pattern.test(p)), `no problem matches ${pattern}: ${JSON.stringify(problems)}`);
}

test('every test is in exactly one shard', () => {
  assert.deepEqual(shardProblems(NAMES), []);
});

test('a shard that lost a prefix is refused', () => {
  const lost = changed('core', s => ({ owns: s.owns.filter(p => p !== 'world::') }));
  assertProblem(shardProblems(NAMES, lost), /^world::tests::works: belongs to no shard$/);
  // Here the tests would still run, in the rest, but not where the table says.
  const moved = changed('local-runs', () => ({ owns: ['orchestrator::local_a'] }));
  assertProblem(shardProblems([...NAMES, 'orchestrator::local_a::t'], moved), /^orchestrator::local_x_tests::works: belongs to no shard$/);
});

test('two shards that overlap are refused', () => {
  const both = changed('local-runs', s => ({ owns: [...s.owns, 'local::'] }));
  const problems = shardProblems(NAMES, both);
  assertProblem(problems, /^local::tests::works: belongs to local and local-runs$/);
  assertProblem(problems, /^local::tests::works: is run by local and local-runs$/);
  const whole = changed('core', s => ({ owns: [...s.owns, 'orchestrator::'] }));
  assertProblem(shardProblems(NAMES, whole), /^orchestrator::local_x_tests::works: belongs to core and local-runs$/);
  const twice = shardProblems(NAMES, changed('local', () => ({ except: [] })));
  assertProblem(twice, /^local::small_model_tests::tests::works: is run by local and local-states$/);
});

test('a new module that nobody put into a shard is refused', () => {
  assert.deepEqual(shardProblems([...NAMES, 'brand_new::tests::works']), ['brand_new::tests::works: belongs to no shard']);
  // In the orchestrator too, where whole runs take minutes. Until then the rest runs it.
  const inside = 'orchestrator::brand_new_tests::works';
  assert.deepEqual(shardProblems([...NAMES, inside]), [inside + ': belongs to no shard']);
  assert.ok(selects(shardFilters(SHARDS[0]), inside));
});

/** The modules that a file of the kernel declares itself, not those inside another `mod { }`. */
const modulesOf = (...file) => [...readFileSync(path.join(root, 'crates', 'kernel', 'src', ...file), 'utf8')
  .matchAll(/^(?:pub(?:\([^)]*\))? )?mod (\w+)(?:;| \{)/gm)].map(m => m[1]);

// The test list of one system does not show a module whose tests exist only on another one.
test('every top-level module of the kernel is in exactly one shard', () => {
  const modules = modulesOf('main.rs').map(m => m + '::tests::works');
  assert.ok(modules.includes('local::tests::works') && modules.includes('tests::tests::works'));
  const runs = ['orchestrator::local_x_tests::works', 'local::small_model_tests::works', ...CRASH.map(p => p + 'works'), ...[...RUNS, ...GIT.slice(2)].map(p => p + '::works'), 'full_cycle'];
  assert.deepEqual(shardProblems([...modules, ...runs]), []);
});

test('every module of the orchestrator is named in the table, and nothing in the table is gone', () => {
  const modules = modulesOf('orchestrator', 'mod.rs').map(m => `orchestrator::${m}::`);
  assert.ok(modules.includes('orchestrator::worker::') && modules.includes('orchestrator::local_run_tests::') && modules.includes('orchestrator::tests::'));
  const others = NAMES.filter(n => !n.startsWith('orchestrator::'));
  const problems = shardProblems([...others, ...modules.map(m => m + 'works')]).filter(p => !p.startsWith('shard '));
  assert.deepEqual(problems, [], 'put the module into ORCHESTRATOR_RUNS, ORCHESTRATOR_GIT or ORCHESTRATOR_CORE in scripts/kernel-unit.mjs, by how long its tests take on Windows');
  const core = SHARDS[0].owns.filter(p => p.startsWith('orchestrator::'));
  assert.deepEqual(core.filter(p => !modules.includes(p)), []);
});

test('a filter that also matches inside another name is refused', () => {
  // libtest matches anywhere in the name, so `local::` would take this one away from core.
  assert.deepEqual(shardProblems([...NAMES, 'world::local::works']), ['world::local::works: belongs to core but is run by local']);
});

test('a shard without tests, and a table without exactly one rest, are refused', () => {
  assertProblem(shardProblems(NAMES.filter(n => !n.startsWith('local::'))), /^shard local has no test$/);
  assertProblem(shardProblems(NAMES, changed('core', () => ({ rest: false }))), /exactly one shard must have rest/);
  assertProblem(shardProblems(NAMES, changed('local', () => ({ rest: true }))), /exactly one shard must have rest/);
});

test('filters are read as libtest reads them', () => {
  assert.deepEqual(shardFilters(SHARDS[0]), ['--skip', 'local::', ...CRASH.flatMap(p => ['--skip', p]), '--skip', 'local::small_model_tests::', '--skip', 'orchestrator::local_', ...[...RUNS, ...GIT].flatMap(p => ['--skip', p])]);
  assert.deepEqual(shardFilters(SHARDS[1]), ['local::', '--skip', 'local::small_model_tests::', ...CRASH.flatMap(p => ['--skip', p])]);
  assert.deepEqual(shardFilters(SHARDS[2]), CRASH);
  assert.deepEqual(shardFilters(SHARDS[5]), RUNS);
  assert.deepEqual(shardFilters(SHARDS[6]), GIT);
  assert.ok(selects([], 'a::b'));
  assert.ok(selects(['x', 'a::'], 'a::b'));
  assert.ok(selects(['b'], 'a::b'));
  assert.ok(!selects(['x'], 'a::b'));
  assert.ok(!selects(['a::', '--skip', 'b'], 'a::b'));
});

test('several shards as one run what each of them runs, no more and no less', () => {
  const both = together(['core-runs', 'core-git']);
  assert.deepEqual(NAMES.filter(n => claims(both, n)), NAMES.filter(n => claims(SHARDS[5], n) || claims(SHARDS[6], n)));
  assert.deepEqual(NAMES.filter(n => selects(shardFilters(both), n)), NAMES.filter(n => claims(both, n)));
  assert.equal(together(['core']), SHARDS[0]);
  for (const names of [[], [undefined], ['nope'], ['core-runs', 'nope'], ['core-runs', 'core-runs'], ['core', 'core-runs']]) assert.equal(together(names), undefined, names.join());
});

test('a test list that is cut short, empty or no list is refused', () => {
  const whole = 'a::t: test\nb::t: test\n\n2 tests, 0 benchmarks\n0 tests, 0 benchmarks\nc: test\n\n1 test, 0 benchmarks\n';
  assert.deepEqual(parseTestList(whole), ['a::t', 'b::t', 'c']);
  assert.deepEqual(parseTestList(whole.replaceAll('\n', '\r\n')), ['a::t', 'b::t', 'c']);
  assert.throws(() => parseTestList(whole.replace('b::t: test\n', '')), /not complete: read 1 names where it says 2/);
  assert.throws(() => parseTestList(whole.slice(0, whole.indexOf('\n1 test,'))), /not complete: no total/);
  assert.throws(() => parseTestList(''), /no tests/);
  assert.throws(() => parseTestList('0 tests, 0 benchmarks\n'), /no tests/);
});

test('the job matrix in ci.yml runs every shard on Windows and splits no other system', () => {
  const rows = matrixRows(workflow);
  assert.deepEqual(matrixProblems(rows), []);
  assert.deepEqual(rows.filter(r => r.os === 'windows-2025').map(r => r.shard), SHARDS.map(s => s.name));
  assert.equal(rows.length, SHARDS.length + 1);
  // Linux; macOS runs them all in the job macos, see ci-macos.test.mjs.
  assert.deepEqual(rows.filter(r => r.shard === undefined).map(r => r.os), ['ubuntu-24.04']);
});

test('a job matrix that misses, repeats or misspells a shard is refused', () => {
  const row = shard => ({ os: 'windows-2025', shard });
  assert.deepEqual(matrixProblems([row('core'), row('local'), row('local-crash'), row('local-states'), row('local-runs'), row('core-runs'), row('core-git')]), []);
  assertProblem(matrixProblems([row('core'), row('local'), row('local-crash'), row('local-states'), row('local-runs'), row('core-runs')]), /expected "core core-git core-runs /);
  assertProblem(matrixProblems([row('core'), row('local'), row('local-crash'), row('local-states')]), /expected "core core-git core-runs local local-crash local-runs local-states"/);
  assertProblem(matrixProblems([row('core')]), /runs the shards "core"/);
  assertProblem(matrixProblems([row('core'), row('local'), row('local'), row('local-states'), row('local-runs')]), /"core local local local-runs local-states"/);
  assertProblem(matrixProblems([row('core'), row('lokal'), row('local-states'), row('local-runs')]), /"core local-runs local-states lokal"/);
  assertProblem(matrixProblems([row(undefined), row('core'), row('local'), row('local-states'), row('local-runs')]), /\(all\)/);
  assertProblem(matrixProblems([]), /no rows/);
  assert.throws(() => matrixRows(workflow.replace('            shard: local-runs', '            part: local-runs')), /cannot read this line/);
  assert.throws(() => rustKernelJob('jobs:\n'), /no rust-kernel job/);
});

test('the steps of rust-kernel run once for each system: unsplit, or in the core shard', () => {
  const job = rustKernelJob(workflow);
  const conditionOf = command => {
    const steps = job.split(/^ {6}- /m).filter(s => s.split('\n').some(l => l.endsWith('run: ' + command)));
    assert.equal(steps.length, 1, 'expected one step with: ' + command);
    return /^\s*if: (.+)$/m.exec(steps[0])?.[1];
  };
  for (const command of [
    'cargo fmt --all --check',
    'cargo clippy --locked --all-targets -- -D warnings',
    'cargo clippy --locked -p agentflagship-kernel --all-targets --features fault-injection -- -D warnings',
    'cargo test --locked -p agentflagship-kernel --features fault-injection --test fatal_exit',
    'cargo test --locked -p contain',
  ]) assert.equal(conditionOf(command), "${{ !matrix.shard || matrix.shard == 'core' }}", command);
  assert.equal(conditionOf('cargo test --locked -p agentflagship-kernel'), '${{ !matrix.shard }}');
  assert.equal(conditionOf('node scripts/kernel-unit.mjs --shard ${{ matrix.shard }}'), '${{ matrix.shard }}');
  assert.equal(conditionOf('node scripts/kernel-unit.mjs --check'), "runner.os == 'Linux'");
  assert.doesNotMatch(job, /continue-on-error/);
});

test('the command: exit 0 on a good list, exit 1 on a bad one and on bad arguments', t => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'kernel-unit-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const run = (...args) => {
    const r = spawnSync(process.execPath, [script, ...args], { encoding: 'utf8', timeout: 60_000 });
    return { status: r.status, output: r.stdout + r.stderr };
  };
  const listFile = names => {
    const file = path.join(dir, 'list.txt');
    writeFileSync(file, names.map(n => n + ': test\n').join('') + `\n${names.length} tests, 0 benchmarks\n`);
    return file;
  };
  const good = run('--check', listFile(NAMES));
  assert.equal(good.status, 0, good.output);
  assert.match(good.output, new RegExp(`^${NAMES.length} kernel tests, each in exactly one shard`));
  const bad = run('--check', listFile([...NAMES, 'brand_new::tests::works']));
  assert.equal(bad.status, 1, bad.output);
  assert.match(bad.output, /brand_new::tests::works: belongs to no shard/);
  for (const args of [[], ['--shard'], ['--shard', 'nope'], ['--shard', 'core', 'x'], ['--shard', 'core', 'core-runs'], ['--all']]) {
    const r = run(...args);
    assert.equal(r.status, 1, args.join(' '));
    assert.match(r.output, /^usage: /);
  }
});
