// Run by steps.test.ts in a test process of its own: cases that must fail, on a made-up kernel folder.
// Not a test file of the suite (its name does not end in .test.ts). STEPS_CASE picks the case.
import assert from 'node:assert/strict';
import { appendFileSync, mkdirSync, mkdtempSync, realpathSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { it, type TestContext } from 'node:test';
import { until } from '../src/flow.js';
import { removeFolder, step, stepSync, traced, trackFolder, trackKernel } from '../src/steps.js';

function folder(t: TestContext): string {
  const root = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'af-steps-')));
  console.log('fixture folder: ' + root);
  t.after(() => {
    // What a cleanup changes must not reach the report: it was made before any cleanup ran.
    appendFileSync(path.join(root, 'home', '.agenthub', 'logs', 'kernel.log'), 'logged during cleanup\n');
    removeFolder(root);
  });
  const logs = path.join(root, 'home', '.agenthub', 'logs');
  mkdirSync(logs, { recursive: true });
  writeFileSync(path.join(logs, 'kernel.log'), 'old line\n'.repeat(40) + 'last kernel line\n');
  const call = (pid: number, event: string) => JSON.stringify({ name: 'codex', pid, event }) + '\n';
  writeFileSync(path.join(root, 'stub-calls.log'), call(process.pid, 'worker') + call(process.ppid, 'worker') + call(process.ppid, 'exit'));
  trackFolder(root, path.join(root, 'home'));
  trackKernel(process.pid);
  return root;
}

async function firstSteps(t: TestContext): Promise<void> {
  folder(t);
  stepSync('git init', () => undefined);
  await step('an earlier step', () => Promise.resolve());
}

/** Never holds. Once the case is over it throws, as a request to a stopped kernel does, so the process can end. */
const never = (t: TestContext) => () => step('a poll of it', async () => {
  t.signal.throwIfAborted();
  return undefined;
});

const cases: Record<string, () => void> = {
  // The limit of the case comes first; the limit of the wait is far away, as in the drills.
  'time-limit': () => it('time-limit', { timeout: 3_000 }, traced(async t => {
    await firstSteps(t);
    await until(never(t), 'a condition that never holds', 600_000);
  })),
  'inner-limit': () => it('inner-limit', { timeout: 600_000 }, traced(async t => {
    await firstSteps(t);
    await until(never(t), 'a condition that never holds', 1);
  })),
  assertion: () => it('assertion', traced(async t => {
    await firstSteps(t);
    assert.equal(1, 2, 'one is not two');
  })),
  pass: () => it('pass', traced(firstSteps)),
};
cases[process.env.STEPS_CASE ?? '']();
