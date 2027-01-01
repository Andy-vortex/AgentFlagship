// The job `macos` of ci.yml does on one machine what verify, rust-kernel, rust-kernel-conformance and
// desktop-package do on the other systems. These tests hold it to that: the same steps in the same
// order, phases that neither depend on each other nor help each other, and no more time than those jobs.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { withoutScope } from './ci-changes.mjs';
import { SHARDS, matrixRows } from './kernel-unit.mjs';

const workflow = withoutScope(readFileSync(new URL('../.github/workflows/ci.yml', import.meta.url), 'utf8').replaceAll('\r\n', '\n'));
const [head, body] = workflow.split(/^jobs:\n/m);
const jobs = new Map(body.split(/^(?= {2}[\w-]+:\n)/m).map(text => [/^ {2}([\w-]+):\n/.exec(text)?.[1], text]).filter(([name]) => name));
// What names the machine: in the job's name and its artifact.
const MAC = "${{ inputs.macos || 'none' }}";
// Our own Mac, for a run that was started by hand and asked for it; else one of GitHub's, by its literal name.
const OWN_MAC = ['self-hosted', 'macOS', 'ARM64', 'af-ci'];
const RUNS_ON = "${{ github.event_name == 'workflow_dispatch' && inputs.macos == 'self-hosted' && fromJSON('[\"self-hosted\", \"macOS\", \"ARM64\", \"af-ci\"]')"
  + " || github.event_name == 'workflow_dispatch' && inputs.macos == 'macos-15' && 'macos-15' || 'macos-15-intel' }}";
// The first one is the default.
const CHOICES = ['self-hosted', 'macos-15-intel', 'macos-15'];
// The phase, and the prefix of its step ids.
const PHASES = [['verify', 'verify'], ['rust-kernel', 'kernel'], ['rust-kernel-conformance', 'conformance'], ['desktop-package', 'package']];

/** The value of a job's own key. */
const own = (job, key) => new RegExp(`^ {4}${key}: (.+)$`, 'm').exec(jobs.get(job))?.[1];
/** The steps of a job as [{ name, id, if, uses, run, shell, env, with, 'timeout-minutes' }]; run aliases are resolved. */
function steps(job) {
  const anchors = {};
  return jobs.get(job).split(/^ {4}steps:\n/m)[1].split(/^ {6}- /m).slice(1).map(text => {
    const step = {};
    let key;
    for (const line of ('        ' + text).split('\n')) {
      const start = /^ {8}([\w-]+):(?: (.*))?$/.exec(line);
      if (start) step[key = start[1]] = start[2] ?? '';
      else if (/^ {10}/.test(line)) step[key] += '\n' + line.slice(10);
    }
    const anchor = /^&([\w-]+) (\|[^]*)$/.exec(step.run ?? '');
    if (anchor) step.run = anchors[anchor[1]] = anchor[2];
    else if (step.run?.startsWith('*')) step.run = anchors[step.run.slice(1)];
    if (step.name) step.name = step.name.replace(/^'(.*)'$/, '$1');
    return step;
  });
}
const all = steps('macos');
const phase = n => all.filter(s => s.name.startsWith(`[${n}/4 ${PHASES[n - 1][0]}] `));
// Steps for the machine that is ours, and the condition of those that only GitHub's machines run.
const ownMac = all.filter(s => s.name.startsWith('[own Mac] '));
const ON_HOSTED = "runner.environment == 'github-hosted'";
// The shards of the kernel tests on Windows, one job each; here one step each, `core` as the last.
const WINDOWS_SHARDS = matrixRows(workflow).filter(r => r.os === 'windows-2025').map(r => r.shard);
const shardOf = s => /^kernel-test-(.+?)(?:-time)?$/.exec(s.id ?? '')?.[1];
// What one step runs. core-runs and these are one: they take a few minutes there together, and the job
// gets no longer because Windows has a job more for each.
const WITH_CORE_RUNS = [
  'core-carry',
  'core-positions',
  'core-git',
  'local-undo',
  'core-modules',
  'core-worktree',
  'local-kept',
  'local-lost',
];
const TURNS = WINDOWS_SHARDS.filter(n => !WITH_CORE_RUNS.includes(n)).map(n => (n === 'core-runs' ? [n, ...WITH_CORE_RUNS].join(' ') : n));
const isDynamic = s => s['timeout-minutes'].startsWith('$');
const action = s => s.uses?.split('@')[0];

test('macOS has one job, and no other job asks for a Mac', () => {
  assert.equal(own('macos', 'runs-on'), RUNS_ON);
  assert.equal(own('macos', 'name'), `macos (${MAC})`);
  for (const [name, text] of jobs) {
    if (name !== 'macos') assert.doesNotMatch(text.replace(/^ *#.*\n/gm, ''), /macos-15|inputs\.macos/, name);
  }
  assert.ok(head.includes(`\n        default: ${CHOICES[0]}\n        options:\n${CHOICES.map(c => `          - ${c}\n`).join('')}\n`));
  assert.doesNotMatch(jobs.get('macos'), /continue-on-error:/);
});

/** The value of a ${{ }} expression of the workflow for one event. */
function evaluate(expression, { event, ref, macos, id }) {
  const code = /^\$\{\{ (.+) \}\}$/.exec(expression ?? '')?.[1];
  assert.ok(code, `not one expression: ${expression}`);
  const contains = (list, item) => {
    assert.ok(Array.isArray(list), 'contains() on a string would also match a part of a branch name');
    return list.includes(item);
  };
  return new Function('github', 'inputs', 'contains', 'fromJSON', `return (${code});`)({ event_name: event, ref, run_id: id }, { macos }, contains, JSON.parse);
}

test('only a run started by hand gets a Mac, by default our own', () => {
  const machine = on => evaluate(own('macos', 'if'), on) ? evaluate(own('macos', 'runs-on'), on) : 'none';
  const branches = ['main', 'integration/stage1-merged', 'integration/next', 'integration/some-block', 'baseline/x'];
  // Our own Mac is not always on, and GitHub's do not finish or are not there: a push must neither wait nor go red.
  for (const branch of branches) assert.equal(machine({ event: 'push', ref: 'refs/heads/' + branch }), 'none', branch);
  assert.equal(machine({ event: 'pull_request', ref: 'refs/pull/1/merge' }), 'none');
  // By hand, any branch gets the machine that was asked for.
  const byDefault = /^ {8}default: (.+)$/m.exec(head)[1];
  for (const ref of branches.map(b => 'refs/heads/' + b)) {
    assert.deepEqual(machine({ event: 'workflow_dispatch', ref, macos: byDefault }), OWN_MAC);
    assert.deepEqual(CHOICES.map(macos => machine({ event: 'workflow_dispatch', ref, macos })), [OWN_MAC, 'macos-15-intel', 'macos-15']);
  }
});

test('a newer push cancels the run of an older one only on a block branch, and nothing cancels a run started by hand', () => {
  assert.match(head, /^ {2}cancel-in-progress: true$/m);
  const last = /^ {2}group: ci-\$\{\{ github\.workflow \}\}-\$\{\{ github\.ref \}\}-(.+)$/m.exec(head)[1];
  let id = 100;
  const group = (event, ref) => `${ref}-${evaluate(last, { event, ref, id: ++id })}`;
  // A second one of the same kind on the same branch, and a push after a run by hand.
  const cancels = (one, two, ref) => group(one, ref) === group(two, ref);
  for (const ref of ['refs/heads/integration/some-block', 'refs/heads/integration/next-2', 'refs/heads/ui/world']) {
    assert.deepEqual([cancels('push', 'push', ref), cancels('workflow_dispatch', 'push', ref), cancels('workflow_dispatch', 'workflow_dispatch', ref)], [true, false, false], ref);
  }
  assert.ok(cancels('pull_request', 'pull_request', 'refs/pull/1/merge'));
  // Two pushes in one group would not only cancel: GitHub also drops the one that waits when a third comes.
  for (const branch of ['main', 'integration/stage1-merged', 'integration/next']) {
    for (const event of ['push', 'workflow_dispatch']) assert.ok(!cancels(event, 'push', 'refs/heads/' + branch), branch);
  }
});

test('every push runs the checks, except on a branch that is only for keeping work', () => {
  assert.match(head, /^on:\n {2}push:\n(?: {4}#.*\n)* {4}branches: \['\*\*', '!wip\/\*\*'\]\n {2}pull_request:\n {2}workflow_dispatch:\n/m);
  // No job may be told to skip by the name of its branch either, see "no other job looks at the branch or the event".
});

// The repository is public and that Mac is somebody's own.
test('only a run started by hand can reach our own Mac', () => {
  const runsOn = own('macos', 'runs-on');
  const events = ['push', 'pull_request', 'pull_request_target', 'schedule', 'workflow_call', 'workflow_run', 'repository_dispatch',
    'merge_group', 'issue_comment', 'release', 'something_new', '', undefined];
  for (const event of events) {
    for (const macos of [...CHOICES, 'anything else', '', undefined]) {
      assert.equal(evaluate(runsOn, { event, ref: 'refs/heads/main', macos }), 'macos-15-intel', `${event} with ${macos}`);
    }
  }
  // An input that is not one of the choices never becomes a label.
  assert.equal(evaluate(runsOn, { event: 'workflow_dispatch', macos: 'af-ci' }), 'macos-15-intel');
  // By its structure too: every alternative that names the machine asks for the event first.
  const alternatives = /^\$\{\{ (.+) \}\}$/.exec(runsOn)[1].split(' || ').filter(a => /self-hosted|af-ci/i.test(a));
  assert.equal(alternatives.length, 1);
  assert.ok(alternatives[0].startsWith("github.event_name == 'workflow_dispatch' && inputs.macos == 'self-hosted' && "), alternatives[0]);
});

test('no other job and no other workflow can ask for our own Mac', () => {
  const dir = new URL('../.github/workflows/', import.meta.url);
  // GitHub's machines by name. "macOS" or "ARM64" alone would already match our own.
  const HOSTED = /^(ubuntu-24\.04|windows-2025|macos-15-intel)$/;
  let checked = 0;
  for (const name of readdirSync(dir)) {
    let text = readFileSync(new URL(name, dir), 'utf8').replaceAll('\r\n', '\n').replace(/^ *#.*\n/gm, '');
    if (name === 'ci.yml') {
      for (const known of ['        default: self-hosted\n', '          - self-hosted\n', `    runs-on: ${RUNS_ON}\n`]) {
        assert.equal(text.split(known).length, 2, known);
        text = text.replace(known, () => '');
      }
      // The input: its default, its choice and its description.
      text = text.replace(/^ {8}description: .+\n/m, '');
    }
    assert.doesNotMatch(text, /self-hosted|af-ci/i, name);
    for (const [, value] of text.matchAll(/^ *(?:- )?["']?runs-on["']?\s*:(.*)$/gm)) {
      checked++;
      if (value.trim() === '${{ matrix.os }}') continue;
      assert.match(value.trim(), HOSTED, `${name}: runs-on`);
    }
    // Where matrix.os comes from: rows of `include`, or a list.
    if (text.includes('runs-on: ${{ matrix.os }}')) {
      const rows = [...text.matchAll(/^ {10}- os: (.+)$/gm)].map(m => m[1]);
      const lists = [...text.matchAll(/^ {8}os:(.*)\n((?: {10}- .+\n)*)/gm)].flatMap(m => {
        assert.equal(m[1], '', name);
        return m[2].trim().split('\n').map(l => l.trim().slice(2));
      });
      assert.ok(rows.length + lists.length > 0, name);
      for (const os of [...rows, ...lists]) assert.match(os, HOSTED, `${name}: matrix.os`);
    }
  }
  assert.ok(checked >= 13, `only ${checked} jobs were looked at`);
});

test('our own Mac has other work, and the log does not name it', () => {
  assert.deepEqual(ownMac.map(s => [s.id, s.if]), [...['own-before', 'own-build', 'own-node', 'own-clear', 'own-clean'].map(id => [id, "${{ runner.environment != 'github-hosted' }}"]),
    ['own-clear-end', "${{ always() && runner.environment != 'github-hosted' && steps.own-node.outcome == 'success' }}"]]);
  const [before] = ownMac;
  assert.deepEqual([all[1], all[2].id], [before, 'checkout']);
  // The first thing it does: every later line of the log has *** in place of the home folder.
  assert.match(before.run, /^\|\n(#.*\n)*echo "::add-mask::\$HOME"\n/);
  assert.equal(workflow.match(/CARGO_BUILD_JOBS=/g).length, 1);
  for (const s of all) assert.doesNotMatch(s.run ?? '', /\bsudo\b|\bwhoami\b|\bhostname\b|\bprintenv\b|\bscutil\b|^ *(env|set|id)$/m, s.name);
});

test('our own Mac is cleared before the first step that builds, and again as the last thing', () => {
  const [start, end] = ['own-clear', 'own-clear-end'].map(id => all.find(s => s.id === id));
  // scripts/own-mac-clean.mjs has its own test. It needs Node, and the steps after it have no condition that would
  // let them run when it fails; without "toolchain" no phase starts.
  assert.deepEqual([start.run, end.run], ['node scripts/own-mac-clean.mjs start', 'node scripts/own-mac-clean.mjs end']);
  const from = all.indexOf(start);
  assert.equal(all[from - 1].id, 'own-node');
  const until = all.findIndex(s => s.id === 'toolchain');
  assert.ok(until > from);
  for (const s of all.slice(from + 1, until + 1)) assert.ok(s.if === undefined || !/always|cancelled|failure/.test(s.if), s.name);
  for (const n of [1, 2, 3, 4]) assert.ok(phase(n).filter(s => /-(install|start)$/.test(s.id ?? '')).some(s => s.if === "${{ !cancelled() && steps.toolchain.outcome == 'success' }}"), String(n));
  assert.equal(all.at(-1), end);
});

test('every Mac runs the same tests', () => {
  // Which machine it is decides about the caches, Node and what is kept, and never about a test or its environment.
  const mentions = s => /runner\.environment|RUNNER_ENVIRONMENT|inputs\.macos/.test(Object.values(s).join('\n'));
  const names = all.filter(s => mentions(s) && !ownMac.includes(s) && !/^actions\/cache\//.test(s.uses ?? '')).map(s => s.name);
  assert.deepEqual(names, ['[setup] Node', ...[2, 3, 4].map(n => phase(n)[0].name), '[4/4 desktop-package] Upload sanitized desktop smoke logs on failure']);
  const env = all.filter(s => s.env?.includes('AO_TEST')).map(s => [s.id, s.env.trim()]);
  assert.deepEqual(env, ['suite', 'launcher', 'rehearsal', 'image'].map(id => ['conformance-' + id, "AO_TEST_SUDO: '1'"]));
  assert.doesNotMatch(jobs.get('macos').split(/^ {4}steps:\n/m)[0], /AO_/);
});

test('our own Mac exchanges little with GitHub', () => {
  // No cache of GitHub's, neither ours nor the one of setup-node.
  const cached = all.filter(s => /^actions\/cache(\/|$)/.test(action(s) ?? ''));
  assert.equal(cached.length, 8);
  for (const s of cached) assert.ok(s.if.endsWith(' && ' + ON_HOSTED + ' }}'), s.name);
  const node = all.filter(s => action(s) === 'actions/setup-node');
  assert.deepEqual(node.map(s => [s.id, s.if, /^cache: /m.test(s.with)]),
    [['own-node', "${{ runner.environment != 'github-hosted' }}", false], ['node', '${{ ' + ON_HOSTED + ' }}', true]]);
  // The checkouts keep .git, clean the rest and fetch one commit: the defaults, so nothing may be set.
  const checkouts = all.filter(s => action(s) === 'actions/checkout');
  assert.equal(checkouts.length, 4);
  for (const s of checkouts) assert.equal(s.with.trim(), 'persist-credentials: false', s.name);
  // Only the logs of a failed launch are uploaded.
  const uploads = all.filter(s => action(s) === 'actions/upload-artifact');
  assert.deepEqual(uploads.map(s => [s.if, /^path: (.+)$/m.exec(s.with)[1]]),
    [["${{ !cancelled() && steps.package-launch.outcome != 'success' }}", '${{ runner.temp }}/desktop-app-smoke']]);
  // Proxies and mirrors come from the machine; no step sets or names one.
  assert.doesNotMatch(jobs.get('macos').replace(/^ *#.*\n/gm, ''),
    /https?:\/\/|_proxy|RUSTUP_|ELECTRON_|CARGO_HOME|CARGO_REGISTRIES|CARGO_SOURCE|registry[=:]|\.cargo\/config|\.npmrc|--proxy|mirror/i);
});

test('our own Mac needs no Node of its own', () => {
  // pnpm/action-setup runs the install script of pnpm, which calls `node`: GitHub's machines bring one, ours does not.
  const [own, hosted] = all.filter(s => action(s) === 'actions/setup-node');
  assert.deepEqual([own.id, hosted.id], ['own-node', 'node']);
  assert.equal(own.uses, hosted.uses);
  assert.equal(own.with.trim(), 'node-version-file: .node-version');
  assert.equal(hosted.with.trim().split('\n')[0].trim(), 'node-version-file: .node-version');
  const at = s => all.indexOf(s);
  const [pnpm, ...more] = all.filter(s => action(s) === 'pnpm/action-setup');
  assert.equal(more.length, 0);
  assert.ok(at(all.find(s => s.id === 'checkout')) < at(own), 'it reads .node-version');
  const early = all.slice(0, at(own)).filter(s => /\b(node|npm|npx|corepack|pnpm)\b(?!-)/.test(s.run?.replace(/^ *#.*$/gm, '') ?? ''));
  assert.deepEqual(early.map(s => s.name), []);
  assert.ok(at(own) < at(pnpm) && at(pnpm) < at(hosted));
  // Neither machine waits for both.
  assert.equal(own['timeout-minutes'], hosted['timeout-minutes']);
  // Nothing may be asked of the machine that it does not have: what is missing there is set up by the workflow.
  const scripts = all.map(s => s.run ?? '').join('\n').replace(/^ *#.*$/gm, '');
  assert.doesNotMatch(scripts, /(^|[\s;|&(])(brew|gh|python3?|pip3?|cmake|pkg-config|gtimeout|corepack|npx|wget)\s/m);
});

// The real scripts, on folders made for this. pkill and pgrep are replaced: they would look at this machine.
const BASH = process.platform === 'win32' ? 'C:/Program Files/Git/bin/bash.exe' : 'bash';
const noBash = process.platform === 'win32' && !existsSync(BASH) ? 'no Git Bash' : false;
function machine(t) {
  const root = mkdtempSync(path.join(os.tmpdir(), 'af-own-mac-')).replaceAll('\\', '/');
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const at = name => root + '/' + name;
  const put = (...names) => names.forEach(name => { mkdirSync(path.dirname(at(name)), { recursive: true }); writeFileSync(at(name), name); });
  put('home/.cargo/registry/crate', 'home/.agenthub/history.db', 'home/Library/Caches/electron/zip', 'ws/target/old', 'temp/file');
  const run = (step, environment, extra = {}) => {
    writeFileSync(at('env'), '');
    const env = { ...process.env, HOME: at('home'), GITHUB_WORKSPACE: at('ws'), GITHUB_ENV: at('env'), RUNNER_ENVIRONMENT: environment, PHASE: 'p', LIMIT: '30', ...extra };
    for (const key of ['CARGO_BUILD_JOBS', ...(extra.CARGO_TARGET_DIR ? [] : ['CARGO_TARGET_DIR'])]) delete env[key];
    const r = spawnSync(BASH, ['-eo', 'pipefail', '-c', 'echo "root=${HOME%/home}"; pkill() { echo "pkill $*"; return 1; }; pgrep() { return 1; }; sleep() { :; };\n' + (extra.FAKE ?? '') + step.run.replace(/^\|\n/, '')], { env, cwd: at('temp'), encoding: 'utf8' });
    // Git Bash writes the home folder in its own way.
    const mine = /^root=(.+)$/m.exec(r.stdout)?.[1] ?? root;
    const plain = text => text.replaceAll(mine, () => root);
    return { status: r.status, output: plain(r.stdout + r.stderr), env: plain(readFileSync(at('env'), 'utf8')) };
  };
  return { at, put, run };
}

test('our own Mac keeps one build for each toolchain and Cargo.lock, and its downloads', { skip: noBash }, t => {
  const { at, put, run } = machine(t);
  const [before, build] = ownMac;
  const keep = at('home/Library/Caches/agentflagship-ci');
  const first = run(before, 'self-hosted');
  assert.equal(first.status, 0, first.output);
  assert.equal(first.env, `CARGO_BUILD_JOBS=16\npnpm_config_store_dir=${keep}/pnpm-store\n`);
  assert.deepEqual(first.output.match(/^pkill .+$/gm), [`pkill -TERM -f ${at('ws')}/`, `pkill -TERM -f ${keep}/`]);

  assert.match(build.env, /^BUILD: target-\$\{\{ runner\.os \}\}-\$\{\{ runner\.arch \}\}-\$\{\{ hashFiles\('rust-toolchain\.toml', 'Cargo\.lock'\) \}\}$/m);
  put('home/Library/Caches/agentflagship-ci/target-old/debug/x', 'home/Library/Caches/agentflagship-ci/target-new/debug/x', 'home/Library/Caches/agentflagship-ci/pnpm-store/x');
  const second = run(build, 'self-hosted', { BUILD: 'target-new' });
  assert.equal(second.status, 0, second.output);
  assert.equal(second.env, `CARGO_TARGET_DIR=${keep}/target-new\n`);
  assert.deepEqual(readdirSync(keep).sort(), ['pnpm-store', 'target-new']);
  assert.ok(existsSync(keep + '/target-new/debug/x'));

  // The start of phases 2 to 4 removes nothing there, and everything on a machine of GitHub's.
  for (const n of [2, 3, 4]) {
    const start = run(phase(n)[0], 'self-hosted', { CARGO_TARGET_DIR: keep + '/target-new' });
    assert.equal(start.status, 0, start.output);
    assert.deepEqual(start.output.match(/^pkill .+$/gm), [`pkill -TERM -f ${at('ws')}/`, `pkill -TERM -f ${keep}/target-new/`]);
  }
  const kept = ['home/.cargo/registry/crate', 'home/.agenthub/history.db', 'home/Library/Caches/electron/zip', 'ws/target/old'];
  assert.deepEqual(kept.map(name => existsSync(at(name))), [true, true, true, true]);
  // Without the folder it must not come to `pkill -f /`.
  const lost = run(phase(2)[0], 'self-hosted');
  assert.notEqual(lost.status, 0);
  assert.doesNotMatch(lost.output, /^pkill .*-f \/$/m);
  assert.equal(run(phase(2)[0], 'github-hosted').status, 0);
  assert.deepEqual(kept.map(name => existsSync(at(name))), [false, false, false, false]);
});

test('what an earlier run or phase left running is ended, or the job is red and names the pid', { skip: noBash }, t => {
  const { at, run } = machine(t);
  const places = [[ownMac[0], {}], ...[2, 3, 4].map(n => [phase(n)[0], { CARGO_TARGET_DIR: at('home/builds') }])];
  // pid 58100 runs from the folder that ends in $LEFT, and is gone after the signal in $ENDS.
  const FAKE = `pkill() { echo "pkill $*"; [[ "$3" = */"$LEFT" ]] || return 1; if [ "$1" = "$ENDS" ]; then touch gone; else echo 'pkill: signalling pid 58100: Operation not permitted' >&2; fi; return 1; }
    pgrep() { [ "$PGREP" ] && return "$PGREP"; [[ "$2" = */"$LEFT" ]] && [ ! -e gone ] || return 1; if [ "$1" = -fl ]; then echo '58100 node probe-child.mjs'; else echo 58100; fi; }
  `;
  for (const [step, extra] of places) {
    const folders = ['ws/', step.id === 'own-before' ? 'agentflagship-ci/' : 'builds/'];
    for (const LEFT of folders) {
      const go = more => { rmSync(at('temp/gone'), { force: true }); return run(step, 'self-hosted', { ...extra, FAKE, LEFT, ...more }); };
      for (const ENDS of ['-TERM', '-KILL']) {
        const ended = go({ ENDS });
        assert.equal(ended.status, 0, ended.output);
      }
      const stays = go({ ENDS: 'nothing' });
      assert.equal(stays.status, 1, step.name + stays.output);
      assert.match(stays.output, /^::error::still running and cannot be ended, pid 58100 $/m);
      // An answer that is neither yes nor no is not "none left".
      assert.notEqual(go({ PGREP: '3' }).status, 0);
    }
  }
  // Nothing else in the job lets a failure pass: the listing of files for a log, and the signal that is checked right after.
  const lenient = all.flatMap(s => (s.run ?? '').split('\n').filter(l => /\|\| (true|:|echo|exit 0)|set \+e/.test(l)).map(l => l.trim()));
  assert.deepEqual([...new Set(lenient)].filter(l => !/^(find .* -ls|\S+ .*-print) \|\| true$/.test(l)), [
    'pkill -$signal -f "$1" || true', '[ -n "$(ls -A "${CARGO_TARGET_DIR:?}")" ] || exit 0',
    'pgrep -fl "$GITHUB_WORKSPACE/" || echo \'no process of an earlier phase is left\'',
  ]);
});

test('our own Mac compiles our own packages anew in every run, and keeps the dependencies', { skip: noBash }, t => {
  const { at, put, run } = machine(t);
  const clean = ownMac.find(s => s.id === 'own-clean');
  // Right after the toolchain is there, and before anything is compiled.
  assert.equal(all[all.indexOf(clean) - 1].id, 'toolchain');
  assert.ok(all.slice(0, all.indexOf(clean)).every(s => !/\bcargo (build|test|clippy|run)\b/.test(s.run ?? '')));
  const members = JSON.parse(/^members = (\[.+\])$/m.exec(readFileSync(new URL('../Cargo.toml', import.meta.url), 'utf8'))[1])
    .map(dir => /^name = "(.+)"$/m.exec(readFileSync(new URL('../' + dir + '/Cargo.toml', import.meta.url), 'utf8'))[1]);
  const calls = extra => run(clean, 'self-hosted', { FAKE: 'cargo() { echo "cargo $*"; };\n', CARGO_TARGET_DIR: at('home/builds'), ...extra });
  put('home/builds/debug/x');
  const both = calls();
  assert.equal(both.status, 0, both.output);
  // cargo clean -p looks at one profile at a time.
  const lines = both.output.match(/^cargo .+$/gm).map(l => l.split(' '));
  assert.deepEqual(lines.map(l => [l[1], l.includes('--release')]), [['clean', false], ['clean', true]]);
  for (const l of lines) assert.deepEqual(l.filter((_, i) => l[i - 1] === '-p').sort(), [...members].sort());
  assert.notEqual(calls({ FAKE: 'cargo() { return 101; };\n' }).status, 0);
  rmSync(at('home/builds/debug'), { recursive: true });
  const first = calls();
  assert.deepEqual([first.status, /^cargo /m.test(first.output)], [0, false]);
});

// What actions/checkout runs in a workspace that has a .git (src/git-directory-helper.ts at the pinned commit).
test('the checkout leaves nothing of the last phase in the workspace', t => {
  const { at, put } = machine(t);
  const git = (...args) => {
    const r = spawnSync('git', ['-c', 'user.name=x', '-c', 'user.email=x@example.invalid', '-c', 'core.autocrlf=false', ...args], { cwd: at('ws'), encoding: 'utf8' });
    assert.equal(r.status, 0, r.stderr);
    return r.stdout;
  };
  put('ws/tracked');
  writeFileSync(at('ws/.gitignore'), 'node_modules\n/target/\n*.log\n');
  git('init', '-q');
  git('add', 'tracked', '.gitignore');
  git('commit', '-qm', 'one');
  put('ws/node_modules/a/index.js', 'ws/untracked/file', 'ws/some.log', 'ws/packages/desktop/release/app');
  spawnSync('git', ['init', '-q', at('ws/nested')]);
  put('ws/nested/file');
  writeFileSync(at('ws/tracked'), 'changed');
  git('clean', '-ffdx');
  git('reset', '--hard', 'HEAD');
  assert.deepEqual(readdirSync(at('ws')).sort(), ['.git', '.gitignore', 'tracked']);
  assert.equal(readFileSync(at('ws/tracked'), 'utf8'), 'ws/tracked');
});

test('no other job looks at the branch or the event, and what the job macos does is unchanged', () => {
  for (const [name, text] of jobs) {
    // Except for saving the debug build cache, which scripts/ci-cache.test.mjs holds to its branches.
    const checks = text.replace(/^ *#.*\n/gm, '').replace(/^ {6}- name: (Leave our own crates out of|Save) the build cache\n {8}if: .+\n/gm, '');
    if (name !== 'macos') assert.doesNotMatch(checks, /github\.(ref|event_name|head_ref|base_ref)|^ {4}if:/m, name);
  }
  // The whole job, byte for byte, without its condition and the comment above it. Its result is the
  // acceptance record for macOS: change this value only with a deliberate change of the job.
  const text = jobs.get('macos').replace(/^(?: {4}#.*\n)+ {4}if: .+\n/m, '').replace(/\n+(?: {2}#.*\n)*\n*$/, '\n');
  assert.equal(createHash('sha256').update(text).digest('hex'), '0ca03de79cb406e392f79c35b4213b5d41a18fdac101c78619c24a17865ce49a');
});

test('each phase runs every step that the job of its name has for macOS, in the same order', () => {
  const shared = ['actions/checkout', 'pnpm/action-setup', 'actions/setup-node'];
  const runsOnMac = {
    undefined: true, "runner.os == 'macOS'": true, "runner.os == 'Windows'": false, "runner.os == 'Linux'": false,
    "runner.os == 'Linux' && (!matrix.shard || matrix.shard == 'core')": false,
    "always() && runner.os == 'Windows'": false,
    "runner.os == 'Windows' && matrix.shard == 'core'": false, "runner.os == 'Windows' && startsWith(matrix.shard, '1/')": false,
    '${{ !matrix.shard }}': false, "${{ !matrix.shard || matrix.shard == 'core' }}": true,
    '${{ matrix.shard }}': true, // One step for each shard, see below. "${{ matrix.shard && matrix.shard != 'core' }}": false,
    "startsWith(matrix.shard, '1/')": true, "runner.os == 'macOS' && startsWith(matrix.shard, '1/')": true,
    'failure()': true,
    "failure() && (steps.install.outcome == 'failure' || steps.native.outcome == 'failure')": true,
  };
  const what = s => ({
    run: s.run?.replace('${{ matrix.shard }}', '1/1').trimEnd(), shell: s.shell,
    uses: s.uses?.replace('actions/cache/restore@', 'actions/cache@'), // The job macos still saves its debug cache whole, under the name from before.
    with: s.with?.replace('${{ matrix.os }}', MAC).replace('key: rust-debug-v2-', 'key: rust-debug-').trimEnd(),
  });
  PHASES.forEach(([job], i) => {
    const wanted = steps(job).filter(s => !/ the build cache$/.test(s.name ?? '')).filter(s => {
      assert.ok(String(s.if) in runsOnMac, `${job}: does a step with this condition run on macOS? ${s.if}`);
      return runsOnMac[s.if] && !shared.includes(action(s)) && !s.run?.includes('rustup toolchain install');
    }).flatMap(s => (s.if !== '${{ matrix.shard }}' ? [s]
      : [...TURNS.filter(n => n !== 'core'), 'core'].map(n => ({ ...s, run: s.run.replace('${{ matrix.shard }}', n) }))));
    const got = phase(i + 1).filter(s => !/\] (Start.*|Check out|Time left|Save the build cache|Result)$/.test(s.name));
    assert.ok(wanted.length >= 6, job);
    assert.deepEqual(got.map(what), wanted.map(what), job);
  });
  // The tools those jobs install, once, before the first phase.
  const setup = all.filter(s => s.name.startsWith('[setup] ')).map(what);
  assert.deepEqual(setup, steps('verify').filter(s => shared.includes(action(s)) || s.run?.includes('rustup toolchain install')).map(what));
  // Every step belongs to a phase or to that setup, or is for our own Mac.
  assert.equal(all.length, ownMac.length + setup.length + [1, 2, 3, 4].reduce((n, i) => n + phase(i).length, 0));
  // An environment of its own exists only in the conformance job.
  for (const s of all) assert.equal(/AO_TEST_SUDO: '1'/.test(s.env ?? ''), s.name.startsWith('[3/4') && /\bnode\b|test/.test(s.run) && !!s.id && !/-(start|time|install)$/.test(s.id), s.name);
});

test('a phase needs only its own steps, and always gives its result', () => {
  PHASES.forEach(([job, id], i) => {
    const mine = phase(i + 1);
    let last = 'toolchain';
    let skippable; // The step that restores the cache: our own Mac skips it.
    for (const s of mine.filter(s => (s.id && s.id !== 'start') || action(s) === 'actions/cache/save')) {
      if (!s.id) {
        // It follows the step before it, and no step waits for it. Which step that may be: scripts/ci-cache.test.mjs.
        assert.equal(s.if, "${{ !cancelled() && steps." + last + ".outcome == 'success' && steps." + id + "-cache.outputs.cache-hit != 'true' && " + ON_HOSTED + ' }}');
        assert.equal(s.with, mine.find(r => r.id === id + '-cache').with, 'saves what it restores');
        continue;
      }
      assert.ok(s.id.startsWith(id + '-'), s.id);
      if (shardOf(s)) {
        // No shard waits for another one, and the steps after them wait for none: each says so by itself.
        const waitsFor = s.id.endsWith('-time') ? last : s.id + '-time';
        assert.equal(s.if, "${{ !cancelled() && steps." + waitsFor + ".outcome == 'success' }}", s.name);
        continue;
      }
      if (action(s) === 'actions/cache/restore') {
        assert.equal(s.if, "${{ !cancelled() && steps." + last + ".outcome == 'success' && " + ON_HOSTED + ' }}', s.name);
        skippable = s.id;
        continue;
      }
      // Where the cache is restored, a failure of that stops the phase as one of any other step does.
      const restored = skippable ? " && steps." + skippable + ".outcome != 'failure'" : '';
      assert.equal(s.if, "${{ !cancelled() && steps." + last + ".outcome == 'success'" + restored + ' }}', s.name);
      skippable = undefined;
      last = s.id;
    }
    const result = mine.at(-1);
    assert.equal(result.name, `[${i + 1}/4 ${job}] Result`);
    assert.equal(result.if, '${{ !cancelled() }}');
    // Fails unless the last check of the phase passed, so a check that never ran cannot look green.
    const shards = mine.filter(s => shardOf(s) && !s.id.endsWith('-time')).map(s => `steps.${s.id}.outcome == 'success' && `);
    assert.equal(shards.length, id === 'kernel' ? TURNS.length : 0);
    assert.equal(/^OUTCOME: (.+)$/m.exec(result.env)[1], `\${{ ${shards.join('')}steps.${last}.outcome${shards.length ? " || 'failure'" : ''} }}`);
    assert.match(result.run, /if \[ "\$OUTCOME" = success \]; then[^]*else[^]*exit 1\nfi/);
    assert.equal(mine.filter(s => action(s) === 'actions/cache/save').length, 1, job);
    for (const s of mine.filter(s => !s.id && s !== result && action(s) !== 'actions/cache/save')) {
      assert.match(s.if, /^\$\{\{ !cancelled\(\) && .*outcome (== 'failure'|!= 'success')/, s.name);
    }
  });
  const ids = all.map(s => s.id).filter(Boolean);
  assert.equal(new Set(ids).size, ids.length);
});

test('phases 2 to 4 start from an emptied workspace and a new checkout', () => {
  for (const n of [2, 3, 4]) {
    const [start, checkout, install] = phase(n);
    assert.equal(start['working-directory'], '${{ runner.temp }}');
    assert.match(start.run, /\nif \[ "\$RUNNER_ENVIRONMENT" = github-hosted \]; then\n {2}find "\$GITHUB_WORKSPACE" -mindepth 1 -maxdepth 1 -exec rm -rf \{\} \+\n {2}rm -rf ~\/\.cargo\/registry .*\nelse\n/);
    assert.equal(action(checkout), 'actions/checkout');
    assert.equal(install.run, 'pnpm install --frozen-lockfile');
  }
});

test('no phase can take longer than the job of its name', () => {
  // Our own Mac runs its own steps, and GitHub's machines the ones for the cache.
  for (const hosted of [true, false]) {
    checkTimes(s => (hosted ? !ownMac.includes(s) : !(s.if ?? '').includes(ON_HOSTED)));
  }
});

test('the kernel tests run once, in the shards of Windows, and each shard gets the time that all had as one step', { skip: noBash }, t => {
  const runs = all.filter(s => shardOf(s) && !s.id.endsWith('-time'));
  // A step has the name of its first shard, and TURNS has every shard once.
  const first = turn => turn.split(' ')[0];
  assert.deepEqual(runs.map(shardOf).sort(), TURNS.map(first).sort());
  assert.deepEqual(TURNS.flatMap(turn => turn.split(' ')).sort(), [...WINDOWS_SHARDS].sort());
  assert.deepEqual([...WINDOWS_SHARDS].sort(), SHARDS.map(s => s.name).sort());
  for (const s of runs) assert.equal(s.run, 'node scripts/kernel-unit.mjs --shard ' + TURNS.find(turn => first(turn) === shardOf(s)));
  // As the job of that shard on Windows, the last one goes on with fatal_exit and contain.
  assert.equal(shardOf(runs.at(-1)), 'core');
  assert.ok(all.every(s => s.run !== 'cargo test --locked -p agentflagship-kernel'));

  const { at, run } = machine(t);
  const minutes = (step, now, env) => {
    writeFileSync(at('output'), '');
    const r = run(step, 'self-hosted', { FAKE: `date() { echo ${now}; }\n`, GITHUB_OUTPUT: at('output'), RESERVE: /RESERVE: (\d+)/.exec(step.env)[1], ...env });
    for (const [, key, value] of r.env.matchAll(/^(\w+)=(.*)$/gm)) env[key] = value;
    return Number(/^minutes=(\d+)$/m.exec(readFileSync(at('output'), 'utf8'))?.[1] ?? 0);
  };
  const clocks = all.filter(s => shardOf(s) && s.id.endsWith('-time'));
  assert.equal(clocks.length, runs.length);
  const plain = all.find(s => s.id === 'kernel-clippy-time');
  const fatal = all.find(s => s.id === 'kernel-fatal-exit-time');
  // What is left of the 30 minutes when the tests begin.
  for (const left of [28, 23.5, 10]) {
    const begin = 1_000_000;
    const PHASE_ENDS = String(begin + left * 60);
    const whole = minutes({ ...plain, env: clocks[0].env }, begin, { PHASE_ENDS });
    assert.equal(whole, Math.floor(left - 6));
    const env = { PHASE_ENDS };
    let now = begin;
    clocks.forEach((clock, i) => {
      if (i) now += [whole * 60, 5, 61, 700, 180][i - 1];
      assert.equal(minutes(clock, now, env), whole, `${clock.id}, ${left} minutes left`);
    });
    // After the last one the phase has what it would have after that one alone.
    assert.equal(minutes(fatal, now + 60, env), Math.floor(left - 1 - 5));
  }
  // With nothing left, no shard starts.
  assert.deepEqual(clocks.map(c => minutes(c, 1000, { PHASE_ENDS: '1300' })), clocks.map(() => 0));
});

function checkTimes(runsHere) {
  const limits = PHASES.map(([job]) => Number(own(job, 'timeout-minutes')));
  // rust-kernel counts once for each step with tests; on Windows each shard is a job of its own.
  const repeated = (TURNS.length - 1) * limits[1];
  assert.equal(Number(own('macos', 'timeout-minutes')), limits.reduce((a, b) => a + b) + repeated);
  assert.match(all[0].run, new RegExp(`\\+ ${limits[0]} \\* 60 `));
  // Runs only when the installation failed, and then neither the lint nor what follows it does: no time on top.
  const instead = all.find(s => s.name === '[1/4 verify] Native build diagnostics');
  assert.equal(instead.if, "${{ !cancelled() && (steps.verify-install.outcome == 'failure' || steps.verify-native.outcome == 'failure') }}");
  const lint = all.find(s => s.id === 'verify-lint');
  assert.match(lint.if, /&& steps\.verify-native\.outcome == 'success' &&/);
  assert.ok(Number(instead['timeout-minutes']) <= Number(lint['timeout-minutes']));
  // The phase rust-kernel is looked at once for each of these steps, without the others: that is what a job on Windows is.
  const looks = PHASES.flatMap(([job], i) => (i === 1 ? TURNS : [undefined]).map(turn => [job, i, turn]));
  looks.forEach(([job, i, turn]) => {
    const mine = (i ? phase(i + 1) : all.slice(0, all.indexOf(phase(1).at(-1)) + 1)).filter(s => runsHere(s) && s !== instead && (!shardOf(s) || turn.split(' ')[0] === shardOf(s)));
    // What clears our own Mac at the end is paid by the last phase.
    if (i === PHASES.length - 1) mine.push(...all.slice(all.indexOf(mine.at(-1)) + 1).filter(runsHere));
    if (i) assert.ok(mine[0].env.includes(`LIMIT: ${limits[i]}`), job);
    const fixed = list => list.filter(s => !isDynamic(s)).reduce((n, s) => {
      assert.match(s['timeout-minutes'], /^\d+$/, s.name);
      return n + Number(s['timeout-minutes']);
    }, 0);
    // Up to the first "Time left" only fixed limits count, and the steps that run even when it says no.
    const first = mine.findIndex(isDynamic);
    assert.ok(first > 0, job);
    const before = fixed([...mine.slice(0, first), ...mine.slice(first).filter(s => !s.id && action(s) !== 'actions/cache/save')]);
    assert.ok(before <= limits[i], `${job}: ${before} minutes may pass without a look at the time`);
    mine.forEach((s, k) => {
      if (!isDynamic(s)) return;
      const clock = mine[k - 1];
      assert.equal(clock.id, s.id + '-time');
      assert.equal(s['timeout-minutes'], '${{ fromJSON(steps.' + clock.id + ".outputs.minutes || '1') }}");
      // What it says is what is left without the reserve, to the letter: a minute more here is one more for a step.
      assert.deepEqual(clock.run.match(/^minutes=.*$/gm), [`minutes=$(( (PHASE_ENDS - ${shardOf(s) ? 'now' : '$(date +%s)'}) / 60 - RESERVE ))`], clock.id);
      assert.deepEqual(clock.run.match(/^echo "minutes=.*$/gm), ['echo "minutes=$minutes" >> "$GITHUB_OUTPUT"'], clock.id);
      const later = mine.slice(k + 1);
      assert.ok(Number(/RESERVE: (\d+)/.exec(clock.env)[1]) >= fixed(later), `${s.name}: the steps after it may take ${fixed(later)} minutes`);
    });
  });
}

test('the tests that need sudo run on Linux too', () => {
  const env = /^ {4}env:\n((?: {6}.+\n)+)/m.exec(jobs.get('rust-kernel-conformance'))[1];
  const value = /^ {6}AO_TEST_SUDO: (.+)$/m.exec(env)?.[1];
  const on = os => new Function('matrix', 'startsWith', `return (${/^\$\{\{ (.+) \}\}$/.exec(value)?.[1]});`)({ os }, (text, start) => text.startsWith(start));
  const machines = [...new Set([...jobs.get('rust-kernel-conformance').matchAll(/^ {10}- os: (.+)$/gm)].map(m => m[1]))];
  assert.deepEqual(machines.map(os => [os, on(os)]), [['ubuntu-24.04', '1'], ['windows-2025', '']]);
  // No step takes it back.
  assert.equal(jobs.get('rust-kernel-conformance').match(/AO_TEST_SUDO/g).length, 1);
});

test('a build cache belongs to one toolchain and one Cargo.lock', () => {
  const keys = [...workflow.matchAll(/^ +key: (rust-.+)$/gm)].map(m => m[1]);
  assert.ok(keys.length >= 14, String(keys.length));
  for (const key of keys) assert.ok(key.endsWith("-${{ hashFiles('rust-toolchain.toml', 'Cargo.lock') }}"), key + ': a build by another toolchain would be taken for ours');
});

test('caches are never shared between Intel and Apple silicon', () => {
  const keys = workflow.match(/^ +key: .+$/gm);
  assert.ok(keys.length >= 15);
  for (const key of keys) assert.match(key, /\$\{\{ runner\.os \}\}-\$\{\{ runner\.arch \}\}/);
});
