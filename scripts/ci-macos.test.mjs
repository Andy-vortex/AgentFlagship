// The job `macos` of ci.yml does on one machine what verify, rust-kernel, rust-kernel-conformance and
// desktop-package do on the other systems. These tests hold it to that: the same steps in the same
// order, phases that neither depend on each other nor help each other, and no more time than those jobs.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const workflow = readFileSync(new URL('../.github/workflows/ci.yml', import.meta.url), 'utf8').replaceAll('\r\n', '\n');
const [head, body] = workflow.split(/^jobs:\n/m);
const jobs = new Map(body.split(/^(?= {2}[\w-]+:\n)/m).map(text => [/^ {2}([\w-]+):\n/.exec(text)?.[1], text]).filter(([name]) => name));
const MAC = "${{ inputs.macos || 'macos-15-intel' }}";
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
const isDynamic = s => s['timeout-minutes'].startsWith('$');
const action = s => s.uses?.split('@')[0];

test('macOS has one job, and no other job asks for a Mac', () => {
  assert.equal(own('macos', 'runs-on'), MAC);
  assert.equal(own('macos', 'name'), `macos (${MAC})`);
  for (const [name, text] of jobs) {
    if (name !== 'macos') assert.doesNotMatch(text.replace(/^ *#.*\n/gm, ''), /macos-15|inputs\.macos/, name);
  }
  assert.match(head, /^ {8}default: macos-15-intel\n {8}options:\n {10}- macos-15-intel\n {10}- macos-15\n/m);
  assert.ok(head.includes('group: ci-${{ github.workflow }}-${{ github.ref }}-' + MAC + '\n'));
  assert.doesNotMatch(jobs.get('macos'), /continue-on-error:/);
});

/** The value of a ${{ }} expression of the workflow for one event. */
function evaluate(expression, { event, ref, macos }) {
  const code = /^\$\{\{ (.+) \}\}$/.exec(expression ?? '')?.[1];
  assert.ok(code, `not one expression: ${expression}`);
  const contains = (list, item) => {
    assert.ok(Array.isArray(list), 'contains() on a string would also match a part of a branch name');
    return list.includes(item);
  };
  return new Function('github', 'inputs', 'contains', 'fromJSON', `return (${code});`)({ event_name: event, ref }, { macos }, contains, JSON.parse);
}

test('the integration branches and pull requests get an Intel Mac, other branches ask for none', () => {
  const machine = on => evaluate(own('macos', 'if'), on) ? evaluate(own('macos', 'runs-on'), on) : 'none';
  const push = branch => machine({ event: 'push', ref: 'refs/heads/' + branch });
  for (const branch of ['main', 'integration/stage1-merged', 'integration/next']) assert.equal(push(branch), 'macos-15-intel', branch);
  assert.equal(machine({ event: 'pull_request', ref: 'refs/pull/1/merge' }), 'macos-15-intel');
  for (const branch of ['integration/ci6-block-branches-off-intel', 'integration/next-2', 'integration/stage1', 'next', 'probe/main']) assert.equal(push(branch), 'none', branch);
  // By hand, any branch gets the machine that was asked for.
  for (const ref of ['refs/heads/integration/next', 'refs/heads/integration/some-block']) {
    assert.equal(machine({ event: 'workflow_dispatch', ref, macos: 'macos-15-intel' }), 'macos-15-intel');
    assert.equal(machine({ event: 'workflow_dispatch', ref, macos: 'macos-15' }), 'macos-15');
  }
});

test('only the job macos looks at the branch, and what it does is unchanged', () => {
  for (const [name, text] of jobs) {
    // Except for saving the debug build cache, which scripts/ci-cache.test.mjs holds to its branches.
    const checks = text.replace(/^ *#.*\n/gm, '').replace(/^ {6}- name: (Leave our own crates out of|Save) the build cache\n {8}if: .+\n/gm, '');
    if (name !== 'macos') assert.doesNotMatch(checks, /github\.(ref|event_name|head_ref|base_ref)|^ {4}if:/m, name);
  }
  // The whole job, byte for byte, without its condition and the comment above it. Its result on the
  // integration branches is the acceptance record: change this value only with a deliberate change of the job.
  const text = jobs.get('macos').replace(/^(?: {4}#.*\n)+ {4}if: .+\n/m, '').replace(/\n+(?: {2}#.*\n)*\n*$/, '\n');
  assert.equal(createHash('sha256').update(text).digest('hex'), '808afc3ce42b5e2f2936f6721a8398596d2ba50ddf1033779583a86d58344f47');
});

test('each phase runs every step that the job of its name has for macOS, in the same order', () => {
  const shared = ['actions/checkout', 'pnpm/action-setup', 'actions/setup-node'];
  const runsOnMac = {
    undefined: true, "runner.os == 'macOS'": true, "runner.os == 'Windows'": false, "runner.os == 'Linux'": false,
    '${{ !matrix.shard }}': true, "${{ !matrix.shard || matrix.shard == 'core' }}": true,
    '${{ matrix.shard }}': false, "${{ matrix.shard && matrix.shard != 'core' }}": false,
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
    });
    const got = phase(i + 1).filter(s => !/\] (Start.*|Check out|Time left|Save the build cache|Result)$/.test(s.name));
    assert.ok(wanted.length >= 6, job);
    assert.deepEqual(got.map(what), wanted.map(what), job);
  });
  // The tools those jobs install, once, before the first phase.
  const setup = all.filter(s => s.name.startsWith('[setup] ')).map(what);
  assert.deepEqual(setup, steps('verify').filter(s => shared.includes(action(s)) || s.run?.includes('rustup toolchain install')).map(what));
  // Every step belongs to a phase or to that setup.
  assert.equal(all.length, setup.length + [1, 2, 3, 4].reduce((n, i) => n + phase(i).length, 0));
  // An environment of its own exists only in the conformance job.
  for (const s of all) assert.equal(/AO_TEST_SUDO: '1'/.test(s.env ?? ''), s.name.startsWith('[3/4') && /\bnode\b|test/.test(s.run) && !!s.id && !/-(start|time|install)$/.test(s.id), s.name);
});

test('a phase needs only its own steps, and always gives its result', () => {
  PHASES.forEach(([job, id], i) => {
    const mine = phase(i + 1);
    let last = 'toolchain';
    for (const s of mine.filter(s => (s.id && s.id !== 'start') || action(s) === 'actions/cache/save')) {
      if (!s.id) {
        // It follows the step before it, and no step waits for it. Which step that may be: scripts/ci-cache.test.mjs.
        assert.equal(s.if, "${{ !cancelled() && steps." + last + ".outcome == 'success' && steps." + id + "-cache.outputs.cache-hit != 'true' }}");
        assert.equal(s.with, mine.find(r => r.id === id + '-cache').with, 'saves what it restores');
        continue;
      }
      assert.equal(s.if, "${{ !cancelled() && steps." + last + ".outcome == 'success' }}", s.name);
      assert.ok(s.id.startsWith(id + '-'), s.id);
      last = s.id;
    }
    const result = mine.at(-1);
    assert.equal(result.name, `[${i + 1}/4 ${job}] Result`);
    assert.equal(result.if, '${{ !cancelled() }}');
    // Fails unless the last check of the phase passed, so a check that never ran cannot look green.
    assert.ok(result.env.includes('OUTCOME: ${{ steps.' + last + '.outcome }}'), result.env);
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
    assert.match(start.run, /find "\$GITHUB_WORKSPACE" -mindepth 1 -maxdepth 1 -exec rm -rf \{\} \+/);
    assert.match(start.run, /rm -rf ~\/\.cargo\/registry /);
    assert.equal(action(checkout), 'actions/checkout');
    assert.equal(install.run, 'pnpm install --frozen-lockfile');
  }
});

test('no phase can take longer than the job of its name', () => {
  const limits = PHASES.map(([job]) => Number(own(job, 'timeout-minutes')));
  assert.equal(Number(own('macos', 'timeout-minutes')), limits.reduce((a, b) => a + b));
  assert.match(all[0].run, new RegExp(`\\+ ${limits[0]} \\* 60 `));
  PHASES.forEach(([job], i) => {
    const mine = i ? phase(i + 1) : all.slice(0, all.indexOf(phase(1).at(-1)) + 1);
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
      assert.match(clock.run, /PHASE_ENDS - \$\(date \+%s\)\) \/ 60 - RESERVE/);
      const later = mine.slice(k + 1);
      assert.ok(Number(/RESERVE: (\d+)/.exec(clock.env)[1]) >= fixed(later), `${s.name}: the steps after it may take ${fixed(later)} minutes`);
    });
  });
});

test('caches are never shared between Intel and Apple silicon', () => {
  const keys = workflow.match(/^ +key: .+$/gm);
  assert.ok(keys.length >= 15);
  for (const key of keys) assert.match(key, /\$\{\{ runner\.os \}\}-\$\{\{ runner\.arch \}\}/);
});
