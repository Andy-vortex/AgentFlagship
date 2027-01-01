// Who writes the build caches of ci.yml. The repository has 10 GB for all branches, and a branch can read
// only its own caches and those of the default branch. On 2026-12-24 every block branch saved two debug
// caches of 1.6 GB, read them in 6 of 88 jobs, and pushed the caches of the integration branches out.
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import test from 'node:test';
import { withoutScope } from './ci-changes.mjs';
import { matrixRows } from './kernel-unit.mjs';

const root = new URL('../', import.meta.url);
const read = name => readFileSync(new URL(name, root), 'utf8').replaceAll('\r\n', '\n').replace(/^ *#.*\n/gm, '');
const workflow = withoutScope(read('.github/workflows/ci.yml'));
const jobs = new Map(workflow.split(/^jobs:\n/m)[1].split(/^(?= {2}[\w-]+:\n)/m).map(text => [/^ {2}([\w-]+):\n/.exec(text)?.[1], text]).filter(([name]) => name));
const steps = text => text.split(/^ {4}steps:\n/m)[1].split(/^ {6}- /m).slice(1);
const debugCache = step => /key: rust-debug-/.test(step);
const WRITERS = ['main', 'integration/stage1-merged', 'integration/next'];

/** Whether a step with this text runs; `compiled` is the outcome of the last step of rust-kernel that compiles. */
function runs(step, { ref, shard, hit, compiled = 'success', cancelled = false }) {
  const code = /^ {8}if: \$\{\{ (.+) \}\}$/m.exec(step)?.[1];
  assert.ok(code, 'the step has no condition');
  const contains = (list, item) => {
    assert.ok(Array.isArray(list), 'contains() on a string would also match a part of a branch name');
    return list.includes(item);
  };
  return Boolean(new Function('github', 'matrix', 'steps', 'contains', 'fromJSON', 'cancelled', `return (${code.replace(/\.(cache-hit|clippy-fault)\b/g, "['$1']")});`)(
    { ref }, { shard }, {
      cache: { outputs: { 'cache-hit': hit } },
      'clippy-fault': { outcome: shard && shard !== 'core' ? 'skipped' : compiled },
    }, contains, JSON.parse, () => cancelled));
}

test('only the integration branches write the debug build cache, once, from the job that has all of it', () => {
  // Every other step that names this cache only reads it. The job `macos` runs only by hand
  // (scripts/ci-macos.test.mjs).
  for (const [name, text] of jobs) {
    if (name === 'macos') continue;
    const writers = steps(text).filter(s => debugCache(s) && !/uses: actions\/cache\/restore@/.test(s));
    assert.equal(writers.length, name === 'rust-kernel' ? 1 : 0, name);
  }
  const all = steps(jobs.get('rust-kernel'));
  // The last two steps: after them nothing of our own is there any more, and a check would build it again.
  const save = all.at(-1), prune = all.at(-2);
  assert.match(save, /^name: Save the build cache\n[^]*uses: actions\/cache\/save@/);
  assert.match(prune, /^name: Leave our own crates out of the build cache\n[^]*run: cargo clean --locked -p agentflagship-kernel -p contain /);
  for (const step of [save, prune]) {
    const on = (branch, shard, hit = '') => runs(step, { ref: 'refs/heads/' + branch, shard, hit });
    for (const branch of WRITERS) {
      assert.deepEqual([on(branch), on(branch, 'core'), on(branch, 'local'), on(branch, 'local-runs')], [true, true, false, false], branch);
      // Not when something did not compile or was not reached, and not when the job is stopped.
      for (const shard of [undefined, 'core']) {
        const after = more => runs(step, { ref: 'refs/heads/' + branch, shard, hit: '', ...more });
        assert.deepEqual([after({ compiled: 'failure' }), after({ compiled: 'skipped' }), after({ cancelled: true })], [false, false, false], branch);
      }
      // Nothing to write when it was restored.
      assert.equal(on(branch, undefined, 'true'), false, branch);
    }
    for (const branch of ['integration/some-block', 'integration/next-2', 'integration/stage1', 'next', 'probe/main']) assert.equal(on(branch), false, branch);
    assert.equal(runs(step, { ref: 'refs/pull/1/merge', shard: undefined, hit: '' }), false);
    // Of the jobs that there are, one on each system: none would leave every run without a cache, two would race.
    const rows = matrixRows(workflow);
    for (const branch of WRITERS) {
      assert.deepEqual(rows.filter(r => on(branch, r.shard)).map(r => r.os), [...new Set(rows.map(r => r.os))], branch);
    }
  }
});

/** The commands of a step, one per line of its script. */
function commands(step) {
  const block = /^ {8}run: \|\n((?: {10}.*\n?|\n)+)/m.exec(step)?.[1];
  return block ? block.split('\n').map(l => l.trim()).filter(Boolean) : [/^ {8}run: (.+)$/m.exec(step)?.[1] ?? /^run: (.+)$/m.exec(step)?.[1]].filter(Boolean);
}
const conditionOf = step => /^ {8}if: (.+)$/m.exec(step)?.[1] ?? '';
// What only compiles or downloads. A `cargo test` counts with --no-run alone; clippy checks the dependencies.
const COMPILES = /^(cargo (build|clippy|fetch) [^&|;]*|cargo test [^&|;]* --no-run|pnpm --filter @agent-office\/desktop package:dir)$/;

// On 2026-12-25 (run 51786894460) the job macos had no debug cache. The tests ran out of the time of their
// phase, so none was saved, and the next run would have started without one again.
test('whether a build cache is saved depends on what was compiled, never on a test', () => {
  const found = [];
  for (const [name, text] of jobs) {
    const all = steps(text);
    all.forEach((step, i) => {
      if (!/uses: actions\/cache\/save@/.test(step)) return;
      const where = name + ': ' + step.split('\n')[0];
      found.push(name);
      const condition = conditionOf(step);
      // Without !cancelled(), or with success() or failure(), every step before this one would count.
      assert.match(condition, /^\$\{\{ !cancelled\(\) && /, where);
      assert.doesNotMatch(condition, /\b(success|failure|always)\(|\bjob\./, where);
      const outcomes = [...condition.matchAll(/\bsteps\.([\w-]+)\.outcome\b/g)].map(m => m[1]);
      assert.equal(outcomes.length, 1, where + ' looks at the outcome of one step');
      assert.ok(condition.includes(`steps.${outcomes[0]}.outcome == 'success'`), where);
      const others = condition.replace(/\bsteps\.[\w-]+\.(outcome|outputs\.cache-hit)\b/g, '');
      assert.doesNotMatch(others, /\bsteps\b/, where);
      const at = all.findIndex(s => new RegExp(`^ {8}id: ${outcomes[0]}$`, 'm').test(s));
      assert.ok(at >= 0 && at < i, where);
      const compiled = commands(all[at]);
      assert.ok(compiled.length, where);
      for (const command of compiled) assert.match(command, COMPILES, `${where} depends on a step that does not only compile`);
      // A phase of macos can run out of time in its tests, so there the cache is saved before the first of them.
      if (name === 'macos') assert.equal(at, i - 1, where + ' comes right after the step that compiles');
    });
  }
  assert.deepEqual(found, ['rust-kernel', 'macos', 'macos', 'macos', 'macos']);
});

test('the debug cache is saved with every test binary built', () => {
  // A shard of the kernel tests is that same command with a filter, and so is a step that runs a few of them again.
  const unit = readFileSync(new URL('./kernel-unit.mjs', import.meta.url), 'utf8');
  assert.match(unit, /^const CARGO_TEST = \['test', '--locked', '-p', 'agentflagship-kernel'\];$/m);
  const tests = s => commands(s).map(c => c.replace(/^node scripts\/kernel-unit\.mjs --shard .+$/, 'cargo test --locked -p agentflagship-kernel').replace(/ -- --nocapture --exact [\w: ]+$/, '')).filter(c => /^cargo test /.test(c) && !/ --no-run$/.test(c));
  for (const [name, last] of [['rust-kernel', 'clippy-fault'], ['macos', 'kernel-clippy-fault']]) {
    const all = steps(jobs.get(name));
    const isBuild = s => /^name: '?(\[2\/4 rust-kernel\] )?Build the tests'?\n/.test(s);
    const build = all.filter(isBuild);
    assert.equal(build.length, 1, name);
    // Without --no-run, and with it in the step that builds them.
    const run = [...new Set(all.flatMap(tests))];
    assert.equal(run.length, 3, name);
    assert.deepEqual(commands(build[0]), run.map(c => c + ' --no-run'), name);
    // bash, because pwsh would go on after a command that failed.
    assert.match(build[0], /^ {8}shell: bash$/m, name);
    const at = all.findIndex(isBuild), end = all.findIndex(s => new RegExp(`^ {8}id: ${last}$`, 'm').test(s));
    assert.equal(all.slice(at, end + 1).flatMap(commands).filter(c => /^cargo clippy /.test(c)).length, 2, name);
    assert.ok(all.findIndex(s => tests(s).length > 0) > end, name);
  }
});

test('every step that writes it names the same branches', () => {
  const lists = [...workflow.matchAll(/fromJSON\('(\["refs[^']+)'\)/g)].map(([, list]) => JSON.parse(list));
  // The two steps, and the group of the workflow: the branches whose runs no other run cancels are the same ones.
  assert.equal(lists.length, 3);
  for (const list of lists) assert.deepEqual(list, WRITERS.map(b => 'refs/heads/' + b));
});

test('every shard reads the debug build cache that is written', () => {
  const [restore, save, ...more] = steps(jobs.get('rust-kernel')).filter(debugCache);
  assert.equal(more.length, 0);
  assert.match(restore, /^uses: actions\/cache\/restore@.+\n {8}id: cache\n {8}with:\n/);
  const what = step => step.split(/^ {8}with:\n/m)[1].trimEnd();
  assert.equal(what(save), what(restore));
  // The version keeps apart what was saved under the same Cargo.lock with other contents (v1: 1.6 GB).
  const key = "key: rust-debug-v2-${{ runner.os }}-${{ runner.arch }}-${{ hashFiles('rust-toolchain.toml', 'Cargo.lock') }}";
  for (const step of [restore, save]) assert.ok(step.includes(key), step);
});

test('a cache that any branch writes is one of the small ones', () => {
  for (const name of readdirSync(new URL('.github/workflows/', root))) {
    for (const step of read('.github/workflows/' + name).split(/^ {6}- /m).filter(s => /uses: actions\/cache@/.test(s))) {
      assert.match(step, /key: rust-release-/, name);
    }
  }
});
