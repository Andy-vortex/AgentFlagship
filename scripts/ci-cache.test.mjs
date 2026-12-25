// Who writes the build caches of ci.yml. The repository has 10 GB for all branches, and a branch can read
// only its own caches and those of the default branch. On 2026-12-24 every block branch saved two debug
// caches of 1.6 GB, read them in 6 of 88 jobs, and pushed the caches of the integration branches out.
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import test from 'node:test';

const root = new URL('../', import.meta.url);
const read = name => readFileSync(new URL(name, root), 'utf8').replaceAll('\r\n', '\n').replace(/^ *#.*\n/gm, '');
const workflow = read('.github/workflows/ci.yml');
const jobs = new Map(workflow.split(/^jobs:\n/m)[1].split(/^(?= {2}[\w-]+:\n)/m).map(text => [/^ {2}([\w-]+):\n/.exec(text)?.[1], text]).filter(([name]) => name));
const steps = text => text.split(/^ {4}steps:\n/m)[1].split(/^ {6}- /m).slice(1);
const debugCache = step => /key: rust-debug-/.test(step);
const WRITERS = ['main', 'integration/stage1-merged', 'integration/next'];

/** Whether a step with this text runs; `tested` is the outcome of the kernel tests of this job. */
function runs(step, { ref, shard, hit, tested = 'success', cancelled = false }) {
  const code = /^ {8}if: \$\{\{ (.+) \}\}$/m.exec(step)?.[1];
  assert.ok(code, 'the step has no condition');
  const contains = (list, item) => {
    assert.ok(Array.isArray(list), 'contains() on a string would also match a part of a branch name');
    return list.includes(item);
  };
  return Boolean(new Function('github', 'matrix', 'steps', 'contains', 'fromJSON', 'cancelled', `return (${code.replace(/\.(cache-hit|test-shard)\b/g, "['$1']")});`)(
    { ref }, { shard }, {
      cache: { outputs: { 'cache-hit': hit } },
      test: { outcome: shard ? 'skipped' : tested }, 'test-shard': { outcome: shard ? tested : 'skipped' },
    }, contains, JSON.parse, () => cancelled));
}

test('only the integration branches write the debug build cache, once, from the job that has all of it', () => {
  // Every other step that names this cache only reads it. The job `macos` runs on the integration branches
  // (scripts/ci-macos.test.mjs), for pull requests and by hand.
  for (const [name, text] of jobs) {
    if (name === 'macos') continue;
    const writers = steps(text).filter(s => debugCache(s) && !/uses: actions\/cache\/restore@/.test(s));
    assert.equal(writers.length, name === 'rust-kernel' ? 1 : 0, name);
  }
  const all = steps(jobs.get('rust-kernel'));
  // The last two steps: after them nothing of our own is there any more, and a check would build it again.
  const save = all.at(-1), prune = all.at(-2);
  assert.match(all.find(s => /^ {8}id: test$/m.test(s)) ?? '', /^ {8}run: cargo test --locked -p agentflagship-kernel$/m);
  assert.match(all.find(s => /^ {8}id: test-shard$/m.test(s)) ?? '', /^ {8}run: node scripts\/kernel-unit\.mjs --shard /m);
  assert.match(save, /^name: Save the build cache\n[^]*uses: actions\/cache\/save@/);
  assert.match(prune, /^name: Leave our own crates out of the build cache\n[^]*run: cargo clean --locked -p agentflagship-kernel -p contain /);
  for (const step of [save, prune]) {
    const on = (branch, shard, hit = '') => runs(step, { ref: 'refs/heads/' + branch, shard, hit });
    for (const branch of WRITERS) {
      assert.deepEqual([on(branch), on(branch, 'core'), on(branch, 'local'), on(branch, 'local-runs')], [true, true, false, false], branch);
      // After red tests too, but not before they were built, and not when the job is stopped.
      for (const shard of [undefined, 'core']) {
        const after = more => runs(step, { ref: 'refs/heads/' + branch, shard, hit: '', ...more });
        assert.deepEqual([after({ tested: 'failure' }), after({ tested: 'skipped' }), after({ cancelled: true })], [true, false, false], branch);
      }
      // Nothing to write when it was restored.
      assert.equal(on(branch, undefined, 'true'), false, branch);
    }
    for (const branch of ['integration/some-block', 'integration/next-2', 'integration/stage1', 'next', 'probe/main']) assert.equal(on(branch), false, branch);
    assert.equal(runs(step, { ref: 'refs/pull/1/merge', shard: undefined, hit: '' }), false);
  }
});

test('the branches that write it are the ones that get a Mac', () => {
  const lists = [...workflow.matchAll(/fromJSON\('(\["refs[^']+)'\)/g)].map(([, list]) => JSON.parse(list));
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
