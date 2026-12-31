// The checks in a real Chrome are spread over several jobs of ci.yml, so that none runs into its time limit.
// These tests hold what must not get lost when a check moves from one job to another: every check runs, once,
// in the listed order, with its fonts, and nothing makes a red one look green.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { withoutScope } from './ci-changes.mjs';
import { DOWNLOAD_SECONDS, fontPackage, installFonts, missingFamilies } from './ci-cjk-fonts.mjs';

const root = new URL('../', import.meta.url);
const read = name => readFileSync(new URL(name, root), 'utf8').replaceAll('\r\n', '\n');
const workflow = withoutScope(read('.github/workflows/ci.yml'));
const jobs = new Map(workflow.split(/^jobs:\n/m)[1].split(/^(?= {2}[\w-]+:\n)/m).map(text => [/^ {2}([\w-]+):\n/.exec(text)?.[1], text]));

// job: its time limit in minutes, and its checks in order as [name, output folder under $RUNNER_TEMP].
// Until 2026-12-24 verify-world-browser was the fourth step of the job verify-desk-browser, until 2026-12-26
// verify-shop-browser was a part of that script, and until 2026-12-30 verify-consent-browser was a step of
// verify-desk-browser.
const CHECKS = {
  'verify-desk-browser': [30, [
    ['verify-desk-browser', 'verify-desk/rust'],
    ['verify-errors-browser', 'verify-desk/errors-rust'],
    ['verify-org-browser', 'verify-desk/org-rust'],
    ['verify-delivery-browser', 'verify-flow/delivery'],
    ['verify-team-browser', 'verify-flow/team'],
    ['verify-history-browser', 'verify-flow/history'],
    ['verify-rc-browser', 'verify-flow/rc'],
    ['verify-workbench-browser', 'verify-flow/workbench'],
    ['verify-plugins-browser', 'verify-flow/plugins'],
    ['verify-schedule-browser', 'verify-flow/schedule'],
  ]],
  'verify-consent-browser': [30, [
    ['verify-consent-browser', 'verify-consent/rust'],
    ['verify-leftovers-browser', 'verify-consent/leftovers'],
  ]],
  'verify-world-browser': [30, [['verify-world-browser', 'verify-world/rust']]],
  'verify-shop-browser': [30, [['verify-shop-browser', 'verify-shop/rust']]],
  'verify-view-browser': [30, [
    ['verify-office3d-bubbles', 'verify-view/office3d-bubbles'],
    ['verify-office3d-outline', 'verify-view/office3d-outline'],
    ['verify-diff-highlight', 'verify-view/diff-highlight'],
  ]],
  'verify-local-folder-browser': [30, [
    ['verify-local-folder-browser', 'verify-local-folder'],
    ['verify-conflict-decide-browser', 'verify-local-folder/conflict-decide'],
  ]],
  'verify-office3d-perf': [45, [['verify-office3d-perf', 'verify-office3d-perf']]],
};
const PERF = 'verify-office3d-perf';
const command = ([name, out]) => `node scripts/ci-timed.mjs ${name} `
  + (name === PERF ? `node scripts/${name}.mjs` : `"$RUNNER_TEMP/pw/bin/python" scripts/${name}.py`) + ` "$RUNNER_TEMP/${out}"`;

/** The steps of a job as [{ name, text, <key>: value on the key's own line }]. */
const steps = job => jobs.get(job).replace(/^ *#.*\n/gm, '').split(/^ {4}steps:\n/m)[1].split(/^ {6}- /m).slice(1).map(text => {
  const keys = [...('        ' + text).matchAll(/^ {8}([\w-]+):(?: (.*))?$/gm)].map(([, key, value]) => [key, value ?? '']);
  return { ...Object.fromEntries(keys), text };
});

test('each browser check runs once, in its job, in order, with its own command', () => {
  const got = Object.fromEntries([...jobs.keys()].filter(Boolean).map(job => [job, steps(job)
    .filter(s => /^verify-/.test(s.name ?? '') || /scripts\/verify-(?!packaged-)/.test(s.text)).map(s => [s.name, s.run])]).filter(([, list]) => list.length));
  const wanted = Object.fromEntries(Object.entries(CHECKS).map(([job, [, list]]) => [job, list.map(check => [`${check[0]} (Rust kernel)`, command(check)])]));
  assert.deepEqual(got, wanted);
  // A check script that no job runs would never be red. verify-last-seat.py is for the example in
  // examples/last-seat and has never been a CI step.
  const scripts = readdirSync(new URL('scripts/', root)).filter(name => /^verify-.*\.py$/.test(name) && name !== 'verify-last-seat.py').map(name => name.slice(0, -3)).sort();
  assert.deepEqual(Object.values(CHECKS).flatMap(([, list]) => list.map(([name]) => name)).filter(name => name !== PERF).sort(), scripts);
});

// The small world and the shop are one set of checks in two scripts. What neither of them calls would never be red.
test('each check of the small world and each part of the shop is run by one of the two scripts, once', () => {
  const scripts = { 'verify-world-browser': read('scripts/verify-world-browser.py'), 'verify-shop-browser': read('scripts/verify-shop-browser.py') };
  const shop = read('scripts/world_shop_checks.py');
  const uses = pattern => Object.values(scripts).reduce((n, text) => n + (text.match(pattern)?.length ?? 0), 0);
  const checks = Object.values(scripts).flatMap(text => [...text.matchAll(/^def (check_\w+)\(/gm)].map(m => m[1]));
  assert.ok(checks.length >= 17, String(checks.length));
  for (const name of checks) assert.equal(uses(new RegExp(`^ {8}${name}\\(`, 'gm')), 1, name);

  const shares = new Map([.../^SHOP_PARTS = \{\n([\s\S]*?)^\}$/m.exec(shop)[1].matchAll(/^ {4}'([\w-]+)': \((.*)\),$/gm)]
    .map(([, script, names]) => [script, [...names.matchAll(/'([^']+)'/g)].map(m => m[1])]));
  const parts = [.../^ {8}parts = \{\n([\s\S]*?)^ {8}\}$/m.exec(shop)[1].matchAll(/^ {12}'([^']+)': \(/gm)].map(m => m[1]);
  assert.ok(parts.length >= 12, String(parts.length));
  assert.deepEqual([...shares.values()].flat().sort(), parts.sort());
  assert.deepEqual([...shares.keys()], Object.keys(scripts));
  for (const [script, text] of Object.entries(scripts)) {
    assert.deepEqual(text.match(/^ {8}check_shop_money\(.*$/gm), [`        check_shop_money(browser, url, tmp, out, SHOP_PARTS['${script}'])`], script);
  }
});

// The held timers of 「去看看」 (HELD_TIMERS), on a clock of the test's own: one round of that check holds them and lets them go, and a
// timer of the page may still be to come when the next round does the same.
test('a held timer that was let go is not set again when the timers are held and let go once more', async () => {
  const source = /^HELD_TIMERS = """([\s\S]*?)"""$/m.exec(read('scripts/world_shop_checks.py'))[1];
  const page = () => {
    const due = new Map();
    let now = 0, last = 0;
    const window = {
      setTimeout: (run, ms) => { due.set(++last, { run, at: now + ms }); return last; },
      clearTimeout: id => { due.delete(id); },
    };
    new Function('window', source)(window);
    const wait = ms => {
      for (now += ms; ;) {
        const [id, first] = [...due].filter(([, t]) => t.at <= now).sort((a, b) => a[1].at - b[1].at)[0] ?? [];
        if (!first) return;
        due.delete(id);
        first.run();
      }
    };
    return { window, due, wait, round: () => { window.__timers.hold(); window.__timers.go(); } };
  };
  const { window, due, wait, round } = page();
  const ran = [];
  window.__timers.hold();
  window.setTimeout(what => ran.push(what), 300, 'kept');
  const gone = window.setTimeout(what => ran.push(what), 300, 'taken back');
  window.__timers.go();
  assert.equal(due.size, 2);
  wait(100);
  round();
  round();
  assert.equal(due.size, 2, 'each waits once');
  window.clearTimeout(gone);
  assert.equal(due.size, 1, 'and is gone when the page takes it back');
  wait(199);
  assert.deepEqual(ran, []);
  wait(1);
  assert.deepEqual(ran, ['kept'], 'when it was due, once');
  wait(10_000);
  assert.deepEqual([ran, due.size], [['kept'], 0]);
});

test('no check is skipped, tolerated, or given more time', () => {
  for (const [job, [minutes, list]] of Object.entries(CHECKS)) {
    const text = jobs.get(job).replace(/^ *#.*\n/gm, '');
    assert.equal(/^ {4}timeout-minutes: (.+)$/m.exec(text)?.[1], String(minutes), job);
    assert.doesNotMatch(text, /continue-on-error|^ {4}(if|needs|strategy):|\|\| true/m, job);
    const all = steps(job);
    for (const [name] of list) {
      const step = all.find(s => s.name === `${name} (Rust kernel)`);
      // Only the last check of verify-view-browser runs after a red one; the others stop at the first.
      assert.equal(step.if, name === 'verify-diff-highlight' ? '${{ !cancelled() }}' : undefined, name);
      assert.equal(step['timeout-minutes'], undefined, name);
    }
  }
});

test('the jobs are set up alike: kernel, UI, fonts, browser, then the checks, and the times last', () => {
  const setup = job => {
    const all = steps(job);
    return all.slice(0, all.findIndex(s => /^verify-/.test(s.name ?? ''))).map(s => s.text.trimEnd());
  };
  const isSelfTest = text => text.startsWith('name: Fixture self-test');
  const desk = setup('verify-desk-browser');
  assert.equal(desk.filter(isSelfTest).length, 1);
  assert.ok(desk.length >= 10);
  for (const job of Object.keys(CHECKS)) {
    const shared = desk.filter(text => !isSelfTest(text) && (job !== PERF || !text.startsWith('name: Install Playwright')));
    if (job !== 'verify-desk-browser') assert.deepEqual(setup(job), shared, job);
    const last = steps(job).at(-1);
    assert.deepEqual([last.name, last.if, last.run], ['Step times', '${{ always() }}', 'node scripts/ci-timed.mjs --summary'], job);
  }
});

test('fonts come through the cached action only, and a slow mirror ends that step, not the job', () => {
  for (const name of readdirSync(new URL('.github/workflows/', root))) {
    const text = read('.github/workflows/' + name);
    assert.doesNotMatch(text, /apt-get install[^\n]*font/, name);
    const uses = text.match(/uses: \.\/\.github\/actions\/cjk-fonts/g)?.length ?? 0;
    assert.equal(text.match(/^ {8}timeout-minutes: 5\n {8}uses: \.\/\.github\/actions\/cjk-fonts$/gm)?.length ?? 0, uses, name);
    if (name === 'ci.yml') assert.equal(uses, Object.keys(CHECKS).length);
  }
  assert.ok(DOWNLOAD_SECONDS < 5 * 60);
  const action = read('.github/actions/cjk-fonts/action.yml');
  assert.doesNotMatch(action, /continue-on-error|\|\| true/);
  // The key names the package and the runner image; without the image it may still restore the package.
  const prefix = "cjk-fonts-${{ runner.os }}-${{ runner.arch }}-${{ hashFiles('.github/actions/cjk-fonts/font-package.json') }}-";
  assert.ok(action.includes(`key: ${prefix}\${{ steps.names.outputs.image }}\n`));
  assert.ok(action.includes(`restore-keys: |\n          ${prefix}\n`));
});

test('the installer: cache, download, damage, wrong package, missing font', () => {
  const dir = mkdtempSync(path.join(tmpdir(), 'ci-fonts-'));
  const good = 'the package', wanted = { ...fontPackage, sha256: createHash('sha256').update(good).digest('hex') };
  const file = path.join(dir, 'fonts-noto-cjk_20230817+repack1-3_all.deb');
  const install = ({ sends = good, families = fontPackage.families } = {}) => {
    const calls = [], logs = [];
    let error;
    const run = (name, args) => {
      calls.push(name);
      if (name === 'curl') {
        if (sends === null) throw new Error('exit 28');
        assert.equal(args.at(-1), fontPackage.url);
        writeFileSync(args[args.indexOf('--output') + 1], sends);
      }
      if (name === 'sudo') assert.deepEqual([args, readFileSync(file, 'utf8')], [['dpkg', '--install', file], good]);
      return name === 'fc-list' ? 'DejaVu Sans\n' + families.map(f => `${f},${f} Bold\n`).join('') : '';
    };
    try { installFonts(dir, { run, log: line => logs.push(line), wanted }); } catch (e) { error = e.message; }
    return { calls, logs: logs.join('\n'), error };
  };
  try {
    assert.deepEqual(install().calls, ['curl', 'sudo', 'fc-list']);
    const cached = install({ sends: null });
    assert.deepEqual([cached.calls, cached.error], [['sudo', 'fc-list'], undefined]);
    writeFileSync(file, 'half a pack');
    const repaired = install();
    assert.deepEqual([repaired.calls, repaired.error], [['curl', 'sudo', 'fc-list'], undefined]);
    assert.match(repaired.logs, /::warning::.*damaged/);
    // Nothing that is not the pinned package is installed.
    rmSync(file);
    const wrong = install({ sends: 'something else' });
    assert.deepEqual(wrong.calls, ['curl']);
    assert.match(wrong.error, /not the pinned package/);
    const slow = install({ sends: null });
    assert.deepEqual(slow.calls, ['curl']);
    assert.match(slow.error, /mirror is slow or down/);
    // Installed is not enough: fontconfig has to find each family.
    for (const gone of fontPackage.families) {
      assert.match(install({ families: fontPackage.families.filter(f => f !== gone) }).error, new RegExp(`does not find: ${gone}$`));
    }
  } finally { rmSync(dir, { recursive: true, force: true }); }
  assert.deepEqual(missingFamilies('Noto Sans CJK SC Bold\n', ['Noto Sans CJK SC']), ['Noto Sans CJK SC']);
  assert.match(fontPackage.sha256, /^[0-9a-f]{64}$/);
  assert.equal(fontPackage.families.length, 5);
});

test('a timed step ends as its command did, and the table has the one that was cut off', () => {
  const dir = mkdtempSync(path.join(tmpdir(), 'ci-timed-'));
  const page = path.join(dir, 'summary.md');
  const timed = (args, temp = dir) => spawnSync(process.execPath, [fileURLToPath(new URL('scripts/ci-timed.mjs', root)), ...args],
    { encoding: 'utf8', timeout: 60_000, env: { ...process.env, RUNNER_TEMP: temp, GITHUB_STEP_SUMMARY: page, GITHUB_JOB: 'some-job' } });
  const js = code => [process.execPath, '-e', code];
  try {
    const good = timed(['good', ...js('console.log(process.argv[1])'), 'two words']);
    assert.equal(good.status, 0);
    assert.match(good.stdout, /two words\r?\ngood: \d+\.\d s/);
    assert.equal(timed(['bad', ...js('process.exit(3)')]).status, 3);
    assert.equal(timed(['absent', path.join(dir, 'no-such-command')]).status, 127);
    // Its time cannot be kept: the check still counts.
    const file = path.join(dir, 'file');
    writeFileSync(file, '');
    assert.equal(timed(['unkept', ...js('')], file).status, 0);
    assert.equal(timed(['unkept', ...js('process.exit(3)')], file).status, 3);
    // As at the job's time limit: the wrapper is gone before the command ends.
    timed(['killed', ...js("process.kill(process.ppid, 'SIGKILL')")]);
    assert.equal(timed(['--summary']).status, 0);
    const text = readFileSync(page, 'utf8');
    assert.match(text, /^### some-job\n/);
    assert.match(text, /\| good \| \d+ \| passed \|\n\| bad \| \d+ \| FAILED \(exit 3\) \|\n\| absent \| \d+ \| FAILED \(exit 127\) \|\n\| killed \| more than \d+ \| cut off \|\n/);
    // A job that failed before its first timed step.
    const empty = path.join(dir, 'empty');
    mkdirSync(empty);
    assert.equal(timed(['--summary'], empty).status, 0);
    assert.ok(!existsSync(path.join(empty, 'step-times.jsonl')));
  } finally { rmSync(dir, { recursive: true, force: true }); }
});

// Unit tests for _PRESS_READY_TRACKER and _MEANT_READY_TRACKER in scripts/browser_session.py.
// Runs the exact embedded JS trackers against a controllable clock, rAF queue and MutationObserver.
function makeTrackerHarness() {
  let now = 0;
  let nextRaf = 0;
  const rafs = new Map();
  const observers = [];
  const window = {};
  const performance = { now: () => now };
  const requestAnimationFrame = (cb) => {
    const id = ++nextRaf;
    rafs.set(id, cb);
    return id;
  };
  const cancelAnimationFrame = (id) => { rafs.delete(id); };
  class MutationObserver {
    constructor(cb) { this.cb = cb; this.active = false; observers.push(this); }
    observe() { this.active = true; }
    disconnect() { this.active = false; }
    trigger(records) { if (this.active) this.cb(records); }
  }
  const stepFrame = (dt = 16) => {
    now += dt;
    const batch = [...rafs.entries()];
    rafs.clear();
    for (const [, cb] of batch) cb(now);
  };
  return { window, performance, requestAnimationFrame, cancelAnimationFrame, MutationObserver, observers, stepFrame, getNow: () => now };
}

test('_PRESS_READY_TRACKER waits for 3 unchanged frames then SEEN ms, and supports split read-beginning / button-open modes', () => {
  const py = read('scripts/browser_session.py');
  const src = /^_PRESS_READY_TRACKER = """([\s\S]*?)"""$/m.exec(py)?.[1];
  assert.ok(src, '_PRESS_READY_TRACKER not found');
  const seen = Number(/export\s+const\s+SEEN\s*=\s*(\d+)\s*;/.exec(read('packages/ui/src/components/pressOrigin.ts'))[1]);
  assert.equal(seen, 500);

  const runScenario = ({ requireOpen, requireBeginning, open, beginning, any, mutateAtFrame = -1, rectShiftAtFrame = -1 }) => {
    const h = makeTrackerHarness();
    let box = { left: 10, top: 20, width: 100, height: 30, right: 110, bottom: 50 };
    const textBox = { left: 10, top: 0, width: 200, height: 100, right: 210, bottom: 100 };
    const toRead = {
      textContent: 'cmd1\ncmd2',
      getBoundingClientRect: () => textBox,
      contains: (node) => node === toRead,
    };
    const place = {
      textContent: 'place text',
      querySelectorAll: () => [],
      querySelector: (sel) => (sel === '[data-agreed-text]' ? toRead : null),
      getBoundingClientRect: () => ({ left: 0, top: 0, width: 300, height: 200 }),
      contains: (node) => node === el || node === place,
    };
    const el = {
      isConnected: true,
      disabled: false,
      offsetWidth: 100,
      offsetHeight: 30,
      getAttribute: (k) => (k === 'data-agrees-to' ? 'r1 hash' : null),
      hasAttribute: (k) => k === 'data-agrees-read',
      closest: (sel) => (sel === '[data-focus-place]' ? place : null),
      getBoundingClientRect: () => box,
      contains: (node) => node === el,
    };
    const document = {
      hasFocus: () => true,
      visibilityState: 'visible',
      elementFromPoint: (_x, y) => {
        if (y === box.top + box.height / 2) return open ? el : null;
        if (y === textBox.top + 12 || y === Math.min(textBox.top + 48, textBox.bottom - 12)) return beginning ? toRead : null;
        if (y === textBox.bottom - 12) return any ? toRead : null;
        return null;
      },
    };
    const fn = new Function('window', 'document', 'performance', 'requestAnimationFrame', 'cancelAnimationFrame', 'MutationObserver', 'Element', `return (${src});`);
    const tracker = fn(h.window, document, h.performance, h.requestAnimationFrame, h.cancelAnimationFrame, h.MutationObserver, class Element {});
    tracker(el, { seenMs: seen, requireOpen, requireBeginning });
    const state = h.window.__afPressReady;
    let frame = 0;
    const advance = (dt) => {
      frame += 1;
      if (frame === mutateAtFrame) h.observers[0].trigger([{ type: 'characterData', target: { parentElement: { closest: () => null } } }]);
      if (frame === rectShiftAtFrame) box = { ...box, top: box.top + 2, bottom: box.bottom + 2 };
      h.stepFrame(dt);
    };
    return { state, advance, getNow: h.getNow };
  };

  // Place 3 mode: AT_START (beginning visible, button off-screen -> requireOpen=false, requireBeginning=true)
  {
    const { state, advance } = runScenario({ requireOpen: false, requireBeginning: true, open: false, beginning: true, any: true });
    advance(16); assert.equal(state.frames, 1); assert.equal(state.stableSince, null);
    advance(16); assert.equal(state.frames, 2); assert.equal(state.stableSince, null);
    advance(16); assert.equal(state.frames, 3); assert.equal(state.stableSince, 48); assert.equal(state.ready, false);
    advance(499); assert.equal(state.ready, false);
    advance(1); assert.equal(state.ready, true);
  }
  // Place 4 mode: IN_MIDDLE (button open, end of text visible, beginning scrolled out -> requireOpen=true, requireBeginning=false)
  {
    const { state, advance } = runScenario({ requireOpen: true, requireBeginning: false, open: true, beginning: false, any: true });
    advance(16); advance(16); advance(16);
    assert.equal(state.stableSince, 48); assert.equal(state.ready, false);
    advance(500); assert.equal(state.ready, true);
  }
  // A rect shift on frame 2 resets stability and delays stableSince until 3 unchanged frames after the shift.
  {
    const { state, advance } = runScenario({ requireOpen: true, requireBeginning: false, open: true, beginning: false, any: true, rectShiftAtFrame: 2 });
    advance(16); assert.equal(state.frames, 1);
    advance(300); assert.equal(state.frames, 1); assert.equal(state.stableSince, null);
    advance(16); assert.equal(state.frames, 2); assert.equal(state.stableSince, null);
    advance(16); assert.equal(state.frames, 3); assert.equal(state.stableSince, 348); assert.equal(state.ready, false);
    advance(499); assert.equal(state.ready, false);
    advance(1); assert.equal(state.ready, true);
  }
  // L9CUIR-7: while aria-disabled="true" (pressOrigin.ts still cooling), tracker does not report ready until it clears.
  {
    const h = makeTrackerHarness();
    let coolingAttr = 'true';
    const box = { left: 10, top: 20, width: 100, height: 30, right: 110, bottom: 50 };
    const place = {
      textContent: 'place text',
      querySelectorAll: () => [],
      querySelector: () => null,
      getBoundingClientRect: () => ({ left: 0, top: 0, width: 300, height: 200 }),
      contains: (node) => node === el || node === place,
    };
    const el = {
      isConnected: true,
      disabled: false,
      offsetWidth: 100,
      offsetHeight: 30,
      getAttribute: (k) => (k === 'data-agrees-to' ? 'r1 hash' : k === 'aria-disabled' ? coolingAttr : null),
      hasAttribute: () => false,
      closest: (sel) => (sel === '[data-focus-place]' ? place : null),
      getBoundingClientRect: () => box,
      contains: (node) => node === el,
    };
    const document = {
      hasFocus: () => true,
      visibilityState: 'visible',
      elementFromPoint: () => el,
    };
    const fn = new Function('window', 'document', 'performance', 'requestAnimationFrame', 'cancelAnimationFrame', 'MutationObserver', 'Element', `return (${src});`);
    const tracker = fn(h.window, document, h.performance, h.requestAnimationFrame, h.cancelAnimationFrame, h.MutationObserver, class Element {});
    tracker(el, { seenMs: seen, requireOpen: true, requireBeginning: true });
    const state = h.window.__afPressReady;
    h.stepFrame(16); h.stepFrame(16); h.stepFrame(16);
    h.stepFrame(500);
    assert.equal(state.ready, false, 'must stay unready while aria-disabled="true"');
    coolingAttr = null;
    h.stepFrame(16);
    assert.equal(state.ready, true, 'becomes ready once aria-disabled clears');
  }
});

test('_MEANT_READY_TRACKER waits for 3 unchanged frames of copy-check + button then CopyCheck UNREAD_MS', () => {
  const py = read('scripts/browser_session.py');
  const src = /^_MEANT_READY_TRACKER = """([\s\S]*?)"""$/m.exec(py)?.[1];
  assert.ok(src, '_MEANT_READY_TRACKER not found');
  const unread = Number(/\bconst\s+UNREAD_MS\s*=\s*(\d+)\s*;/.exec(read('packages/ui/src/components/CopyCheck.tsx'))[1]);
  assert.equal(unread, 500);

  const h = makeTrackerHarness();
  let box = { left: 20, top: 200, width: 120, height: 32, right: 140, bottom: 232 };
  let questionText = '没有查到只在这一份里才有的东西。';
  let hasCheck = true;
  const checkBody = { get textContent() { return questionText; } };
  const dialog = {
    querySelector: (sel) => (sel === '[data-testid="copy-check"]' && hasCheck ? checkBody : null),
    getBoundingClientRect: () => ({ left: 10, top: 10, width: 600, height: 300 }),
    contains: (node) => node === el || node === dialog,
  };
  const el = {
    isConnected: true,
    disabled: false,
    offsetWidth: 120,
    offsetHeight: 32,
    textContent: '移除',
    closest: (sel) => (sel.includes('dialog') ? dialog : null),
    getBoundingClientRect: () => box,
    contains: (node) => node === el,
  };
  const document = {
    visibilityState: 'visible',
    elementFromPoint: () => el,
  };
  const fn = new Function('window', 'document', 'performance', 'requestAnimationFrame', 'cancelAnimationFrame', 'MutationObserver', `return (${src});`);
  const tracker = fn(h.window, document, h.performance, h.requestAnimationFrame, h.cancelAnimationFrame, h.MutationObserver);
  tracker(el, unread);
  const state = h.window.__afMeantReady;

  // Frame 1: stable count = 1, not yet armed.
  h.stepFrame(16);
  assert.equal(state.frames, 1);
  assert.equal(state.stableSince, null);
  // Frame 2: question text changes -> resets frames back to 1.
  questionText = '里面查到 1 类别处可能没有的东西';
  h.stepFrame(300);
  assert.equal(state.frames, 1);
  assert.equal(state.stableSince, null);
  assert.equal(state.changes.at(-1).what, 'changed:question-text');
  // 2 more unchanged frames -> reaches 3 unchanged frames and arms stableSince at t=348.
  h.stepFrame(16);
  assert.equal(state.frames, 2);
  assert.equal(state.stableSince, null);
  h.stepFrame(16);
  assert.equal(state.frames, 3);
  assert.equal(state.stableSince, 348);
  assert.equal(state.ready, false);
  // 499 ms after stableSince: still not ready.
  h.stepFrame(499);
  assert.equal(state.ready, false);
  // 500 ms after stableSince: ready!
  h.stepFrame(1);
  assert.equal(state.ready, true);
});

test('wait_press_ready scrolls only when both require_open and require_beginning keep their default True, and helpers never scroll twice', () => {
  const py = read('scripts/browser_session.py');
  const extractDef = (name) => {
    const m = new RegExp(`^def ${name}\\([^\\n]*\\):\\n([\\s\\S]*?)(?=^\\S|\\Z)`, 'm').exec(py);
    assert.ok(m, `${name} not found in scripts/browser_session.py`);
    return m[1].replace(/"""[\s\S]*?"""/g, '').replace(/'''[\s\S]*?'''/g, '');
  };
  const body = extractDef('wait_press_ready');
  const lines = body.split('\n').map((raw) => {
    const trimmed = raw.trim();
    if (!trimmed || trimmed.startsWith('#')) return null;
    return { indent: raw.length - raw.trimStart().length, text: trimmed };
  }).filter(Boolean);
  assert.ok(lines.length > 0, 'wait_press_ready body is empty');
  const baseIndent = Math.min(...lines.map((l) => l.indent));
  const scrollIndices = lines.map((l, i) => (l.text.includes('scrollIntoView') ? i : -1)).filter((i) => i >= 0);
  assert.ok(scrollIndices.length >= 1, 'wait_press_ready must still bring the button into view in the default call');
  for (const idx of scrollIndices) {
    const line = lines[idx];
    assert.ok(line.indent > baseIndent, `unconditional scrollIntoView in wait_press_ready: ${line.text}`);
    let guard = null;
    for (let j = idx - 1; j >= 0; j--) {
      if (lines[j].indent < line.indent) {
        if (/^if\s+(.+):$/.test(lines[j].text)) guard = lines[j].text;
        break;
      }
    }
    assert.ok(guard, `scrollIntoView in wait_press_ready has no enclosing if-guard: ${line.text}`);
    const cond = /^if\s+(.+):$/.exec(guard)[1].trim();
    assert.match(
      cond,
      /^(?:require_open\s+and\s+require_beginning|require_beginning\s+and\s+require_open)$/,
      `wait_press_ready scrollIntoView must be gated on both default flags, got: ${guard}`,
    );
  }
  // press_agrees / press_agrees_key must not scroll once themselves and then scroll again via wait_press_ready().
  for (const helper of ['press_agrees', 'press_agrees_key']) {
    const helperBody = extractDef(helper);
    const scrollsDirectly = helperBody.includes('scrollIntoView');
    const callsPublicWait = /(^|[^_\w])wait_press_ready\(/.test(helperBody);
    assert.ok(!(scrollsDirectly && callsPublicWait), `${helper} scrolls directly and also calls wait_press_ready() (double scroll)`);
  }
});
