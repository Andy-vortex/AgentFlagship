// What scripts/own-mac-clean.mjs takes for ours, and that it touches nothing else. The folders are made for the
// test and the processes are made up, except in the last test, which runs on macOS only.
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { TEMP_NAMES, clean, endProcesses, listProcesses, parseProcesses, refuseElsewhere, removeFolder, rootFolder, sortProcesses, tempFolders, verdict } from './own-mac-clean.mjs';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const WS = '/Users/ci/runner/_work/repo/repo';
const BUILD = '/Users/ci/Library/Caches/agentflagship-ci/target-macOS-ARM64-abc';
const UID = 501;
const ME = 900;
const uid = process.getuid?.();
const scratch = t => {
  const dir = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'af-own-mac-clean-')));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
};
/** A process that runs `command`; the system has loaded that file. */
const proc = (pid, command, more = {}) => ({ pid, ppid: 1, uid: UID, started: 'Sun Dec 27 01:00:00 2026', command, args: command, cwd: '/', loaded: [command, '/usr/lib/dyld'], ...more });
const NODE = '/Users/ci/runner/_work/_tool/node/24/arm64/bin/node';
const where = { roots: [WS, BUILD], uid: UID, self: ME };

// One name of each kind, as the code that makes it writes it.
const OURS = [
  'af-kernel-rs-work tree-0a1b2c3d', 'af-kernel-rs-cycle-812-1766800000000000000', 'af-kernel-rs-mcp-it-812-1766800000000000000', 'af-kernel-rs-tree-aB3xYz',
  'af-approve-812-3', 'af-cli-find-test-path-812-3', 'af-rmatrix-812-3-1766800000000000000', 'af-fatal-two-812-0', 'af-handoff-a-812-0-17668', 'af-version-x-812-1',
  'contain-posix-kill-812', 'contain-v10-812', 'af-conformance-aB3xYz', 'af-conformance-ui-aB3xYz', 'af-legacy-v3-aB3xYz', 'af-leftover-aB3xYz', 'audit-gate-test-aB3xYz',
];
// What the product makes, for a user as well, and names that only look like one of ours.
const NOT_OURS = [
  'agentoffice-run-0a1b2c3d', 'agentoffice-check-0a1b2c3d-e5f', 'agentflagship-review-0a1b2c3d-e5f', 'af-prepare-0a1b2c3d-e5f', 'af-diff-0a1b2c3d-e5f6-4a', 'af-ready-aB3xYz',
  'af-kernel', 'af-kernel-rs-', 'af-kernel-rs-mine', 'af-kernel-rs-old-0a1b2c3d.zip', 'my-af-kernel-rs-x-0a1b2c3d', 'af-conformance-notes-of-mine', 'af-something-new-aB3xYz', 'contain-posix-kill',
];
const STRANGERS = ['com.apple.launchd.x', 'thumbs-aB3xYz', 'notes', 'kernel-unit-results'];

test('a folder is ours only by the exact name that the code gives it', t => {
  const temp = scratch(t);
  for (const name of [...OURS, ...NOT_OURS, ...STRANGERS]) mkdirSync(path.join(temp, name));
  // Neither a file nor a link is a folder that a test made, whatever its name.
  writeFileSync(path.join(temp, 'af-pause-aB3xYz'), 'x');
  symlinkSync(path.join(temp, 'notes'), path.join(temp, 'af-steps-aB3xYz'), 'junction');
  const found = tempFolders(temp, uid);
  assert.deepEqual(found.ours, [...OURS].sort());
  assert.deepEqual(found.similar, [...NOT_OURS.filter(n => !n.startsWith('my-')), 'af-pause-aB3xYz', 'af-steps-aB3xYz'].sort());
  // Somebody else's folder with such a name.
  if (uid !== undefined) assert.deepEqual(tempFolders(temp, uid + 1).ours, []);
});

test('every prefix in the table is one that the sources still use, and none that the product uses', () => {
  const read = (dir, wanted) => readdirSync(path.join(root, dir), { withFileTypes: true, recursive: true })
    .filter(e => e.isFile() && wanted.test(e.name) && !/node_modules|[\\/](dist|release|bundle)([\\/]|$)/.test(e.parentPath))
    .filter(e => !e.name.startsWith('own-mac-clean.')).map(e => [path.join(e.parentPath, e.name).replaceAll('\\', '/'), readFileSync(path.join(e.parentPath, e.name), 'utf8')]);
  const files = [...read('crates', /\.rs$/), ...read('scripts', /\.m[jt]s$/), ...['src', 'test'].flatMap(d => read('packages/kernel-conformance/' + d, /\.ts$/)),
    ...['src', 'test', 'scripts'].flatMap(d => read('packages/desktop/' + d, /\.(ts|mjs)$/))];
  const lines = files.flatMap(([file, text]) => text.split('\n').filter(l => /te?mp|TempDir/i.test(l)).map(l => [file, l]));
  for (const [prefix] of TEMP_NAMES) {
    if (prefix === 'af-own-mac-clean-') continue;
    const makers = lines.filter(([, l]) => ["'", '"', '`'].some(q => l.includes(q + prefix)));
    assert.ok(makers.length, `nothing makes a folder ${prefix}… any more: take it off TEMP_NAMES`);
    for (const [file] of makers) assert.doesNotMatch(file, /packages\/desktop\/src\//, prefix);
  }
  assert.equal(new Set(TEMP_NAMES.map(([p]) => p)).size, TEMP_NAMES.length);
  for (const name of ['agentoffice-', 'agentflagship-', 'af-prepare-', 'af-diff-', 'af-ready-']) assert.ok(!TEMP_NAMES.some(([p]) => p.startsWith(name)), name);
});

test('a process is ours only when its program file is in the workspace or the build folder', () => {
  const ours = [
    proc(10, BUILD + '/debug/deps/agentflagship_kernel-0a1b'), proc(11, WS + '/packages/desktop/release/mac-arm64/AgentFlagship.app/Contents/MacOS/AgentFlagship'),
  ];
  const unsure = [
    // node with our script: the program is node.
    proc(20, NODE, { args: `node ${WS}/packages/kernel-conformance/stubs/probe-child.mjs` }),
    // The name it was called with can be anything; the system has loaded another file.
    proc(21, BUILD + '/debug/agentflagship-kernel', { loaded: ['/bin/sleep', '/usr/lib/dyld'] }),
    // A library of ours in another program, a folder of ours as the working folder, and another account.
    proc(22, NODE, { loaded: [NODE, WS + '/node_modules/x/addon.node'] }), proc(23, '/bin/zsh', { cwd: WS }), proc(24, BUILD + '/debug/x', { uid: 0 }),
    proc(25, 'agentflagship-kernel', { cwd: BUILD, loaded: [BUILD + '/debug/agentflagship-kernel'] }),
  ];
  const others = [
    proc(30, '/Applications/AgentFlagship.app/Contents/MacOS/AgentFlagship'), proc(31, NODE, { args: 'node probe-child.mjs' }),
    proc(32, WS + '-2/target/debug/agentflagship-kernel'), proc(33, '/usr/local/bin/agentflagship-kernel'),
    // This process, its shell and the runner, whatever they have to do with the folders.
    proc(ME, NODE, { ppid: 901, args: `node ${WS}/scripts/own-mac-clean.mjs end`, cwd: WS }), proc(901, '/bin/bash', { ppid: 902, cwd: WS }), proc(902, WS + '/Runner.Worker'),
  ];
  const found = sortProcesses([...others, ...unsure, ...ours], where);
  assert.deepEqual(found.ours.map(p => p.pid), [10, 11]);
  assert.deepEqual(found.unsure.map(p => p.pid), unsure.map(p => p.pid));
});

/** A machine with these processes; `dies` says which signal ends which pid. */
function machine(processes, dies = () => true) {
  const signals = [];
  let now = processes;
  return {
    signals, list: () => now, set: next => { now = next; }, wait: async () => {},
    kill: (pid, signal) => {
      signals.push([pid, signal]);
      if (dies(pid, signal)) now = now.filter(p => p.pid !== pid);
      else throw new Error('kill EPERM');
    },
  };
}
async function run(temp, m, more = {}) {
  const said = [];
  const problems = await clean({ temp, ...where, uid, ...m, say: l => said.push(l), ...more });
  return { problems, said: said.join('\n') };
}
/** The same process, of the account that runs this test (Windows has no number for it). */
const here = p => ({ ...p, uid });

test('what is ours is cleared away; what may be anybody\'s gets no signal and is printed', async t => {
  const temp = scratch(t);
  for (const name of [OURS[0], OURS[4], NOT_OURS[0], 'notes']) mkdirSync(path.join(temp, name, 'inner'), { recursive: true });
  const m = machine([here(proc(10, BUILD + '/debug/kernel')), here(proc(20, NODE, { args: `node ${WS}/stubs/probe-child.mjs` })), here(proc(30, '/usr/bin/login')), here(proc(ME, NODE))]);
  const { problems, said } = await run(temp, m);
  assert.deepEqual(problems, []);
  assert.deepEqual(m.signals, [[10, 'SIGTERM']]);
  assert.deepEqual(readdirSync(temp).sort(), [NOT_OURS[0], 'notes']);
  assert.match(said, /^ended 1 process\(es\), removed 2 of 2 folder\(s\) of ours$/m);
  assert.match(said, /^left alone, not certainly ours: pid 20, .*probe-child\.mjs$/m);
  assert.match(said, /^left alone, not a folder that only CI makes: agentoffice-run-0a1b2c3d$/m);
  assert.doesNotMatch(said, /pid 30|notes/);
});

test('one that does not end on TERM gets KILL, and one that stays is a problem', async t => {
  const temp = scratch(t);
  const late = machine([here(proc(10, BUILD + '/debug/kernel'))], (_, signal) => signal === 'SIGKILL');
  assert.deepEqual((await run(temp, late)).problems, []);
  assert.deepEqual(late.signals, [[10, 'SIGTERM'], [10, 'SIGKILL']]);
  const never = machine([here(proc(10, BUILD + '/debug/kernel'))], () => false);
  const { problems } = await run(temp, never);
  assert.equal(problems.length, 1);
  assert.match(problems[0], /^still running and cannot be ended: pid 10, /);
});

test('a pid that has become another process gets no second signal', async () => {
  const kernel = proc(10, BUILD + '/debug/kernel');
  const m = machine([kernel], () => false);
  const kill = (pid, signal) => { try { m.kill(pid, signal); } finally { m.set([proc(10, '/usr/bin/login', { started: 'Sun Dec 27 01:00:09 2026' })]); } };
  assert.deepEqual(await endProcesses({ look: () => sortProcesses(m.list(), where).ours, kill, wait: m.wait }), []);
  assert.deepEqual(m.signals, [[10, 'SIGTERM']]);
});

test('a folder of ours that somebody uses, or that cannot be removed, stays and is a problem', async t => {
  const temp = scratch(t);
  const [a, b, c] = OURS;
  for (const name of [a, b, c]) mkdirSync(path.join(temp, name));
  const m = machine([here(proc(20, NODE, { cwd: `/private/var/T/${a}/home` })), here(proc(21, NODE, { args: `node /var/T/${b}/stub.mjs` }))]);
  const remove = folder => { if (folder.endsWith(c)) throw new Error('EPERM'); rmSync(folder, { recursive: true }); };
  const { problems } = await run(temp, m, { remove });
  assert.deepEqual(readdirSync(temp).sort(), [a, b, c].sort());
  assert.deepEqual(m.signals, []);
  assert.deepEqual(problems.filter(p => !p.startsWith('  ')).map(p => p.split(/ is in use| cannot be/)[0]).sort(), [a, b, c].sort());
  assert.match(problems.join('\n'), /^ {2}pid 20, /m);
});

test('removing a folder follows no link out of it', t => {
  const temp = scratch(t);
  mkdirSync(path.join(temp, 'mine'));
  writeFileSync(path.join(temp, 'mine', 'work'), 'x');
  mkdirSync(path.join(temp, 'af-x', 'deep', 'locked'), { recursive: true });
  symlinkSync(path.join(temp, 'mine'), path.join(temp, 'af-x', 'deep', 'link'), 'junction');
  writeFileSync(path.join(temp, 'af-x', 'deep', 'locked', 'file'), 'x');
  chmodSync(path.join(temp, 'af-x', 'deep', 'locked'), 0o000);
  removeFolder(path.join(temp, 'af-x'));
  assert.deepEqual([existsSync(path.join(temp, 'af-x')), readFileSync(path.join(temp, 'mine', 'work'), 'utf8')], [false, 'x']);
});

test('the answers of ps and lsof are read, and one that cannot be read is no "nothing runs"', () => {
  const ids = '    1     0     0 Sun Dec 27 01:00:00 2026     /sbin/launchd\n  812     1   501 Sun Dec  7 11:22:33 2026     /Users/ci/My Apps/kernel    \n';
  const args = '    1 /sbin/launchd\n  812 /Users/ci/My Apps/kernel --port 0\n';
  const files = 'p812\nfcwd\nn/Users/ci\nftxt\nn/Users/ci/My Apps/kernel\nftxt\nn/usr/lib/dyld\np999\nfcwd\nn/\n';
  assert.deepEqual(parseProcesses(ids, args, files)[1], {
    pid: 812, ppid: 1, uid: 501, started: 'Sun Dec 7 11:22:33 2026', command: '/Users/ci/My Apps/kernel', args: '/Users/ci/My Apps/kernel --port 0',
    cwd: '/Users/ci', loaded: ['/Users/ci/My Apps/kernel', '/usr/lib/dyld'],
  });
  assert.throws(() => parseProcesses(ids + 'ps: something new\n', args, files), /cannot read this line of ps/);
});

test('a folder that holds more than this job is not cleared of processes', t => {
  const dir = scratch(t).replaceAll('\\', '/');
  mkdirSync(dir + '/a/b/ws', { recursive: true });
  assert.equal(rootFolder('X', dir + '/a/b/ws', '/Users/ci'), dir + '/a/b/ws');
  assert.throws(() => rootFolder('X', dir + '/a', dir + '/a/b'), /not a folder of this job alone/);
  assert.throws(() => rootFolder('X', path.parse(dir).root, '/Users/ci'), /not a folder of this job alone/);
  for (const value of [undefined, '', 'target']) assert.throws(() => rootFolder('X', value, '/Users/ci'), /X is not set to a full path/);
});

test('whatever is left fails the step, at the start as at the end', () => {
  assert.throws(() => verdict('start', ['x']), /this Mac is not clean, so this run would prove nothing/);
  assert.throws(() => verdict('end', ['x']), /leaves something behind/);
  for (const when of ['start', 'end']) assert.equal(verdict(when, []), undefined);
});

test('the command does nothing on any other machine, and says so with exit 1', () => {
  const job = { GITHUB_ACTIONS: 'true', RUNNER_ENVIRONMENT: 'self-hosted' };
  assert.equal(refuseElsewhere('darwin', job), undefined);
  for (const [platform, env] of [['linux', job], ['win32', job], ['darwin', {}], ['darwin', { ...job, GITHUB_ACTIONS: '' }], ['darwin', { ...job, RUNNER_ENVIRONMENT: 'github-hosted' }]]) {
    assert.throws(() => refuseElsewhere(platform, env), /on our own Mac/, platform + JSON.stringify(env));
  }
  const script = path.join(root, 'scripts', 'own-mac-clean.mjs');
  const go = (args, env) => spawnSync(process.execPath, [script, ...args], { encoding: 'utf8', timeout: 60_000, env: { ...process.env, ...env } });
  for (const env of [{ GITHUB_ACTIONS: 'true', RUNNER_ENVIRONMENT: 'github-hosted' }, { GITHUB_ACTIONS: '', RUNNER_ENVIRONMENT: 'self-hosted' }]) {
    const r = go(['end'], env);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stdout, /^::error title=own-mac-clean\.mjs::this is for a job of GitHub Actions on our own Mac/m);
  }
  for (const args of [[], ['clean'], ['start', 'x']]) {
    const r = go(args);
    assert.equal(r.status, 1);
    assert.match(r.stdout, /usage: /);
  }
});

// Only processes that this test starts can get a signal: the workspace is a folder made here.
test('on a Mac: a program in the workspace is ended, node with a script from it is not', { skip: process.platform !== 'darwin' && 'ps and lsof of macOS' }, async t => {
  const dir = scratch(t);
  const temp = path.join(dir, 'temp');
  const ws = path.join(dir, 'a', 'ws');
  mkdirSync(path.join(temp, 'af-kernel-rs-x-0a1b2c3d'), { recursive: true });
  mkdirSync(path.join(ws, 'bin'), { recursive: true });
  copyFileSync(process.execPath, path.join(ws, 'bin', 'kernel'));
  chmodSync(path.join(ws, 'bin', 'kernel'), 0o755);
  writeFileSync(path.join(ws, 'stub.mjs'), 'console.log("up"); setInterval(() => {}, 1000);\n');
  const start = async file => {
    const child = spawn(file, [path.join(ws, 'stub.mjs')], { cwd: dir, stdio: ['ignore', 'pipe', 'inherit'] });
    t.after(() => child.kill('SIGKILL'));
    await new Promise((resolve, reject) => { child.stdout.once('data', resolve); child.once('exit', () => reject(new Error(file + ' did not start'))); });
    return child;
  };
  const kernel = await start(path.join(ws, 'bin', 'kernel'));
  const stub = await start(process.execPath);
  const said = [];
  const problems = await clean({
    temp, roots: [ws], uid, self: process.pid, list: listProcesses, say: l => said.push(l),
    kill: (pid, signal) => { assert.equal(pid, kernel.pid); process.kill(pid, signal); }, wait: ms => new Promise(r => { setTimeout(r, ms); }),
  });
  assert.deepEqual(problems, []);
  assert.equal(kernel.signalCode, 'SIGTERM');
  assert.deepEqual([stub.exitCode, stub.signalCode], [null, null]);
  assert.ok(said.some(l => l.startsWith(`left alone, not certainly ours: pid ${stub.pid},`)), said.join('\n'));
  assert.deepEqual(readdirSync(temp), []);
});
