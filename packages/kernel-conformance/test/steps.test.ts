// What a traced case says when it runs into its time limit or fails (src/steps.ts). Each case runs
// steps-fixture.ts in a test process of its own and reads what its reporter prints.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, readFileSync, rmSync } from 'node:fs';
import path from 'node:path';
import { it, type TestContext } from 'node:test';
import { packageDir } from '../src/contract.js';

function run(t: TestContext, name: string, env: Record<string, string> = {}) {
  const { NODE_TEST_CONTEXT: _context, AF_STEP_TIMES: _times, AF_KEEP_FAILED: _keep, ...rest } = process.env;
  const result = spawnSync(process.execPath,
    [path.join(packageDir, 'node_modules', 'tsx', 'dist', 'cli.mjs'), '--test', '--test-reporter=spec', path.join('test', 'steps-fixture.ts')],
    { cwd: packageDir, env: { ...rest, ...env, STEPS_CASE: name }, encoding: 'utf8', windowsHide: true });
  const output = result.stdout + result.stderr;
  const root = /^fixture folder: (.+)$/m.exec(output)?.[1].trim();
  assert.ok(root, output);
  t.after(() => rmSync(root, { recursive: true, force: true }));
  // The part kernel-rs.mjs prints for a failed file.
  const details = output.slice(Math.max(0, output.indexOf('failing tests:')));
  return { status: result.status, output, details, root };
}

function assertReport(details: string): void {
  assert.match(details, /\+\d+\.\d s git init: \d+\.\d s\n/);
  assert.match(details, /\+\d+\.\d s an earlier step: \d+\.\d s\n/);
  assert.match(details, /live processes of this test: 2 \(kernels 1, stub CLIs 1: codex worker \d+\)/);
  assert.match(details, /kernel log:\n(\s*old line\n){19}\s*last kernel line\n/);
  assert.doesNotMatch(details, /logged during cleanup/);
}

it('the time limit of a case names the step it was waiting in, the steps before it and the kernel log', t => {
  const r = run(t, 'time-limit');
  assert.equal(r.status, 1);
  assert.match(r.details, /test timed out after 3000ms\n\s*waiting in step: a condition that never holds: \d+\.\d s \(\d+ calls inside, slowest a poll of it/);
  assert.match(r.details, /a condition that never holds: .* STILL OPEN\n/);
  assertReport(r.details);
  assert.equal(existsSync(r.root), false, 'removed as always');
  assert.doesNotMatch(r.output, /\[steps\]|folder kept/);
});

it('a wait that reaches its own limit, and a failed assertion, carry the same report', t => {
  const wait = run(t, 'inner-limit');
  assert.equal(wait.status, 1);
  assert.match(wait.details, /timed out waiting for a condition that never holds\n\s*failed in step: a condition that never holds: .* FAILED/);
  assertReport(wait.details);
  const assertion = run(t, 'assertion');
  assert.equal(assertion.status, 1);
  assert.match(assertion.details, /one is not two\n\s*1 !== 2\n\s*failed after step: an earlier step: /);
  assertReport(assertion.details);
});

it('AF_KEEP_FAILED=1 keeps the folder of a failed case and says where; a passed case is still removed', t => {
  const failed = run(t, 'time-limit', { AF_KEEP_FAILED: '1' });
  assert.ok(existsSync(failed.root));
  assert.ok(failed.details.includes('folder kept: ' + failed.root), failed.details);
  assert.match(readFileSync(path.join(failed.root, 'steps.log'), 'utf8'), /Z start a condition that never holds\n$/);
  const passed = run(t, 'pass', { AF_KEEP_FAILED: '1' });
  assert.equal(passed.status, 0, passed.output);
  assert.equal(existsSync(passed.root), false);
});

it('AF_STEP_TIMES=1 prints one line per case; without it a passed case prints none', t => {
  const on = run(t, 'pass', { AF_STEP_TIMES: '1' });
  assert.equal(on.status, 0, on.output);
  assert.deepEqual(on.output.match(/^.*\[steps\].*$/gm)?.map(l => l.trim().replace(/\d+\.\d\d/g, 'N')),
    ['[steps] pass | ok N | outside=N | git init=N | an earlier step=N']);
  assert.doesNotMatch(run(t, 'pass').output, /\[steps\]/);
});
