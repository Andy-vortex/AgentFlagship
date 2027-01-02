import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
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
const RUNS = ['acc_r6b2_tests::', 'ask_again_tests::', 'check_permission_kept_tests::', 'dlv2d_rounds_tests::', 'dlv2d_tests::', 'lineup_flow_tests::', 'recovery_', 'worker'].map(m => 'orchestrator::' + m);
const CARRY = ['orchestrator::accdlv2c2_tests::', 'orchestrator::carry_on::', 'orchestrator::dlv2e_tests::', 'orchestrator::kept_refs::'];
const POSITIONS = ['batch_review::', 'late::', 'position_accept_tests::', 'position_planless_tests::', 'supervisor_fit_tests::', 'supervisor_swap_tests::'].map(m => 'orchestrator::' + m);
const GIT = ['orchestrator::git_'];
const WORKTREES = ['orchestrator::take_back', 'worktree::', 'worktree_quarantine::'];
const KEPT = ['away', 'in_use', 'kept', 'left'].map(m => `orchestrator::local_${m}_tests::`);
const LOST = ['orchestrator::local_lost_tests::'];
const UNDO = ['early_undo', 'gone', 'reasons', 'settle'].map(m => `orchestrator::local_${m}_tests::`);
// Of core-modules only these: the modules of the orchestrator have a test of their own below.
const MODULES = ['db::', 'history::', 'org::', 'pty::', 'world::'];
const named = name => SHARDS.find(s => s.name === name);
/** A copy of SHARDS in which the shard `name` is changed. */
const changed = (name, change) => SHARDS.map(s => (s.name === name ? { ...s, ...change(s) } : s));

function assertProblem(problems, pattern) {
  assert.ok(problems.some(p => pattern.test(p)), `no problem matches ${pattern}: ${JSON.stringify(problems)}`);
}

test('every test is in exactly one shard', () => {
  assert.deepEqual(shardProblems(NAMES), []);
});

test('a shard that lost a prefix is refused', () => {
  const lost = changed('core-modules', s => ({ owns: s.owns.filter(p => p !== 'world::') }));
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
  const runs = ['orchestrator::local_x_tests::works', 'local::small_model_tests::works', ...CRASH.map(p => p + 'works'), ...[...RUNS, ...GIT, WORKTREES[0], ...UNDO, ...CARRY, ...POSITIONS, ...KEPT, ...LOST, 'orchestrator::tests'].map(p => p + '::works'), 'full_cycle'];
  assert.deepEqual(shardProblems([...modules, ...runs]), []);
});

test('every module of the orchestrator is named in the table, and nothing in the table is gone', () => {
  const modules = modulesOf('orchestrator', 'mod.rs').map(m => `orchestrator::${m}::`);
  assert.ok(modules.includes('orchestrator::worker::') && modules.includes('orchestrator::local_run_tests::') && modules.includes('orchestrator::tests::'));
  const others = NAMES.filter(n => !n.startsWith('orchestrator::'));
  const problems = shardProblems([...others, ...modules.map(m => m + 'works')]).filter(p => !p.startsWith('shard '));
  assert.deepEqual(problems, [], 'put the module into ORCHESTRATOR_RUNS, _CARRY, _POSITIONS, _GIT or _CORE in scripts/kernel-unit.mjs, by how long its tests take on Windows');
  const core = named('core-modules').owns.filter(p => p.startsWith('orchestrator::'));
  assert.ok(core.length > 0 && !named('core').owns.some(p => p.startsWith('orchestrator::')));
  assert.deepEqual(core.filter(p => !modules.includes(p)), []);
});

test('a filter that also matches inside another name is refused', () => {
  // libtest matches anywhere in the name, so `local::` would take this one away from core.
  assert.deepEqual(shardProblems([...NAMES, 'uploads::local::works']), ['uploads::local::works: belongs to core but is run by local']);
});

test('a shard without tests, and a table without exactly one rest, are refused', () => {
  assertProblem(shardProblems(NAMES.filter(n => !n.startsWith('local::'))), /^shard local has no test$/);
  assertProblem(shardProblems(NAMES, changed('core', () => ({ rest: false }))), /exactly one shard must have rest/);
  assertProblem(shardProblems(NAMES, changed('local', () => ({ rest: true }))), /exactly one shard must have rest/);
});

test('filters are read as libtest reads them', () => {
  const modules = named('core-modules').owns;
  assert.deepEqual(modules.filter(p => !p.startsWith('orchestrator::')), MODULES);
  assert.deepEqual(shardFilters(SHARDS[0]), ['--skip', 'local::', ...CRASH.flatMap(p => ['--skip', p]), '--skip', 'local::small_model_tests::', '--skip', 'orchestrator::local_', ...[...RUNS, ...GIT, ...UNDO, ...CARRY, ...POSITIONS, ...modules, ...WORKTREES, ...KEPT, ...LOST].flatMap(p => ['--skip', p])]);
  assert.deepEqual(shardFilters(SHARDS[1]), ['local::', '--skip', 'local::small_model_tests::', ...CRASH.flatMap(p => ['--skip', p])]);
  assert.deepEqual(shardFilters(SHARDS[2]), CRASH);
  assert.deepEqual(shardFilters(SHARDS[5]), RUNS);
  assert.deepEqual(shardFilters(SHARDS[6]), GIT);
  assert.deepEqual(shardFilters(SHARDS[4]), ['orchestrator::local_', ...[...KEPT, ...LOST, ...UNDO].flatMap(p => ['--skip', p])]);
  assert.deepEqual(shardFilters(SHARDS[7]), UNDO);
  assert.deepEqual(shardFilters(SHARDS[8]), CARRY);
  assert.deepEqual(shardFilters(SHARDS[9]), POSITIONS);
  assert.deepEqual(shardFilters(named('core-modules')), modules);
  assert.deepEqual(shardFilters(named('core-worktree')), WORKTREES);
  assert.deepEqual(shardFilters(named('local-kept')), KEPT);
  assert.deepEqual(shardFilters(named('local-lost')), LOST);
  assert.ok(selects([], 'a::b'));
  assert.ok(selects(['x', 'a::'], 'a::b'));
  assert.ok(selects(['b'], 'a::b'));
  assert.ok(!selects(['x'], 'a::b'));
  assert.ok(!selects(['a::', '--skip', 'b'], 'a::b'));
});

test('several shards as one run what each of them runs, no more and no less', () => {
  const names = ['core-runs', 'core-carry', 'core-positions', 'core-git', 'local-undo', 'core-modules', 'core-worktree', 'local-kept', 'local-lost'];
  const both = together(names);
  assert.deepEqual(NAMES.filter(n => claims(both, n)), NAMES.filter(n => names.some(s => claims(named(s), n))));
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

// macOS runs them all in the job macos, see ci-macos.test.mjs.
const SYSTEMS = { 'ubuntu-24.04': 'Linux', 'windows-2025': 'Windows' };

test('the job matrix in ci.yml runs every shard on Linux and on Windows, by the same list of names', () => {
  const rows = matrixRows(workflow);
  assert.deepEqual(matrixProblems(rows), []);
  // Row for row: no system has one job for everything, none is missing, and there is no third one.
  assert.deepEqual(rows, Object.keys(SYSTEMS).flatMap(os => SHARDS.map(s => ({ os, shard: s.name }))));
});

test('a job matrix that misses, repeats or misspells a shard is refused', () => {
  const row = shard => ({ os: 'windows-2025', shard });
  const all = [
    'core',
    'local',
    'local-crash',
    'local-states',
    'local-runs',
    'core-runs',
    'core-carry',
    'core-positions',
    'core-git',
    'local-undo',
    'core-modules',
    'core-worktree',
    'local-kept',
    'local-lost',
  ];
  const expected = new RegExp(`, expected "${[...all].sort().join(' ')}"$`);
  assert.deepEqual(matrixProblems(all.map(row)), []);
  for (const left of all) assertProblem(matrixProblems(all.filter(s => s !== left).map(row)), expected);
  assertProblem(matrixProblems(['core', 'local', 'local-crash', 'local-states'].map(row)), expected);
  assertProblem(matrixProblems([row('core')]), /runs the shards "core"/);
  assertProblem(matrixProblems([row('core'), row('local'), row('local'), row('local-states'), row('local-runs')]), /"core local local local-runs local-states"/);
  assertProblem(matrixProblems([row('core'), row('lokal'), row('local-states'), row('local-runs')]), /"core local-runs local-states lokal"/);
  assertProblem(matrixProblems([row(undefined), row('core'), row('local'), row('local-states'), row('local-runs')]), /\(all\)/);
  assertProblem(matrixProblems([]), /no rows/);
  assert.throws(() => matrixRows(workflow.replace('            shard: local-runs', '            part: local-runs')), /cannot read this line/);
  assert.throws(() => rustKernelJob('jobs:\n'), /no rust-kernel job/);
});

// The two steps that only look at the machine (scripts/ci-sample.ps1), whole: nothing else may hide in them.
const sampleStep = (name, when, mode) => `      - name: ${name}
        if: ${when}
        continue-on-error: true
        timeout-minutes: 2
        shell: pwsh
        run: scripts/ci-sample.ps1 ${mode} "$env:RUNNER_TEMP/ci-sample"
`;
const SAMPLING = [
  sampleStep('Start to sample the machine', "runner.os == 'Windows'", 'start'),
  sampleStep('Print the samples of the machine', "always() && runner.os == 'Windows'", 'stop'),
];
const unsampled = text => SAMPLING.reduce((rest, step) => rest.replace(step, ''), text);

test('nothing of ci.yml may fail unnoticed but the two steps that sample the machine, before and after all tests', () => {
  const text = workflow.replace(/^ *#.*\n/gm, '');
  let sampled = 0;
  for (const job of text.split(/^jobs:\n/m)[1].split(/^(?= {2}[\w-]+:\n)/m)) {
    const name = /^ {2}([\w-]+):\n/.exec(job)?.[1];
    assert.doesNotMatch(unsampled(job), /continue-on-error|ci-sample/, name);
    if (!job.includes('ci-sample')) continue;
    sampled++;
    const [before, during, after, ...more] = job.split(new RegExp(SAMPLING.map(s => s.replace(/[\\^$.|?+()[\]{}]/g, '\\$&')).join('|')));
    assert.ok(after !== undefined && more.length === 0, name);
    // Everything that builds or tests lies between them, and no later step may ask how they ended: they have no id.
    const tests = /cargo (build|test|clippy|fmt)|kernel-unit\.mjs|test:kernel-rs|--test /;
    assert.doesNotMatch(before.split(/^ {4}steps:\n/m)[1] + after, tests, name);
    assert.match(during, tests, name);
  }
  assert.equal(sampled, 2);
});

// Where the tests of Windows keep their files. Whole and word for word: a folder that is new in every run (New-Item
// without -Force fails on one that is there), with rights that are inherited as in the old one, on the disk of the workspace, for the two kinds of kernel job only.
const WORK_DISK = `      - name: Put temporary folders on the work disk
        if: runner.os == 'Windows'
        shell: pwsh
        run: |
          $folder = "$env:RUNNER_TEMP\\tests-$env:GITHUB_RUN_ID"
          $null = New-Item -ItemType Directory $folder -ErrorAction Stop
          icacls $folder /inheritance:r /grant "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F" "\${env:USERNAME}:(OI)(CI)F"
          "SYSTEM_TEMP=$env:TEMP", "TEMP=$folder", "TMP=$folder" | Tee-Object -Append $env:GITHUB_ENV
`;
const backOnSystemDisk = (name, when, rest) => `      - name: ${name}
        if: runner.os == 'Windows' && ${when}
        env:
          TEMP: \${{ env.SYSTEM_TEMP }}
          TMP: \${{ env.SYSTEM_TEMP }}
${rest}`;
// Tests that say nothing on the work disk, or need system-disk junction coverage, with their files.
const SHORT_NAMES = {
  'code_index::query::tests::the_symbol_body_source_refuses_short_names_of_credential_files': 'code_index/query.rs',
  'orchestrator::delivery_check::tests::a_short_name_of_a_credential_file_does_not_count': 'orchestrator/delivery_check_tests.rs',
  'workspace_files::tests::windows_aliases_of_sensitive_files_are_refused': 'workspace_files_tests.rs',
};
const SYSTEM_DISK_JUNCTIONS = [
  'worktree::removing::tests::what_is_behind_a_link_that_leads_nowhere_is_not_said_to_be_gone',
  'worktree::removing::tests::a_quarantined_folder_behind_a_link_that_leads_nowhere_stays_quarantined',
  'worktree::removing::tests::a_folder_struck_off_while_its_registration_may_be_there_stays_quarantined',
];
const ANOTHER_VOLUME = 'volume::tests::another_volume_is_an_error_and_not_a_copy';
const SYSTEM_DISK = {
  'rust-kernel': backOnSystemDisk('The tests that need the system disk', "matrix.shard == 'core'", `        shell: pwsh
        run: |
          cargo test --locked -p agentflagship-kernel -- --nocapture --exact ${[...Object.keys(SHORT_NAMES), ...SYSTEM_DISK_JUNCTIONS].join(' ')}
          if ($LASTEXITCODE) { exit $LASTEXITCODE }
          cargo test --locked -p contain -- --nocapture --exact ${ANOTHER_VOLUME}
`),
  'rust-kernel-conformance': backOnSystemDisk('The run that needs a short name in its path', "startsWith(matrix.shard, '1/')",
    '        run: node scripts/kernel-rs.mjs --skip-build --only flow-quality.test.ts\n'),
};

test('the Windows tests of the kernel keep their files in a new folder on the work disk, and nothing else moves', () => {
  const text = workflow.replace(/^ *#.*\n/gm, '');
  const [head, all] = text.split(/^jobs:\n/m);
  const moves = /(?<!runner\.)\b(TEMP|TMP|TMPDIR|SYSTEM_TEMP)\b/i;
  assert.doesNotMatch(head, moves);
  const moved = [];
  for (const job of all.split(/^(?= {2}[\w-]+:\n)/m)) {
    const name = /^ {2}([\w-]+):\n/.exec(job)?.[1];
    const again = SYSTEM_DISK[name];
    if (!again) { assert.doesNotMatch(job, moves, `${name}: only the kernel jobs of Windows have their temporary files moved`); continue; }
    moved.push(name);
    const parts = job.split(WORK_DISK);
    assert.equal(parts.length, 2, `${name}: the step that makes the folder, once and as it is written here`);
    assert.equal(parts[1].split(again).length, 2, `${name}: the step for the system disk, once and as it is written here`);
    assert.doesNotMatch(parts[0] + parts[1].replace(again, ''), moves, `${name}: nothing else moves temporary files`);
    // Before everything that builds or tests, so that one job has one place.
    assert.doesNotMatch(parts[0].split(/^ {4}steps:\n/m)[1], /cargo (build|test|clippy|fmt)|kernel-unit\.mjs|test:kernel-rs|--test /, name);
  }
  assert.deepEqual(moved, ['rust-kernel', 'rust-kernel-conformance']);
});

test('the tests that are run again on the system disk are there, and are all that look for short names', () => {
  const source = (...file) => readFileSync(path.join(root, 'crates', ...file), 'utf8');
  for (const [name, file] of Object.entries(SHORT_NAMES)) {
    const body = source('kernel', 'src', ...file.split('/')).split(`fn ${name.split('::').at(-1)}() {`);
    assert.equal(body.length, 2, name);
    assert.match(body[1].split(/^ *#\[test\]$/m)[0], /SKIPPED short-name aliases/, name);
  }
  for (const name of SYSTEM_DISK_JUNCTIONS) {
    assert.equal(source('kernel', 'src', 'worktree_removing_tests.rs').split(`async fn ${name.split('::').at(-1)}() {`).length, 2, name);
  }
  assert.equal(source('contain', 'src', 'volume', 'tests.rs').split(`fn ${ANOTHER_VOLUME.split('::').at(-1)}() {`).length, 2);
  const looking = readdirSync(path.join(root, 'crates'), { recursive: true, encoding: 'utf8' }).map(f => f.replaceAll('\\', '/')).filter(f => f.endsWith('.rs'))
    .filter(f => source(...f.split('/')).includes('SKIPPED short-name aliases'));
  assert.deepEqual(looking.sort(), Object.values(SHORT_NAMES).map(f => 'kernel/src/' + f).sort(), 'a new one needs the system disk as well');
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
  assert.equal(conditionOf('node scripts/kernel-unit.mjs --check'), "runner.os == 'Linux' && (!matrix.shard || matrix.shard == 'core')");
  assert.doesNotMatch(unsampled(job), /continue-on-error/);
});

/** The shards in which each step of rust-kernel runs on a system, by the matrix and the conditions of ci.yml. */
function whereStepsRun(text, system) {
  const rows = matrixRows(text).filter(r => r.os === system);
  // In a job where everything went well, on a branch that writes the build cache and had none.
  const names = shard => ({
    runner: { os: SYSTEMS[system] }, matrix: { shard }, github: { ref: 'refs/heads/integration/next' },
    steps: { cache: { outputs: { 'cache-hit': '' } }, 'clippy-fault': { outcome: shard && shard !== 'core' ? 'skipped' : 'success' } },
    always: () => true, cancelled: () => false, contains: (list, item) => list.includes(item), fromJSON: JSON.parse,
  });
  const all = rustKernelJob(text).split(/^ {4}steps:\n/m)[1].replace(/^ *#.*\n/gm, '').split(/^ {6}- /m).slice(1);
  return all.map(step => {
    const condition = /^(?: {8})?if: (.+)$/m.exec(step)?.[1].replace(/^\$\{\{ (.+) \}\}$/, '$1').replace(/\.(cache-hit|clippy-fault)\b/g, "['$1']") ?? 'true';
    const on = rows.filter(r => { const n = names(r.shard); return new Function(...Object.keys(n), `return (${condition});`)(...Object.values(n)); }).map(r => r.shard);
    const title = /^ *(?:name|uses): ([^@\n]+)/m.exec(step)?.[1] ?? /^ *run: (.+)$/m.exec(step)[1];
    return [title, on.length === rows.length ? 'every' : on.join(' ')];
  });
}

test('split into shards, Linux loses no step: each one runs in every shard or in core, and only the whole test run is replaced', () => {
  const core = 'core', every = 'every', none = '';
  const expected = (linux, windows) => [
    ['Keep LF line endings in Git', windows], ['actions/checkout', every], ['pnpm/action-setup', every], ['actions/setup-node', every],
    ['Install locked dependencies', every], ['Install the pinned Rust toolchain', every], ['actions/cache/restore', every],
    ['Put temporary folders on the work disk', windows], ['Start to sample the machine', windows],
    ['cargo fmt --all --check', core], ['Build the tests', core], ['cargo clippy --locked --all-targets -- -D warnings', core],
    ['cargo clippy --locked -p agentflagship-kernel --all-targets --features fault-injection -- -D warnings', core],
    ['Check that every kernel test is in exactly one shard', linux && core],
    // One of these two: the whole run is the sum of the shards, which --check and every --shard make sure of.
    ['cargo test --locked -p agentflagship-kernel', none], ['node scripts/kernel-unit.mjs --shard ${{ matrix.shard }}', every],
    ['cargo test --locked -p agentflagship-kernel --features fault-injection --test fatal_exit', core], ['cargo test --locked -p contain', core],
    ['The tests that need the system disk', windows && core], ['Print the samples of the machine', windows],
    ['Leave our own crates out of the build cache', core], ['Save the build cache', core],
  ];
  assert.deepEqual(whereStepsRun(workflow, 'ubuntu-24.04'), expected(every, none));
  assert.deepEqual(whereStepsRun(workflow, 'windows-2025'), expected(none, every));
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

/** What is wrong with the shards of the jobs of ci.yml: a job with the parts i/n runs each of 1/n ... n/n once on each system. */
function partProblems(text) {
  const problems = [], parted = [];
  for (const job of text.split(/^jobs:\n/m)[1].split(/^(?= {2}[\w-]+:\n)/m)) {
    const name = /^ {2}([\w-]+):\n/.exec(job)?.[1];
    const matrix = /^ {6}matrix:\n((?: {8,}.*\n)+)/m.exec(job)?.[1].replace(/^ *#.*\n/gm, '') ?? '';
    if (!/matrix\.shard|^ +(- )?shard:/m.test(job)) continue;
    // The named shards: matrixProblems.
    if (name === 'rust-kernel') continue;
    parted.push(name);
    const rows = [...matrix.matchAll(/^ {10}- os: (\S+)\n {12}shard: (\d+)\/(\d+)\n/gm)];
    if (!rows.length || '        include:\n' + rows.map(r => r[0]).join('') !== matrix) { problems.push(`${name}: cannot read the matrix`); continue; }
    for (const os of new Set(rows.map(r => r[1]))) {
      const own = rows.filter(r => r[1] === os);
      const n = Math.max(...own.map(r => Number(r[3])));
      const got = own.map(r => `${r[2]}/${r[3]}`).sort().join(' ');
      const wanted = Array.from({ length: n }, (_, i) => `${i + 1}/${n}`).sort().join(' ');
      if (got !== wanted) problems.push(`${name}: ${os} runs the parts "${got}", expected "${wanted}"`);
    }
  }
  return { problems, parted };
}

test('every job in parts runs each part exactly once', () => {
  assert.deepEqual(partProblems(workflow), { problems: [], parted: ['rust-kernel-conformance'] });
  // On the same systems as the unit tests, so that no system is missing as a whole.
  const systems = text => [...new Set([...text.matchAll(/^ {10}- os: (\S+)$/gm)].map(m => m[1]))].sort();
  assert.deepEqual(systems(/^ {2}rust-kernel-conformance:\n(?:(?: {3,}.*)?\n)+/m.exec(workflow)[0]), systems(rustKernelJob(workflow)));
  assert.match(workflow, /^ {6}- run: pnpm test:kernel-rs --shard \$\{\{ matrix\.shard \}\}\n/m);
  for (const [from, to, problem] of [
    ['shard: 2/7', 'shard: 1/7', /"1\/7 1\/7 3\/7 .*expected "1\/7 2\/7/], ['shard: 7/7', 'shard: 7/8', /expected "1\/8 /], ['shard: 1/1', 'shard: 1/2', /expected "1\/2 2\/2"/],
    ['shard: 3/7', 'shard: three', /cannot read/],
  ]) {
    assert.equal(workflow.split(from + '\n').length, 2, from);
    assertProblem(partProblems(workflow.replace(from + '\n', to + '\n')).problems, problem);
  }
  const last = /^ {10}- os: \S+\n {12}shard: 7\/7\n/m.exec(workflow)[0];
  assertProblem(partProblems(workflow.replace(last, '')).problems, /expected "1\/7 .* 7\/7"/);
  assertProblem(partProblems(workflow.replace(last, last + last)).problems, /7\/7 7\/7"/);
});
