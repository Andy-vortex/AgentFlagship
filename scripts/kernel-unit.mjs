// The Rust tests of agentflagship-kernel in shards. CI runs them on ubuntu-24.04 and windows-2025 as one
// rust-kernel job per shard, because in one job they no longer fit its 30-minute limit, and on macOS as one
// step per shard of the job macos; there core-runs and those
// that came after it in SHARDS are one step.
//
//   node scripts/kernel-unit.mjs --shard <name>    checks the shards, then runs one of them, or several (not the
//                                                  rest) at once where they do not need a job each
//   node scripts/kernel-unit.mjs --check [<file>]  only checks the shards, against the output of
//                                                  `cargo test ... -- --list` or a file holding it
//
// SHARDS below is the only place that says which test belongs where; the job matrix in ci.yml
// only names the shards, and the check compares the two. The check passes only if every test cargo
// lists is claimed by exactly one shard and selected by the libtest filters of that same shard.
import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const CRASH_MATRICES = [
  'local::writeback::tests::accept_matrix::', 'local::writeback::tests::r3_io_matrix::', 'local::writeback::tests::undo_and_matrix::',
];

// The modules of the orchestrator are named one by one, in one of the lists below or by `local_`: a new one
// is in no shard, and the check fails, until somebody who knows how long its tests take on Windows puts it in one.
// Each is known by the start of its name. The slowest, whole runs, are the first three lists.
const ORCHESTRATOR_RUNS = ['acc_r6b2_tests::', 'ask_again_tests::', 'check_permission_kept_tests::', 'dlv2d_rounds_tests::', 'dlv2d_tests::', 'lineup_flow_tests::', 'recovery_', 'worker'].map(m => 'orchestrator::' + m);
// Those that go on after a stop or a restart, and what is kept of a try that is done again.
const ORCHESTRATOR_CARRY = ['accdlv2c2_tests::', 'carry_on::', 'dlv2e_tests::', 'kept_refs::'].map(m => 'orchestrator::' + m);
// Those held to what a position allows, with the review of a batch and with work that comes late.
const ORCHESTRATOR_POSITIONS = ['batch_review::', 'late::', 'position_accept_tests::', 'position_planless_tests::', 'supervisor_fit_tests::', 'supervisor_swap_tests::'].map(m => 'orchestrator::' + m);
// What git itself says and does in the middle of a run, and a git that is slow, stuck or gone.
const ORCHESTRATOR_GIT = ['git_'].map(m => 'orchestrator::' + m);
// The work trees, and a run whose work is taken back.
const WORKTREES = [
  'orchestrator::take_back',
  'worktree::',
  'worktree_quarantine::',
];
// Whole runs on a local folder: what is in the way of the write-back there, or left over.
const LOCAL_KEPT = [
  'away_tests::',
  'in_use_tests::',
  'kept_tests::',
  'left_tests::',
].map(m => 'orchestrator::local_' + m);
// Those in which the record of an undo is lost or damaged.
const LOCAL_LOST = ['lost_tests::'].map(m => 'orchestrator::local_' + m);
// Those whose write-back or undo stopped, or is taken back, and those whose folder is gone.
const LOCAL_UNDO = [
  'early_undo_tests::',
  'gone_tests::',
  'reasons_tests::',
  'settle_tests::',
].map(m => 'orchestrator::local_' + m);
// The others, each of which takes little time. All are in core-modules: core has every other step of its job to do.
const ORCHESTRATOR_CORE = [
  'abort_tests::', 'accdlv2b_tests::', 'adjustment::', 'api_model::', 'api_worker::', 'approve::', 'budget::', 'chat::',
  'claude_quota::', 'claude_stream::', 'cleaner::', 'compact::', 'complexity::', 'control::', 'coverage::', 'degraded::', 'delivery::',
  'delivery_check::', 'direct::', 'dispatch::', 'dlv2c_tests::', 'exit_confirm::', 'finish::', 'graph::', 'insights::',
  'given::', 'intent::', 'js_syntax::', 'lineup::', 'live::', 'managed::', 'member_fixture_tests::', 'memory::',
  'mention::', 'nested::', 'org_stamp_tests::', 'orphans::', 'own_stash::', 'parse::', 'plan_approval_tests::', 'plan_gate::',
  'plan_gate_fixture_tests::', 'plan_gate_tests::', 'plan_json::', 'plan_revise::', 'planned_by::', 'planner::', 'planning::',
  'plans::', 'plugins::', 'position_limits::', 'preflight::', 'readback::', 'receipt::', 'recovery::', 'repair::', 'review::', 'route_sim::',
  'routing::', 'runs::', 'say::', 'scheduled_turn::', 'shown::', 'shown_tests::', 'skill_gate_tests::', 'skill_use::', 'stages::',
  'still_allowed::', 'stopping::', 'store::', 'teams::', 'tests::', 'text::', 'unattended::', 'unfinished_tests::', 'usage::', 'wrap_up::',
].map(m => 'orchestrator::' + m);

/**
 * `owns`: the start of the full test name. A shard runs the names that match its own `owns`; the
 * one shard with `rest: true` runs everything the other shards do not, so a test is never left out
 * even before the check fails. Its `owns` still lists each module of main.rs, also those whose tests
 * exist on one system only: a new top-level module has to be put into a shard here, by whoever
 * knows how long its tests take on Windows.
 * `integration: true` claims the tests of crates/kernel/tests/, whose names have no module.
 *
 * Seconds on windows-2025 (4 test threads) in run 51959596912, the slowest so far: local 330, local-crash
 * 570, local-states 545, local-runs 735, and by the times of its tests core 450 and core-runs 710, both
 * with what is core-git now. On top of that a job takes 5 to 7 minutes to set up and compile, and core
 * another 5 for the rest of its compiling, clippy, fatal_exit and contain. Our own Mac with 12 cores
 * (dc800dc3): local 169, local-crash 651, local-states 253, local-runs 84, and 77 for the three cores.
 * ubuntu-24.04 on a slow machine (91b88174, in one job, so by the times of the tests): core 162, local 105,
 * local-crash 36, local-states 195, local-runs 158, core-runs 339, core-git 128, local-undo 142.
 * The core-runs of these two had what is core-carry and core-positions now.
 *
 * windows-2025 in run 53075168024, by the times of the tests for the shards that were cut after it: local 503,
 * local-crash 275, local-states 532, core-runs 358, core-carry 463, core-positions 336, core 39 (and 60 for the
 * integration tests), core-modules 279, core-git 327, core-worktree 366, local-runs 403, local-kept 411,
 * local-undo 378, local-lost 450.
 * Before its tests a job took 7.5 to 9.5 minutes there, and core 18 with clippy and the rest.
 */
export const SHARDS = [
  {
    name: 'core',
    rest: true,
    integration: true,
    owns: [
      'access::', 'accounting::', 'cli::', 'cli_configs::', 'code_index::', 'consent::',
      'containment::', 'error::', 'external_read::', 'fsutil::', 'git_version::', 'install::', 'instance_lock::',
      'logging::', 'mcp::', 'net::', 'numbers::', 'open_files::', 'plan_routes::', 'process::',
      'provider_retry::', 'provider_routes::', 'providers::', 'quota::', 'relays::',
      'repo::', 'routes::', 'run_routes::', 'schedule::', 'secret::', 'server::',
      'settings_routes::', 'shutdown::', 'skills::', 'sources::', 'tests::', 'ui::', 'uploads::',
      'util::', 'workbench::', 'workspace_files::',
    ],
  },
  // Projects on a local folder: the mirror and the write-back.
  { name: 'local', owns: ['local::'], except: ['local::small_model_tests::', ...CRASH_MATRICES] },
  // A write-back that stops or fails at every point: about half the time of what local was with them
  // (815 seconds on windows-2025, run 51919229721), and on macOS more than a phase of the CI job has.
  { name: 'local-crash', owns: CRASH_MATRICES },
  // Every state a stopped write-back can be found in: 450 seconds in run 51692647197, where the shard above
  // would have come too near the limit with it.
  { name: 'local-states', owns: ['local::small_model_tests::'] },
  // Whole runs of the orchestrator on such a project.
  { name: 'local-runs', owns: ['orchestrator::local_'], except: [...LOCAL_KEPT, ...LOCAL_LOST, ...LOCAL_UNDO] },
  // Whole runs of the orchestrator on a repository, and what the user does in the middle of one. The job
  // of core, which has every other step as well, came to the 30 minutes with them (run 51959596912).
  // Three shards since 2026-12-31: as one they took 19 minutes on a fast machine of windows-2025 and were cancelled
  // at 30 on a slow one. By the times of their tests there each of the three has 480 to 520 seconds on the slow one.
  { name: 'core-runs', owns: ORCHESTRATOR_RUNS },
  // The runs in which git fails. With the work trees, core-worktree now, they come to 510 seconds since the
  // branch that asks git again before it believes a "no" (run 52062645439).
  { name: 'core-git', owns: ORCHESTRATOR_GIT },
  // Of the whole runs on a local folder those about an undo, and about one that was cut off: with these the job of
  // local-runs took 28 of its 30 minutes in run 52318613342, and did not get to the end in run 52427810967.
  { name: 'local-undo', owns: LOCAL_UNDO },
  { name: 'core-carry', owns: ORCHESTRATOR_CARRY },
  { name: 'core-positions', owns: ORCHESTRATOR_POSITIONS },
  // Cut out of core, core-git, local-runs and local-undo, whose jobs took 25.5, 20.5, 24 and 22.3 minutes on
  // windows-2025 in run 53075168024: a shard whose job takes more than 22 is cut. Core keeps what is not named.
  {
    name: 'core-modules',
    owns: [
      ...ORCHESTRATOR_CORE,
      'db::',
      'history::',
      'org::',
      'pty::',
      'world::',
    ],
  },
  { name: 'core-worktree', owns: WORKTREES },
  { name: 'local-kept', owns: LOCAL_KEPT },
  { name: 'local-lost', owns: LOCAL_LOST },
];

const CARGO_TEST = ['test', '--locked', '-p', 'agentflagship-kernel'];
const startsWithAny = (name, prefixes = []) => prefixes.some(p => name.startsWith(p));

/** True if `shard` says that the test `name` is its own. */
export function claims(shard, name) {
  if (shard.parts) return shard.parts.some(s => claims(s, name));
  if (!name.includes('::')) return Boolean(shard.integration);
  return startsWithAny(name, shard.owns) && !startsWithAny(name, shard.except);
}

/** The arguments after `--` that make libtest run `shard`. */
export function shardFilters(shard, shards = SHARDS) {
  if (!shard.rest) return [...shard.owns, ...(shard.except ?? []).flatMap(p => ['--skip', p])];
  return shards.filter(s => s !== shard).flatMap(s => s.owns.flatMap(p => ['--skip', p]));
}

/** The shards of these names as one; undefined for a name that is none, twice the same, or the rest with others. */
export function together(names, shards = SHARDS) {
  const found = names.map(n => shards.find(s => s.name === n));
  if (!found.length || found.includes(undefined) || new Set(found).size !== found.length) return undefined;
  if (found.length === 1) return found[0];
  if (found.some(s => s.rest)) return undefined;
  // Where one leaves out what another one owns, main() sees that cargo does not select all of them, and stops.
  return { name: names.join(' and '), parts: found, owns: found.flatMap(s => s.owns), except: found.flatMap(s => s.except ?? []) };
}

/** Whether libtest runs `name` with `filters`. It looks for them anywhere in the name; --skip wins. */
export function selects(filters, name) {
  const wanted = [];
  const skipped = [];
  for (let i = 0; i < filters.length; i++) {
    if (filters[i] === '--skip') skipped.push(filters[++i]);
    else wanted.push(filters[i]);
  }
  return !skipped.some(f => name.includes(f)) && (wanted.length === 0 || wanted.some(f => name.includes(f)));
}

/** Names in the output of `cargo test -- --list`; throws when the output is not complete. */
export function parseTestList(text) {
  const names = [];
  let inTarget = 0;
  let targets = 0;
  for (const line of text.split(/\r?\n/)) {
    const test = /^(\S+): (?:test|benchmark)$/.exec(line);
    if (test) {
      names.push(test[1]);
      inTarget++;
      continue;
    }
    const summary = /^(\d+) tests?, (\d+) benchmarks?$/.exec(line);
    if (!summary) continue;
    const said = Number(summary[1]) + Number(summary[2]);
    if (said !== inTarget) throw new Error(`the test list is not complete: read ${inTarget} names where it says ${said}`);
    inTarget = 0;
    targets++;
  }
  if (inTarget) throw new Error(`the test list is not complete: no total after the last ${inTarget} names`);
  if (!targets || !names.length) throw new Error('no tests in the test list');
  return names;
}

/** Problems of `shards` against the listed test `names`; an empty array means exactly one shard each. */
export function shardProblems(names, shards = SHARDS) {
  const problems = [];
  if (shards.filter(s => s.rest).length !== 1) problems.push('exactly one shard must have rest: true');
  const filters = shards.map(s => shardFilters(s, shards));
  const say = found => (found.length ? found.map(s => s.name).join(' and ') : 'no shard');
  for (const name of names) {
    const owners = shards.filter(s => claims(s, name));
    const runners = shards.filter((_, i) => selects(filters[i], name));
    if (owners.length !== 1) problems.push(`${name}: belongs to ${say(owners)}`);
    if (runners.length !== 1) problems.push(`${name}: is run by ${say(runners)}`);
    else if (owners.length === 1 && owners[0] !== runners[0]) {
      problems.push(`${name}: belongs to ${say(owners)} but is run by ${say(runners)}`);
    }
  }
  for (const s of shards) {
    if (!names.some(n => claims(s, n))) problems.push(`shard ${s.name} has no test`);
  }
  return problems;
}

/** The text of the rust-kernel job in ci.yml. */
export function rustKernelJob(workflow) {
  const job = /^ {2}rust-kernel:\n(?:(?: {3,}.*)?\n)+/m.exec(workflow.replaceAll('\r\n', '\n'));
  if (!job) throw new Error('ci.yml has no rust-kernel job');
  return job[0];
}

/** The rows of its matrix as [{ os, shard }]; shard is undefined where one job runs every test. */
export function matrixRows(workflow) {
  const include = /^ {8}include:\n((?: {10,}.*\n)+)/m.exec(rustKernelJob(workflow));
  const rows = [];
  for (const line of (include?.[1] ?? '').split('\n').filter(Boolean)) {
    const os = /^ {10}- os: (.+)$/.exec(line);
    const shard = /^ {12}shard: (\S+)$/.exec(line);
    if (os) rows.push({ os: os[1], shard: undefined });
    else if (shard && rows.length) rows.at(-1).shard = shard[1];
    else throw new Error('ci.yml: cannot read this line of the rust-kernel matrix: ' + line.trim());
  }
  return rows;
}

/** Problems of the job matrix: each system has one job for everything, or one job for each shard. */
export function matrixProblems(rows, shards = SHARDS) {
  const problems = rows.length ? [] : ['ci.yml: the rust-kernel matrix has no rows'];
  const wanted = shards.map(s => s.name).sort().join(' ');
  for (const os of new Set(rows.map(r => r.os))) {
    const found = rows.filter(r => r.os === os).map(r => r.shard);
    if (found.length === 1 && found[0] === undefined) continue;
    const got = found.map(s => s ?? '(all)').sort().join(' ');
    if (got !== wanted) problems.push(`ci.yml: ${os} runs the shards "${got}", expected "${wanted}"`);
  }
  return problems;
}

function main() {
  const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
  const cargo = (args, options) => {
    const result = spawnSync('cargo', args, { cwd: root, stdio: 'inherit', ...options });
    if (result.error) throw result.error;
    if (result.status !== 0) {
      console.error(`cargo ${args.join(' ')}: ${result.signal ?? 'exit ' + result.status}`);
      process.exit(result.status || 1);
    }
    return result.stdout;
  };
  const list = filters => parseTestList(cargo([...CARGO_TEST, '--', '--list', ...filters], {
    stdio: ['ignore', 'pipe', 'inherit'], encoding: 'utf8', maxBuffer: 64 * 1024 * 1024,
  }));

  const [mode, value, ...more] = process.argv.slice(2);
  const shard = mode === '--shard' ? together([value, ...more]) : undefined;
  if (!(shard || (mode === '--check' && !more.length))) {
    console.error('usage: node scripts/kernel-unit.mjs --check [<list file>] | --shard ' + SHARDS.map(s => s.name).join('|'));
    process.exit(1);
  }

  const names = mode === '--check' && value ? parseTestList(readFileSync(value, 'utf8')) : list([]);
  const problems = [
    ...shardProblems(names),
    ...matrixProblems(matrixRows(readFileSync(path.join(root, '.github', 'workflows', 'ci.yml'), 'utf8'))),
  ];
  if (problems.length) {
    console.error(problems.slice(0, 50).join('\n'));
    console.error(`${problems.length} problem(s): every kernel test must be in exactly one shard, see SHARDS in scripts/kernel-unit.mjs`);
    process.exit(1);
  }
  const counts = SHARDS.map(s => `${s.name} ${names.filter(n => claims(s, n)).length}`);
  console.log(`${names.length} kernel tests, each in exactly one shard: ${counts.join(', ')}`);
  if (mode === '--check') return;

  // Ask libtest itself, so that `selects` above cannot disagree with it unnoticed.
  const filters = shardFilters(shard);
  const own = names.filter(n => claims(shard, n));
  if (list(filters).sort().join('\n') !== own.sort().join('\n')) {
    console.error(`cargo does not select the ${own.length} tests of shard ${shard.name} with: ${filters.join(' ')}`);
    process.exit(1);
  }
  console.log(`shard ${shard.name}: ${own.length} tests, cargo ${CARGO_TEST.join(' ')} -- ${filters.join(' ')}`);
  cargo([...CARGO_TEST, '--', ...filters]);
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) main();
