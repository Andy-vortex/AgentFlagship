// Clears away what the job `macos` of ci.yml leaves on our own Mac when it is cancelled or runs out of time: that
// machine is not new for each run, and what is left there disturbs the next one.
//
//   node scripts/own-mac-clean.mjs start    before anything is built; exit 1 = this machine is not clean, run nothing
//   node scripts/own-mac-clean.mjs end      as the last step, whatever became of the job
//
// It removes only what is certainly ours, and what it is not sure of it prints and leaves alone:
// - A folder in the temp folder that belongs to this account and has a name that only the tests and CI scripts of
//   this repository give (TEMP_NAMES), in the exact form in which they give it. The names that the product itself
//   gives are not among them: such a folder can hold somebody's work ("agentoffice-run-" is a work tree).
// - A process of this account whose program file is in the workspace of this job or in its build folder. The name of
//   a process, or a path among its arguments, proves nothing. So `node` with a script of ours is only printed.
// What is ours and does not go is an error: the step prints the list and fails.
import { spawnSync } from 'node:child_process';
import { chmodSync, lstatSync, readdirSync, realpathSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

// What follows the prefix: the six characters of mkdtemp, or what the Rust test puts there.
const MKDTEMP = '[A-Za-z0-9]{6}';
const PID = '[0-9]+';
/** [prefix, the rest of the name]. A test checks that each prefix is still in the sources. */
export const TEMP_NAMES = [
  // crates/: the unit tests (util::test_dir and three of their own), then tests/.
  ['af-kernel-rs-', '.+-[0-9a-f]{8}'],
  ['af-approve-', `${PID}-[0-9]+`],
  ['af-cli-find-test-', `.+-${PID}-[0-9]+`],
  ['af-rmatrix-', `${PID}-[0-9]+-[0-9]+`],
  ['af-kernel-rs-cycle-', `${PID}-[0-9]+`],
  ['af-kernel-rs-mcp-it-', `${PID}-[0-9]+`],
  ['af-fatal-', `.+-${PID}-[0-9]+`],
  ['af-handoff-', `.+-${PID}-[0-9]+-[0-9]+`],
  ['af-version-', `.+-${PID}-[0-9]+`],
  ['contain-posix-', `.+-${PID}`],
  ['contain-v10-', PID],
  ...[
    // packages/kernel-conformance
    'af-conformance-', 'af-conformance-ui-', 'af-conformance-mcp-', 'af-conformance-prompts-', 'af-bench-repo-',
    'af-checkpoint-prompts-', 'af-leftover-', 'af-long-prompt-', 'af-pause-', 'af-steps-',
    // packages/desktop: its tests, and the upgrade rehearsal
    'af-launch-smoke-', 'af-launch-test-', 'af-rehearse-', 'ao-crate-bundle-', 'ao-license-bundle-',
    // scripts/
    'af-app-happy-', 'af-app-mac-', 'af-app-measure-', 'af-app-page-', 'af-app-smoke-', 'af-app-standin-', 'af-app-test-',
    'af-app-timeout-', 'af-browser-bin-', 'af-browser-crowd-', 'af-browser-ctrl-', 'af-browser-env-', 'af-browser-selftest-',
    'af-fixture-nobin-', 'af-kernel-rs-sudo-', 'af-kernel-rs-timeout-', 'af-kernel-rs-tree-', 'af-offline-', 'af-own-mac-',
    'af-own-mac-clean-', 'af-pkg-smoke-', 'af-size-', 'af-verify-pkg-test-', 'af-versions-', 'ao-crate-licenses-',
    'ao-electron-lic-', 'ao-npm-licenses-', 'ao-npm-licenses-res-', 'audit-gate-test-', 'ci-fonts-', 'ci-timed-',
    'kernel-unit-', 'lint-budget-test-',
  ].map(prefix => [prefix, MKDTEMP]),
  // `af-legacy-${name}-`
  ['af-legacy-', `.+-${MKDTEMP}`],
];
const OURS = TEMP_NAMES.map(([prefix, rest]) => new RegExp(`^${prefix}${rest}$`));
// Looks like this repository, so it is worth a line in the log when it is not one of the above.
const SIMILAR = /^(af|ao|contain|agentflagship|agentoffice)-/;

/** The entries of the temp folder as { ours, similar }: names. Only a real folder of the user `uid` is ours. */
export function tempFolders(temp, uid) {
  const ours = [];
  const similar = [];
  for (const name of readdirSync(temp).sort()) {
    const named = OURS.some(pattern => pattern.test(name));
    if (!named && !SIMILAR.test(name)) continue;
    const stat = lstatSync(path.join(temp, name), { throwIfNoEntry: false });
    if (!stat) continue;
    (named && stat.isDirectory() && (uid === undefined || stat.uid === uid) ? ours : similar).push(name);
  }
  return { ours, similar };
}

/** Removes a folder and what is in it, without following a link and without entering another volume. */
export function removeFolder(folder) {
  const volume = lstatSync(path.dirname(folder)).dev;
  const open = dir => {
    const stat = lstatSync(dir);
    if (stat.dev !== volume) throw new Error('a volume is mounted at ' + dir);
    // Tests take rights away from folders; without them nothing inside can be removed.
    if ((stat.mode & 0o700) !== 0o700) chmodSync(dir, 0o700);
    for (const entry of readdirSync(dir, { withFileTypes: true })) if (entry.isDirectory()) open(path.join(dir, entry.name));
  };
  open(folder);
  rmSync(folder, { recursive: true, force: true });
}

const inside = (file, root) => file.startsWith(root + '/');
const mentions = (text, root) => text.includes(root + '/') || text.endsWith(root);
const identity = p => `${p.pid} ${p.started}`;
const describe = p => `pid ${p.pid}, of user ${p.uid}, since ${p.started}: ${p.args || p.command}`.replaceAll('::', ': :').slice(0, 400);

/**
 * Sorts the running processes: `ours` run a program file from one of the folders `roots`, `unsure` have something to
 * do with these folders and may be anybody's. This process and those that started it are neither.
 */
export function sortProcesses(processes, { roots, uid, self }) {
  const byPid = new Map(processes.map(p => [p.pid, p]));
  const mine = new Set();
  for (let pid = self; byPid.has(pid) && !mine.has(pid); pid = byPid.get(pid).ppid) mine.add(pid);
  const ours = [];
  const unsure = [];
  for (const p of processes) {
    if (mine.has(p.pid)) continue;
    // `command` is what the process was called with, which it can choose; so the system has to have that file loaded
    // as well. A file that is only loaded may be a library of ours in somebody else's program.
    if (p.uid === uid && p.loaded.includes(p.command) && roots.some(root => inside(p.command, root))) ours.push(p);
    else if (roots.some(root => mentions(p.args, root) || [p.cwd, p.command, ...p.loaded].some(f => f === root || inside(f, root)))) unsure.push(p);
  }
  return { ours, unsure };
}

/** Whether the process works in the folder or was given its path. `name` is unique enough to look for by itself. */
const uses = (p, name) => `${p.args} `.includes('/' + name) || [p.cwd, p.command, ...p.loaded].some(f => `${f}/`.includes(`/${name}/`));

/**
 * Ends what is ours, TERM first and KILL after some seconds. `look` is asked again before every round of signals, so
 * none goes to a pid that has become another process. Resolves to what is still there.
 */
export async function endProcesses({ look, kill, wait }) {
  let left = look();
  for (const signal of ['SIGTERM', 'SIGKILL']) {
    const asked = new Set();
    for (let i = 0; i < 5 && left.length; i++) {
      for (const p of left.filter(p => !asked.has(identity(p)))) {
        asked.add(identity(p));
        try {
          kill(p.pid, signal);
        } catch {
          // Gone in the meantime, or not allowed: the next look says which.
        }
      }
      await wait(1000);
      left = look();
    }
  }
  return left;
}

/** The whole step. Returns the problems: what is ours and is still there. */
export async function clean({ temp, roots, uid, self, list, kill, wait, say, remove = removeFolder }) {
  const sorted = () => sortProcesses(list(), { roots, uid, self });
  const before = sorted().ours;
  for (const p of before) say('ending ' + describe(p));
  const problems = (await endProcesses({ look: () => sorted().ours, kill, wait })).map(p => 'still running and cannot be ended: ' + describe(p));

  const { ours, similar } = tempFolders(temp, uid);
  const processes = list();
  let removed = 0;
  for (const name of ours) {
    const users = processes.filter(p => uses(p, name));
    if (users.length) {
      problems.push(`${name} is in use, so it stays, and who uses it is not certainly ours:`, ...users.map(p => '  ' + describe(p)));
      continue;
    }
    try {
      remove(path.join(temp, name));
      removed++;
    } catch (error) {
      problems.push(`${name} cannot be removed: ${error.message}`);
    }
  }
  say(`ended ${before.length} process(es), removed ${removed} of ${ours.length} folder(s) of ours`);
  for (const p of sorted().unsure) say('left alone, not certainly ours: ' + describe(p));
  for (const name of similar) say('left alone, not a folder that only CI makes: ' + name);
  return problems;
}

/** A folder that may be cleared of processes: not one that holds the account's own programs too. */
export function rootFolder(name, value, home) {
  if (!value || !path.isAbsolute(value)) throw new Error(`${name} is not set to a full path`);
  const root = realpathSync(value).replaceAll('\\', '/');
  if (root.split('/').filter(Boolean).length < 3 || `${home}/`.startsWith(root + '/')) throw new Error(`${name} is not a folder of this job alone: ${root}`);
  return root;
}

/**
 * The processes as [{ pid, ppid, uid, started, command, args, cwd, loaded }] from three outputs of macOS:
 * `ps -o pid=,ppid=,uid=,lstart=,comm=`, `ps -o pid=,args=` and `lsof -d cwd,txt -F pfn`.
 */
export function parseProcesses(ids, args, files) {
  const found = new Map();
  for (const line of ids.split('\n')) {
    const m = /^ *(\d+) +(\d+) +(\d+) +(\S+ +\S+ +\d+ +[\d:]+ +\d{4}) +(.*?) *$/.exec(line);
    if (m) found.set(Number(m[1]), { pid: Number(m[1]), ppid: Number(m[2]), uid: Number(m[3]), started: m[4].replace(/ +/g, ' '), command: m[5], args: '', cwd: '', loaded: [] });
    else if (line.trim()) throw new Error('cannot read this line of ps: ' + line);
  }
  for (const line of args.split('\n')) {
    const m = /^ *(\d+) (.*)$/.exec(line);
    if (m && found.has(Number(m[1]))) found.get(Number(m[1])).args = m[2].trim();
  }
  let p;
  let kind;
  for (const line of files.split('\n')) {
    if (line[0] === 'p') p = found.get(Number(line.slice(1)));
    else if (line[0] === 'f') kind = line.slice(1);
    else if (line[0] === 'n' && p && kind === 'cwd') p.cwd = line.slice(1);
    else if (line[0] === 'n' && p && kind === 'txt') p.loaded.push(line.slice(1));
  }
  return [...found.values()];
}

/** What runs on this Mac now. Throws when the system does not say: "none" must never be a guess. */
export function listProcesses() {
  const ask = (file, args, failed) => {
    const r = spawnSync(file, args, { encoding: 'utf8', timeout: 10_000, maxBuffer: 64 * 1024 * 1024, env: { LC_ALL: 'C', PATH: '/usr/bin:/bin:/usr/sbin:/sbin' } });
    if (r.error || failed(r)) throw new Error(`${file} does not answer: ${r.error?.message ?? r.signal ?? `exit ${r.status} ${r.stderr}`}`);
    return r.stdout;
  };
  const bad = r => r.status !== 0 || !r.stdout;
  const ids = ask('/bin/ps', ['-axww', '-o', 'pid=,ppid=,uid=,lstart=,comm='], bad);
  const args = ask('/bin/ps', ['-axww', '-o', 'pid=,args='], bad);
  // It also returns 1 when a process ended while it was looking. This process itself is always in the answer.
  const files = ask('/usr/sbin/lsof', ['-nPw', '-d', 'cwd,txt', '-F', 'pfn'], r => r.signal || r.status > 1 || !r.stdout.split('\n').includes('p' + process.pid));
  return parseProcesses(ids, args, files);
}

/** Throws anywhere but in a job on our own Mac: the script ends processes and removes folders. */
export function refuseElsewhere(platform, env) {
  if (platform !== 'darwin' || env.GITHUB_ACTIONS !== 'true' || env.RUNNER_ENVIRONMENT !== 'self-hosted') {
    throw new Error('this is for a job of GitHub Actions on our own Mac, and does nothing anywhere else');
  }
}

/** Throws when something is left, at the start as at the end. */
export function verdict(when, problems) {
  if (!problems.length) return;
  throw new Error(when === 'start' ? 'this Mac is not clean, so this run would prove nothing: see the lines above' : 'the job leaves something behind that cannot be cleared away: see the lines above');
}

async function main() {
  const [when, ...more] = process.argv.slice(2);
  if (!['start', 'end'].includes(when) || more.length) throw new Error('usage: node scripts/own-mac-clean.mjs start|end');
  refuseElsewhere(process.platform, process.env);
  const home = realpathSync(os.homedir());
  const temp = realpathSync(os.tmpdir());
  const roots = ['GITHUB_WORKSPACE', 'CARGO_TARGET_DIR'].map(name => rootFolder(name, process.env[name], home));
  console.log(`temp folder ${temp}; programs of ours are in ${roots.join(' and ')}`);
  const problems = await clean({
    temp, roots, uid: process.getuid(), self: process.pid, list: listProcesses, say: line => console.log(line),
    kill: (pid, signal) => process.kill(pid, signal), wait: ms => new Promise(resolve => { setTimeout(resolve, ms); }),
  });
  if (problems.length) console.log(problems.join('\n'));
  verdict(when, problems);
}

if (process.argv[1] && import.meta.url === pathToFileURL(realpathSync(process.argv[1])).href) {
  main().catch(error => {
    console.log(`::error title=${path.basename(fileURLToPath(import.meta.url))}::${error.message}`);
    process.exitCode = 1;
  });
}
