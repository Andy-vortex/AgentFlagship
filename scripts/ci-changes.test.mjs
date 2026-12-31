// In a push to a block branch a job of ci.yml checks something only if the changes can touch it (scripts/ci-changes.mjs).
// These tests hold what must not get lost by that: every job asks and every later step listens, every path is
// classified, a job checks after a change of anything it reads, whatever is unclear or fails means "check", a job that
// checked nothing says so, and the runs that count for a merge are never reduced.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { TABLE, alwaysFull, besides, groupsOf, matches, planFor, scopeStep, withoutScope } from './ci-changes.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const read = name => readFileSync(path.join(root, name), 'utf8').replaceAll('\r\n', '\n');
const workflow = read('.github/workflows/ci.yml');
const jobs = new Map(workflow.split(/^jobs:\n/m)[1].split(/^(?= {2}[\w-]+:\n)/m).map(text => [/^ {2}([\w-]+):\n/.exec(text)?.[1], text.replace(/^ {0,8}#.*\n/gm, '')]).filter(([name]) => name));
const steps = job => jobs.get(job).split(/^ {4}steps:\n/m)[1].split(/^(?= {6}- )/m).map(text => text.trimEnd() + '\n');
const ALL = Object.keys(TABLE.jobs);
const BROWSER = ['verify-desk-browser', 'verify-consent-browser', 'verify-world-browser', 'verify-shop-browser', 'verify-view-browser', 'verify-local-folder-browser', 'verify-office3d-perf'];
const BRANCHES = ['main', 'integration/stage1-merged', 'integration/next'];

const listed = spawnSync('git', ['ls-files', '-z'], { cwd: root, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 });
assert.equal(listed.status, 0, listed.stderr);
const tracked = new Set(listed.stdout.split('\0').filter(Boolean));

test('every job of ci.yml is classified, and asks right after the checkout', () => {
  assert.deepEqual([...jobs.keys()].sort(), [...ALL, ...Object.keys(TABLE.notAsked)].sort(), 'a new job goes into "jobs" of scripts/ci-changes.json');
  for (const job of ALL) {
    const all = steps(job);
    const at = all.findIndex(s => /^ {6}- uses: actions\/checkout@/.test(s));
    assert.ok(at >= 0, job);
    assert.equal(all[at + 1], scopeStep(job), job);
    // Before it nothing but what the checkout needs.
    for (const s of all.slice(0, at)) assert.match(s, /^ {6}- name: Keep LF line endings in Git\n/, job);
    // No job waits for another one: it would wait for a machine twice.
    assert.doesNotMatch(jobs.get(job), /^ {4}(needs|if):/m, job);
  }
  assert.doesNotMatch(jobs.get('macos'), /scope/);
  for (const [name, groups] of Object.entries(TABLE.jobs)) {
    assert.ok(groups.length && groups.every(g => g in TABLE.groups && g !== 'all'), name);
  }
  // Lint, the types and every test of scripts/ read the whole repository. It is also the job that tells about the whole run.
  assert.deepEqual([...TABLE.jobs.verify].sort(), Object.keys(TABLE.groups).filter(g => g !== 'all').sort());
});

/** The value of an `if:` where the scope step's output is `skip`; what else the condition asks for is `other`. */
function holds(condition, skip, other) {
  const code = condition.replace(/^\$\{\{ (.+) \}\}$/, '$1').replace(/\.(cache-hit|clippy-fault)\b/g, "['$1']");
  const step = { outcome: other ? 'success' : 'failure', outputs: { 'cache-hit': other ? '' : 'true' } };
  const names = { runner: { os: 'Linux' }, matrix: { shard: other ? 'core' : '' }, github: { ref: other ? 'refs/heads/main' : '' },
    steps: { scope: { outputs: {} }, install: step, native: step, cache: step, 'clippy-fault': step },
    contains: (a, b) => a.includes(b), fromJSON: JSON.parse, startsWith: (a, b) => a.startsWith(b), failure: () => other, always: () => true, cancelled: () => !other };
  // GitHub compares text without regard to case.
  if (typeof skip === 'string') skip = skip.toLowerCase();
  names.steps.scope.outputs.skip = skip;
  return Boolean(new Function(...Object.keys(names), `return (${code});`)(...Object.values(names)));
}

test('every step after that listens to the answer, in one of three forms', () => {
  let bare = 0, plain = 0, braces = 0;
  for (const job of ALL) {
    const all = steps(job);
    for (const s of all.slice(all.indexOf(scopeStep(job)) + 1)) {
      const where = `${job}: ${s.split('\n')[0].trim()}`;
      const conditions = [...s.matchAll(/^(?: {8}| {6}- )if: (.+)$/gm)].map(m => m[1]);
      assert.equal(conditions.length, 1, where);
      const own = besides(conditions[0]);
      assert.notEqual(own, undefined, `${where}: ${conditions[0]}`);
      if (own === '') bare++; else if (own.startsWith('$')) braces++; else plain++;
      // "true": no step runs, not even one that cleans up. Anything else, or nothing: as if nobody had asked.
      for (const other of [true, false]) {
        assert.equal(holds(conditions[0], 'true', other), false, where);
        for (const skip of ['false', '', undefined, '1', 'trueskip=false']) assert.equal(holds(conditions[0], skip, other), own === '' || holds(own, skip, other), where);
      }
      // The answer has one name, and nothing else may be made of it.
      assert.equal(s.match(/scope/g).length, 1, where);
    }
  }
  assert.ok(bare > 90 && plain > 20 && braces > 15, `${bare} ${plain} ${braces}`);
  assert.doesNotMatch(withoutScope(workflow).split(/^jobs:\n/m)[1], /scope/);
  const asks = "steps.scope.outputs.skip != 'true'";
  assert.deepEqual([asks, `${asks} && (failure())`, `\${{ ${asks} && (!a || b) }}`].map(besides), ['', 'failure()', '${{ !a || b }}']);
  for (const wrong of ["steps.scope.outputs.skip == 'true'", "steps.scope.outputs.skip == 'false'", "steps.scope.outputs.skip != 'false'", "!steps.scope.outputs.skip", `${asks} || true`, `${asks} && failure()`,
    `${asks} && (a) || (b)`, `\${{ ${asks} && (a) || (b) }}`, `\${{ ${asks} && (a)`, `${asks} && (a) }}`, `(a) && ${asks}`, `!(${asks})`, 'failure()', 'false']) assert.equal(besides(wrong), undefined, wrong);
});

const BASH = process.platform === 'win32' ? 'C:/Program Files/Git/bin/bash.exe' : 'bash';
const noBash = process.platform === 'win32' && !existsSync(BASH) ? 'no Git Bash' : false;
test('the step skips the checks after one exact answer only, and has a time limit', { skip: noBash }, t => {
  const dir = mkdtempSync(path.join(tmpdir(), 'ci-changes-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const out = path.join(dir, 'out').replaceAll('\\', '/');
  const script = scopeStep('verify').split('        run: |\n')[1].replace(/^ {10}/gm, '');
  // More than a git command of the script may take, and nothing that a job would notice.
  const limit = Number(/^timeout (\d+) node scripts\/ci-changes\.mjs verify /.exec(script)?.[1]);
  assert.ok(limit > 60 && limit <= 100, 'the script runs under `timeout`');
  // `node` is replaced by one that writes this and ends like that. Of several answers GitHub takes the last one.
  const skips = (text, status = 0) => {
    writeFileSync(out, '');
    const r = spawnSync(BASH, ['--noprofile', '--norc', '-eo', 'pipefail', '-c', `timeout() { shift; "$@"; }; node() { printf '%b' "$SAYS" >> "$GITHUB_OUTPUT"; return ${status}; }\n` + script],
      { encoding: 'utf8', timeout: 60_000, env: { ...process.env, GITHUB_OUTPUT: out, SAYS: text } });
    assert.equal(r.status, 0, r.stderr);
    const answer = readFileSync(out, 'utf8').split(/\r\n|\n|\r/).filter(l => l.startsWith('skip=')).at(-1)?.slice(5);
    return !holds("steps.scope.outputs.skip != 'true'", answer, true);
  };
  assert.equal(skips('skip=true\\n'), true);
  for (const [text, status] of [['skip=false\\n'], [''], ['skip=\\n'], ['skip=1\\n'], ['skip=true'], ['skip=tr'], ['skip=TRUE\\n'], ['skip=True\\n'], ['skip=true\\r\\n'], ['skip=true \\n'], [' skip=true\\n'],
    ['skip=false\\nskip=true\\n'], ['skip=true\\nskip=true\\n'], ['\\nskip=true\\n'], ['run=false\\n'], ['skip=true\\n', 1], ['skip=true', 1], ['skip=true\\n', 124], ['', 1]]) {
    assert.equal(skips(text, status), false, JSON.stringify([text, status]));
  }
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
    'docs/CI-GATES.md': ['docs'], 'README.md': ['release', 'docs'], 'CHANGELOG.md': ['release', 'docs'], 'docs/releases/v2.0.0.md': ['release', 'docs'], '.github/workflows/ci.yml': ['all'], '.github/actions/cjk-fonts/action.yml': ['all'], 'package.json': ['all'],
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

/** The paths that a Rust file may read outside its crate, as far as its text tells. docs/CI-GATES.md lists these forms. */
function rustReads(file, text) {
  const crate = file.split('/').slice(0, 2).join('/'), names = [];
  // include_str!("../..") starts at the file, CARGO_MANIFEST_DIR at the crate.
  for (const [, up] of text.matchAll(/"\/?((?:\.\.\/)+[\w./-]+)"/g)) {
    for (const from of [path.posix.dirname(file), crate]) names.push(path.posix.normalize(from + '/' + up));
  }
  // .join("..").join("docs/x.md"), .parent().unwrap().join("docs").join("x.md"), and the last part of it alone, after
  // a variable. Where it starts is not known, so it counts from the top if it is a path there.
  if (text.includes('CARGO_MANIFEST_DIR')) {
    for (const [chain] of text.matchAll(/(?:\s*\.(?:join\("[^"]*"\)|parent\(\)|unwrap\(\)|expect\("[^"]*"\)|ancestors\(\)|nth\(\d+\)\??))+/g)) {
      const parts = [...chain.matchAll(/join\("([^"]*)"\)|parent\(\)/g)].map(m => m[1] ?? '..');
      const name = path.posix.normalize(parts.join('/')).replace(/^(\.\.\/)+/, '');
      if (name.includes('/')) names.push(name);
    }
  }
  return names;
}

/** The same for a black-box test. */
function blackBoxReads(file, text) {
  const names = [...text.matchAll(/\brepoRoot, ((?:'[^']+'(?:, )?)+)\)/g)].map(m => m[1].match(/[^', ]+/g).join('/'));
  for (const [, name] of text.matchAll(/\$\{repoRoot\}\/([\w./-]+)/g)) names.push(name);
  for (const [, up] of text.matchAll(/['"`]((?:\.\.\/)+[\w./-]+)['"`]/g)) {
    const name = path.posix.normalize(path.posix.dirname(file) + '/' + up);
    if (!name.startsWith('packages/kernel-conformance/') && name.includes('/')) names.push(name, name.replace(/\.js$/, '.ts'));
  }
  return names;
}

test('the search below knows the usual ways to name a file outside', () => {
  const wanted = 'packages/ui/src/i18n.ts';
  const top = 'Path::new(env!("CARGO_MANIFEST_DIR"))';
  for (const text of [
    'include_str!("../../../packages/ui/src/i18n.ts")', 'concat!(env!("CARGO_MANIFEST_DIR"), "/../../packages/ui/src/i18n.ts")',
    top + '.join("../../packages/ui/src/i18n.ts")', top + '.join("..").join("..").join("packages/ui/src/i18n.ts")',
    top + '.join("..").join("..").join("packages").join("ui").join("src").join("i18n.ts")', top + '\n    .join("..")\n    .join("..")\n    .join("packages/ui/src/i18n.ts")',
    top + '.parent().unwrap().parent().unwrap().join("packages/ui/src/i18n.ts")', top + '.parent()\n  .expect("crates")\n  .parent()\n  .expect("top")\n  .join("packages")\n  .join("ui/src/i18n.ts")',
    top + '.join("../../packages/ui/test").parent().unwrap().join("src/i18n.ts")',
    top + '.ancestors().nth(2).unwrap().join("packages/ui/src/i18n.ts")', `let top = ${top}.parent().unwrap().parent().unwrap();\nlet a = top.join("packages/ui/src/i18n.ts");`,
  ]) assert.ok(rustReads('crates/kernel/src/x.rs', text).includes(wanted), text);
  for (const text of ["path.join(repoRoot, 'packages', 'ui', 'src', 'i18n.ts')", 'readFileSync(`${repoRoot}/packages/ui/src/i18n.ts`)',
    "import { x } from '../../ui/src/i18n.js';", "new URL('../../ui/src/i18n.ts', import.meta.url)", 'await import("../../ui/src/i18n.ts")']) {
    assert.ok(blackBoxReads('packages/kernel-conformance/test/x.test.ts', text).includes(wanted), text);
  }
});

test('the kernel jobs run for every file that the kernel or its black-box tests read outside their own folders', () => {
  const found = { 'rust-kernel': new Set(), 'rust-kernel-conformance': new Set() };
  const note = (job, names) => names.flatMap(under).filter(f => !f.startsWith('crates/')).forEach(f => found[job].add(f));
  for (const file of tracked) {
    if (/^crates\/.*\.rs$/.test(file)) note('rust-kernel', rustReads(file, read(file)));
    if (/^packages\/kernel-conformance\/(src|test)\/.*\.ts$/.test(file)) note('rust-kernel-conformance', blackBoxReads(file, read(file)));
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
        if (/^(scripts|packages\/desktop)\/.*\.(mjs|mts|ts|py)$/.test(name)) visit(read(name), name);
      }
    };
    visit(jobs.get(job));
    // `package:dir` starts this one.
    if (job === 'desktop-package') visit("'../packages/desktop/scripts/prepare-bundle.mjs'", 'scripts/x');
    assert.ok(seen.size || job === 'verify', job);
    if (BROWSER.includes(job)) assert.ok(seen.has('scripts/delivery-fixture-rust.mts') && seen.has('packages/kernel-conformance/stubs/scripted-cli.mjs'), job);
    for (const file of seen) assert.ok(run(file).includes(job), `${job} uses ${file}, and after a change of it alone the job checks nothing`);
  }
  // What the packaging reads to know its version.
  const reads = [...read('scripts/verify-version.mjs').matchAll(/\bread\('([^']+)'\)/g)].map(m => m[1]);
  assert.ok(reads.includes('README.md') && reads.includes('CHANGELOG.md'), String(reads));
  assert.match(read('scripts/verify-version.mjs'), /const notes = 'docs\/releases\/v' \+ version/);
  for (const file of [...reads, ...under('docs/releases')]) assert.ok(run(file).includes('desktop-package'), file);
});

const SAMPLES = [
  ['the UI', ['packages/ui/src/office3d/x.ts'], ['verify', 'desktop-package', ...BROWSER]],
  ['the kernel', ['crates/kernel/src/x.rs'], ALL],
  ['the documents', ['docs/OPERATIONS.md', 'SPEC.md'], ['verify']],
  ['the notes of a release', ['CHANGELOG.md'], ['verify', 'desktop-package']],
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

test('the script as the step runs it: real branches, and whatever goes wrong', t => {
  const dir = mkdtempSync(path.join(tmpdir(), 'ci-changes-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const repo = path.join(dir, 'repo'), work = path.join(dir, 'work'), elsewhere = path.join(dir, 'elsewhere');
  for (const name of [repo, work, elsewhere]) mkdirSync(name);
  const git = (...args) => {
    const r = spawnSync('git', ['-c', 'user.name=x', '-c', 'user.email=x@example.invalid', '-c', 'core.autocrlf=false', '-c', 'commit.gpgsign=false', ...args], { cwd: repo, encoding: 'utf8' });
    assert.equal(r.status, 0, r.stderr);
    return r.stdout.trim();
  };
  const commit = (...names) => {
    for (const name of names) {
      mkdirSync(path.dirname(path.join(repo, name)), { recursive: true });
      writeFileSync(path.join(repo, name), `the file ${name}\n`.repeat(20));
    }
    git('add', '-A');
    git('commit', '-qm', 'x');
    return git('rev-parse', 'HEAD');
  };
  const at = name => path.join(dir, name);
  /** What one job is told. The checkout it runs in is not looked at: there it has a single commit. */
  const ask = (job, branch, more = {}) => {
    for (const name of ['out', 'page']) writeFileSync(at(name), '');
    const r = spawnSync(process.execPath, [path.join(root, 'scripts/ci-changes.mjs'), job], { cwd: elsewhere, encoding: 'utf8', timeout: 90_000,
      env: { ...process.env, GITHUB_EVENT_NAME: 'push', GITHUB_REF: 'refs/heads/' + branch, GITHUB_SHA: git('rev-parse', 'HEAD'), GITHUB_SERVER_URL: 'file://' + (process.platform === 'win32' ? '/' : '') + dir.replaceAll('\\', '/'),
        GITHUB_REPOSITORY: 'repo', RUNNER_TEMP: work, RUNNER_OS: 'Linux', GITHUB_OUTPUT: at('out'), GITHUB_STEP_SUMMARY: at('page'), ...more } });
    assert.deepEqual(readdirSync(work), [], 'nothing is left behind');
    const page = readFileSync(at('page'), 'utf8');
    if (r.status !== 0) return { failed: r.stderr };
    assert.ok(r.stdout.includes(page.trimEnd()), 'the log says the same');
    return { run: { 'skip=true\n': 'false', 'skip=false\n': 'true' }[readFileSync(at('out'), 'utf8')], page, log: r.stdout };
  };
  const BLOCK = 'integration/some-block';

  git('init', '-q');
  git('config', 'uploadpack.allowFilter', 'true');
  git('config', 'uploadpack.allowAnySHA1InWant', 'true');
  git('checkout', '-qb', 'work');
  const left = commit('crates/kernel/src/a.rs', 'docs/a.md');
  // The formal branch went on after this one left it: what it changed there does not count.
  git('checkout', '-qb', 'integration/stage1-merged');
  commit('crates/kernel/src/later.rs');
  git('checkout', '-q', 'work');

  const none = ask('rust-kernel', BLOCK);
  assert.equal(none.run, 'true');
  assert.match(none.page, /^rust-kernel：跑全部检查。全量：和基底没有差别。\n/);

  commit('packages/ui/src/x.ts');
  commit('packages/ui/src/文件 y.ts');
  for (const job of ALL) {
    const got = ask(job, BLOCK);
    assert.equal(got.run, String(run('packages/ui/src/x.ts').includes(job)), job);
    // Green without a check: the job says so itself, in its summary and as a notice of the run.
    if (got.run === 'false') {
      assert.ok(got.page.includes(`**${job}：本任务这一轮没有跑检查。** 改动没有碰到 \`kernel\``), got.page);
      assert.ok(got.page.includes(`基底 \`${left}\`；全量结果以预备分支那一轮为准`), got.page);
      assert.match(got.log, new RegExp(`^::notice title=${job} 没有跑检查::`, 'm'));
    } else {
      assert.ok(got.page.startsWith(`${job}：跑全部检查。改动碰到 \`ui\`；基底 \`${left}\``), got.page);
      assert.doesNotMatch(got.log, new RegExp(`${job} 没有跑检查`));
    }
    // One job tells about the whole run.
    assert.equal(got.page.includes('### 这一轮是裁剪过的：11 种任务里有 2 种没有跑检查'), job === 'verify', job);
    if (job === 'verify') {
      assert.ok(got.page.includes('- 没有跑检查：`rust-kernel`、`rust-kernel-conformance`\n') && got.page.includes('组 `ui`：改了 2 个'), got.page);
      assert.match(got.log, /^::notice title=裁剪过的一轮::/m);
    }
  }
  assert.doesNotMatch(ask('verify', BLOCK, { RUNNER_OS: 'Windows' }).page, /###/);

  // The same commit where a full run is owed.
  const owed = (why, got) => {
    assert.equal(got.run, 'true', why);
    assert.ok(got.page.includes('跑全部检查。全量：') && !got.log.includes('::notice'), why);
  };
  for (const branch of BRANCHES) owed(branch, ask('rust-kernel', branch));
  for (const event of ['workflow_dispatch', 'pull_request']) owed(event, ask('rust-kernel', BLOCK, { GITHUB_EVENT_NAME: event }));
  assert.match(ask('verify', 'integration/next').page, /### 这一轮每种任务都跑全部检查\n/);
  // Nothing to be had from GitHub, or not this commit.
  for (const more of [{ GITHUB_REPOSITORY: 'gone' }, { GITHUB_SHA: '1'.repeat(40) }, { GITHUB_SHA: '' }]) {
    const lost = ask('rust-kernel', BLOCK, more);
    owed(JSON.stringify(more), lost);
    assert.match(lost.page, /算不出相对 integration\/stage1-merged 改了什么/);
  }
  // A job that is not in the table, and no place for its files: the script fails, and then the step says "check".
  assert.match(ask('rust-kernal', BLOCK).failed, /has no job rust-kernal/);
  assert.ok(ask('rust-kernel', BLOCK, { RUNNER_TEMP: at('no/such/folder') }).failed);

  // A file that moves out of the kernel changes the kernel.
  git('reset', '-q', '--hard', left);
  git('mv', 'crates/kernel/src/a.rs', 'docs/moved.md');
  git('commit', '-qm', 'x');
  assert.equal(ask('rust-kernel', BLOCK).run, 'true');
  git('reset', '-q', '--hard', left);
  commit('docs/b.md');
  assert.deepEqual([ask('rust-kernel', BLOCK).run, ask('verify', BLOCK).run], ['false', 'true']);
  // A history without a common commit, and no formal branch at all.
  git('checkout', '-q', '--orphan', 'other');
  commit('docs/c.md');
  owed('no common commit', ask('rust-kernel', BLOCK));
  git('checkout', '-q', 'work');
  git('branch', '-qD', 'integration/stage1-merged');
  owed('no formal branch', ask('rust-kernel', BLOCK));
});
