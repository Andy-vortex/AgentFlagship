// A push to a block branch runs only the jobs of ci.yml that its changes can touch (scripts/ci-changes.mjs). These
// tests hold what must not get lost by that: every job and every path is classified, a job runs for everything it
// reads, whatever is unclear means a full run, and the runs that count for a merge are never reduced.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { TABLE, alwaysFull, gate, groupsOf, matches, planFor } from './ci-changes.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const read = name => readFileSync(path.join(root, name), 'utf8').replaceAll('\r\n', '\n');
const workflow = read('.github/workflows/ci.yml');
const jobs = new Map(workflow.split(/^jobs:\n/m)[1].split(/^(?= {2}[\w-]+:\n)/m).map(text => [/^ {2}([\w-]+):\n/.exec(text)?.[1], text.replace(/^ *#.*\n/gm, '')]).filter(([name]) => name));
const ALL = Object.keys(TABLE.jobs);
const BROWSER = ['verify-desk-browser', 'verify-world-browser', 'verify-shop-browser', 'verify-view-browser', 'verify-local-folder-browser', 'verify-office3d-perf'];
const BRANCHES = ['main', 'integration/stage1-merged', 'integration/next'];

const listed = spawnSync('git', ['ls-files', '-z'], { cwd: root, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 });
assert.equal(listed.status, 0, listed.stderr);
const tracked = new Set(listed.stdout.split('\0').filter(Boolean));

test('every job of ci.yml is classified, waits for `changes`, and asks it for its own name', () => {
  assert.deepEqual([...jobs.keys()].sort(), [...ALL, ...Object.keys(TABLE.neverSkipped)].sort(), 'a new job goes into "jobs" of scripts/ci-changes.json');
  for (const [name, text] of jobs) {
    const own = (text.match(/^ {4}(needs|if):.*\n/gm) ?? []).join('');
    if (ALL.includes(name)) assert.equal(own, gate(name), name);
    else assert.doesNotMatch(own, /needs/, name);
  }
  for (const [name, groups] of Object.entries(TABLE.jobs)) {
    assert.ok(groups.length && groups.every(g => g in TABLE.groups && g !== 'all'), name);
  }
  // Lint, the types and every test of scripts/ read the whole repository.
  assert.deepEqual([...TABLE.jobs.verify].sort(), Object.keys(TABLE.groups).filter(g => g !== 'all').sort());
});

/** Whether GitHub starts this job, from its own `if:`. */
function starts(job, { result = 'success', skip, cancelled = false } = {}) {
  const code = /^ {4}if: \$\{\{ (.+) \}\}$/m.exec(jobs.get(job))[1];
  const contains = (list, item) => {
    assert.ok(Array.isArray(list), 'contains() on a string would also match a part of a name');
    return list.includes(item);
  };
  return Boolean(new Function('needs', 'contains', 'fromJSON', 'cancelled', `return (${code});`)({ changes: { result, outputs: { skip } } }, contains, JSON.parse, () => cancelled));
}

test('a job is skipped only when `changes` succeeded and named it', () => {
  for (const job of ALL) {
    assert.equal(starts(job, { skip: '[]' }), true, job);
    assert.equal(starts(job, { skip: JSON.stringify([job]) }), false, job);
    assert.equal(starts(job, { skip: JSON.stringify(ALL.filter(j => j !== job)) }), true, job);
    // `changes` failed, had no machine, or said nothing: also when it had already written its answer.
    for (const result of ['failure', 'cancelled', 'skipped']) {
      for (const skip of [undefined, '', JSON.stringify(ALL)]) assert.equal(starts(job, { result, skip }), true, `${job} after ${result}`);
    }
    for (const skip of [undefined, '']) assert.equal(starts(job, { skip }), true, job);
    // A newer push stops the run.
    assert.equal(starts(job, { skip: '[]', cancelled: true }), false, job);
  }
});

test('the job `changes` is quick, has the history, and passes on what the script says', () => {
  const text = jobs.get('changes');
  assert.match(text, /^ {4}outputs:\n {6}skip: \$\{\{ steps\.plan\.outputs\.skip \}\}\n/m);
  assert.match(text, /^ {8}id: plan\n {8}timeout-minutes: \d+\n {8}run: node scripts\/ci-changes\.mjs\n/m);
  assert.match(text, /^ {10}fetch-depth: 0$/m);
  assert.doesNotMatch(text, /continue-on-error|\|\| true|install|actions\/cache/);
  // A job that runs into its own limit counts as cancelled, a step that does as failed.
  const limits = [...text.matchAll(/^ +timeout-minutes: (\d+)$/gm)].map(m => Number(m[1]));
  assert.equal(limits.length, 1 + text.split(/^ {6}- /m).length - 1);
  assert.ok(limits.slice(1).reduce((a, b) => a + b, 0) < limits[0]);
});

test('every path of the repository is classified, and no pattern is out of date', () => {
  const patterns = Object.entries(TABLE.groups).flatMap(([group, list]) => list.map(p => [group, p]));
  for (const [group, p] of patterns) assert.ok([...tracked].some(f => matches(p, f)), `${group}: nothing matches ${p}`);
  // Without a pattern a path means a full run, so this only asks for a decision about each new file or folder at the top.
  const classified = file => patterns.some(([, p]) => matches(p, file));
  const open = [...tracked].filter(f => !f.startsWith('scripts/') && !classified(f));
  assert.deepEqual(open, [], 'add these to scripts/ci-changes.json');
  for (const [file, groups] of Object.entries({
    'crates/kernel/src/main.rs': ['kernel'], 'crates/contain/Cargo.toml': ['kernel'], 'Cargo.lock': ['kernel'], 'rust-toolchain.toml': ['kernel'],
    'packages/kernel-conformance/stubs/scripted-cli.mjs': ['kernel'], 'docs/kernel-contract/openapi.yaml': ['kernel', 'docs'],
    'scripts/kernel-rs.mjs': ['kernel'], 'packages/shared/src/world.ts': ['kernel', 'ui'], 'packages/ui/index.html': ['ui'],
    'scripts/verify-desk-browser.py': ['ui'], 'scripts/office3d-budget.json': ['ui'], 'packages/desktop/src/main.ts': ['desktop'],
    'docs/CI-GATES.md': ['docs'], '.github/workflows/ci.yml': ['all'], '.github/actions/cjk-fonts/action.yml': ['all'], 'package.json': ['all'],
    'pnpm-lock.yaml': ['all'], 'pnpm-workspace.yaml': ['all'], 'scripts/ci-changes.json': ['all'], 'scripts/ci-changes.mjs': ['all'],
    'scripts/ci-timed.mjs': ['all'], 'scripts/npm-licenses.mjs': ['all'], 'LICENSE': ['all'],
  })) {
    assert.ok(tracked.has(file), file);
    assert.deepEqual(groupsOf(file), groups, file);
  }
  for (const file of ['new-folder/x.ts', 'packages/new/index.ts', 'scripts/new.mjs', 'crates.toml', 'package.json.bak', 'xCargo.toml', 'packages/uix/a.ts']) {
    assert.deepEqual(groupsOf(file), ['all'], file);
  }
});

const run = (...files) => planFor(files).run;
/** The tracked files that a path names: itself, or all below it. */
const under = name => (tracked.has(name) ? [name] : [...tracked].filter(f => f.startsWith(name + '/')));

test('the kernel jobs run for every file that the kernel or its black-box tests read outside their own folders', () => {
  const found = { 'rust-kernel': new Set(), 'rust-kernel-conformance': new Set() };
  const note = (job, name) => under(name).filter(f => !f.startsWith('crates/')).forEach(f => found[job].add(f));
  for (const file of [...tracked].filter(f => /^crates\/.*\.rs$/.test(f))) {
    const crate = file.split('/').slice(0, 2).join('/');
    // include_str!("../..") starts at the file, CARGO_MANIFEST_DIR at the crate.
    for (const [, up] of read(file).matchAll(/"\/?((?:\.\.\/)+[\w./-]+)"/g)) {
      for (const from of [path.posix.dirname(file), crate]) note('rust-kernel', path.posix.normalize(from + '/' + up));
    }
  }
  for (const file of [...tracked].filter(f => /^packages\/kernel-conformance\/(src|test)\/.*\.ts$/.test(f))) {
    for (const [, parts] of read(file).matchAll(/\brepoRoot, ((?:'[^']+'(?:, )?)+)\)/g)) note('rust-kernel-conformance', parts.match(/[^', ]+/g).join('/'));
  }
  // What was there when this was written, so that a search which finds nothing is noticed.
  for (const file of ['packages/ui/src/api/errors.ts', 'packages/ui/src/components/RecoveryPanel.tsx', 'packages/ui/test/fixtures/org-pay-cases.json',
    'packages/shared/src/org.ts', 'packages/desktop/test/history-v1.2.0.sql', 'docs/kernel-contract/mcp-tools.json']) assert.ok(found['rust-kernel'].has(file), file);
  for (const file of ['docs/kernel-contract/openapi.yaml', 'packages/desktop/test/history-v1.2.0.sql']) assert.ok(found['rust-kernel-conformance'].has(file), file);
  for (const [job, files] of Object.entries(found)) {
    for (const file of files) assert.ok(run(file).includes(job), `${job} reads ${file}: put it into the group "kernel" of scripts/ci-changes.json`);
  }
});

test('a job runs for every script it starts, and for what those scripts use', () => {
  for (const job of ALL) {
    const seen = new Set();
    const visit = (text, from) => {
      const names = [...text.matchAll(/(?<![\w@/.-])(?:scripts|packages|examples)\/[\w./-]*\w/g)].map(m => m[0]);
      for (const [parts] of text.matchAll(/'(?:scripts|packages|examples|docs|crates)'(?:, '[^']+')+/g)) names.push(parts.match(/[^', ]+/g).join('/'));
      if (from) {
        const dir = path.posix.dirname(from);
        for (const [, up] of text.matchAll(/['"](\.\.?\/[\w./-]+)['"]/g)) names.push(path.posix.normalize(dir + '/' + up));
        for (const [, module] of text.matchAll(/^from (\w+) import /gm)) names.push(`${dir}/${module}.py`);
      }
      for (const name of names) {
        if (!tracked.has(name) || seen.has(name)) continue;
        seen.add(name);
        if (/^scripts\/.*\.(mjs|mts|py)$/.test(name)) visit(read(name), name);
      }
    };
    visit(jobs.get(job));
    assert.ok(seen.size || job === 'verify', job);
    if (BROWSER.includes(job)) assert.ok(seen.has('scripts/delivery-fixture-rust.mts') && seen.has('packages/kernel-conformance/stubs/scripted-cli.mjs'), job);
    for (const file of seen) assert.ok(run(file).includes(job), `${job} uses ${file}, and a change of it alone does not run the job`);
  }
});

const SAMPLES = [
  ['the UI', ['packages/ui/src/office3d/x.ts'], ['verify', 'desktop-package', ...BROWSER]],
  ['the kernel', ['crates/kernel/src/x.rs'], ALL],
  ['the documents', ['docs/OPERATIONS.md', 'CHANGELOG.md'], ['verify']],
  ['the contract', ['docs/kernel-contract/ws.md'], ALL],
  ['the desktop app', ['packages/desktop/src/main.ts'], ['verify', 'rust-kernel-conformance', 'desktop-package']],
  ['shared types', ['packages/shared/src/world.ts'], ALL],
  ['a browser check', ['scripts/verify-world-browser.py'], ['verify', 'desktop-package', ...BROWSER]],
  ['the workflow', ['.github/workflows/ci.yml'], ALL],
  ['the lockfile', ['pnpm-lock.yaml'], ALL],
  ['the kernel and the UI', ['crates/kernel/src/x.rs', 'packages/ui/src/office3d/x.ts'], ALL],
  ['documents and an unclassified path', ['docs/OPERATIONS.md', 'something/new'], ALL],
  ['the UI and a part of it that the kernel tests read', ['packages/ui/src/office3d/x.ts', 'packages/ui/src/api/errors.ts'], ALL],
  ['nothing', [], ALL],
];

test('sample changes run the expected jobs', () => {
  for (const [what, files, wanted] of SAMPLES) {
    const plan = planFor(files);
    assert.deepEqual([...plan.run].sort(), [...wanted].sort(), what);
    assert.deepEqual([...plan.run, ...plan.skip].sort(), [...ALL].sort(), what);
  }
});

test('the integration branches, a run by hand and a pull request are always full', () => {
  assert.deepEqual(TABLE.alwaysFull, BRANCHES);
  assert.equal(TABLE.base, 'integration/stage1-merged');
  // The same branches as those whose runs no newer push cancels.
  const group = /^ {2}group: .*fromJSON\('(\[[^']+\])'\)/m.exec(workflow)[1];
  assert.deepEqual(JSON.parse(group), BRANCHES.map(b => 'refs/heads/' + b));
  for (const branch of BRANCHES) assert.ok(alwaysFull('push', 'refs/heads/' + branch), branch);
  for (const event of ['workflow_dispatch', 'pull_request', 'schedule', '', undefined]) assert.ok(alwaysFull(event, 'refs/heads/integration/some-block'), String(event));
  for (const ref of ['refs/tags/v1', 'refs/pull/1/merge', '', undefined]) assert.ok(alwaysFull('push', ref), String(ref));
  for (const branch of ['integration/some-block', 'integration/next-2', 'feature/main', 'ui/world']) assert.equal(alwaysFull('push', 'refs/heads/' + branch), undefined, branch);
});

test('the script as the job runs it: real branches, and a base that is not there', t => {
  const dir = mkdtempSync(path.join(tmpdir(), 'ci-changes-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const git = (...args) => {
    const r = spawnSync('git', ['-c', 'user.name=x', '-c', 'user.email=x@example.invalid', '-c', 'core.autocrlf=false', '-c', 'commit.gpgsign=false', ...args], { cwd: dir, encoding: 'utf8' });
    assert.equal(r.status, 0, r.stderr);
    return r.stdout.trim();
  };
  const commit = (...names) => {
    for (const name of names) {
      mkdirSync(path.dirname(path.join(dir, name)), { recursive: true });
      writeFileSync(path.join(dir, name), `the file ${name}\n`.repeat(20));
    }
    git('add', '-A');
    git('commit', '-qm', 'x');
    return git('rev-parse', 'HEAD');
  };
  const decide = (branch, event = 'push') => {
    const at = name => path.join(dir, '.git', name);
    for (const name of ['out', 'page']) writeFileSync(at(name), '');
    const r = spawnSync(process.execPath, [path.join(root, 'scripts/ci-changes.mjs')], { cwd: dir, encoding: 'utf8', timeout: 60_000,
      env: { ...process.env, GITHUB_EVENT_NAME: event, GITHUB_REF: 'refs/heads/' + branch, GITHUB_OUTPUT: at('out'), GITHUB_STEP_SUMMARY: at('page') } });
    assert.equal(r.status, 0, r.stderr);
    const line = /^skip=(\[.*\])\n$/.exec(readFileSync(at('out'), 'utf8'));
    assert.ok(line, 'one line of output');
    const page = readFileSync(at('page'), 'utf8');
    assert.ok(r.stdout.includes(page.trimEnd()), 'the log says the same');
    return { skip: JSON.parse(line[1]), page, log: r.stdout };
  };
  const skipped = (...files) => planFor(files).skip;

  git('init', '-q');
  git('checkout', '-qb', 'work');
  const left = commit('crates/kernel/src/a.rs', 'docs/a.md');
  // The formal branch went on after this one left it: what it changed there does not count.
  commit('crates/kernel/src/later.rs');
  git('update-ref', 'refs/remotes/origin/integration/stage1-merged', 'HEAD');
  git('reset', '-q', '--hard', left);

  const none = decide('integration/some-block');
  assert.deepEqual(none.skip, []);
  assert.match(none.page, /Full run: no change against the base/);

  commit('packages/ui/src/x.ts');
  commit('packages/ui/src/文件 y.ts');
  const ui = decide('integration/some-block');
  assert.deepEqual(ui.skip, ['rust-kernel', 'rust-kernel-conformance']);
  assert.match(ui.page, /REDUCED run: 2 of 10 kinds of jobs are skipped/);
  assert.ok(ui.page.includes(left) && ui.page.includes('Group `ui`: 2 changed') && ui.page.includes('Skipped: `rust-kernel`, `rust-kernel-conformance`'));
  assert.match(ui.log, /^::notice title=Reduced run::/m);

  // The same commit where a full run is owed.
  for (const branch of BRANCHES) assert.deepEqual(decide(branch).skip, [], branch);
  for (const event of ['workflow_dispatch', 'pull_request']) {
    const full = decide('integration/some-block', event);
    assert.deepEqual(full.skip, [], event);
    assert.ok(full.page.includes(`Full run: started by ${event}`) && !full.log.includes('::notice'), event);
  }

  // A file that moves out of the kernel changes the kernel.
  git('reset', '-q', '--hard', left);
  git('mv', 'crates/kernel/src/a.rs', 'docs/moved.md');
  git('commit', '-qm', 'x');
  assert.deepEqual(decide('integration/some-block').skip, skipped('crates/kernel/src/a.rs'));

  git('reset', '-q', '--hard', left);
  commit('docs/b.md');
  assert.deepEqual(decide('integration/some-block').skip, skipped('docs/b.md'));
  assert.equal(skipped('docs/b.md').length, ALL.length - 1);
  // A history without a common commit, and no formal branch at all.
  git('checkout', '-q', '--orphan', 'other');
  commit('docs/c.md');
  assert.match(decide('integration/some-block').page, /Full run: cannot tell what changed/);
  assert.deepEqual(decide('integration/some-block').skip, []);
  git('checkout', '-q', 'work');
  git('update-ref', '-d', 'refs/remotes/origin/integration/stage1-merged');
  assert.deepEqual(decide('integration/some-block').skip, []);
});
