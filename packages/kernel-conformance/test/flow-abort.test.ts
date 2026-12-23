import assert from 'node:assert/strict';
import { existsSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { after, before, describe, it } from 'node:test';
import { approveNextPlan, kernelLogTail, policyFor, runToMerge, startFlowKernel, task, until, waitForDelivery, WORKING_REASONS,
  type FlowKernel } from '../src/flow.js';
import type { EventSocket } from '../src/kernel.js';
import { dbPath } from '../src/world-db.js';

// A stop after the worker's process is gone: while the kernel still collects the result, during the merge,
// and after it. Whatever the click is answered, the receipt, the thread, the salary and the project say the
// same: no run is ever both cancelled and merged.
//
// The merge is held open by the project's own `post-merge` hook, which git runs inside of the `git merge`
// the kernel waits for: the clicks land in that window every time. The kernel merges into its candidate as
// well, in a work tree that shares the hooks, so the hook looks at the branch.

/** Each file costs several git calls to collect: together far longer than answering a request. */
const FILES = 40;

describe('stops that come after the worker has exited', () => {
  let kernel: FlowKernel;
  let events: EventSocket<any>;
  let sessionId: string;
  const cleanups: Array<() => unknown> = [];
  before(async () => {
    kernel = await startFlowKernel({ after: (fn: () => unknown) => { cleanups.push(fn); } });
    events = await kernel.ws<any>();
    sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) })).status, 200);
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  const threadOf = async (runId: string) => {
    const detail = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } });
    return detail.body.session.threads.find((t: { runId?: string }) => t.runId === runId);
  };
  const abort = (id: string) => kernel.api<any>('POST /api/threads/{id}/intervene', { params: { id }, body: { action: 'abort' } });

  it('a task ended while its result is collected is not delivered, and only that task is ended', { timeout: 180_000 }, async () => {
    const head = kernel.git('rev-parse', 'HEAD');
    const write = Object.fromEntries(Array.from({ length: FILES }, (_, i) => [`many/f${i}.txt`, `line ${i}\n`]));
    kernel.setScript({ plan: { tasks: [task('many', 'many/f0.txt', { writeScope: ['many'] })] }, workers: [{ match: '[执行单] many ', write }] });
    const runId = await approveNextPlan(kernel, events, sessionId);
    const collecting = await events.waitFor('THREAD_UPDATED', e => e.thread.sessionId === sessionId && e.thread.status === 'REVIEWING' &&
      e.thread.title === '写入 many/f0.txt', 120_000);
    const answer = await abort(collecting.thread.id);
    assert.equal(answer.status, 200, JSON.stringify(answer.body) + kernelLogTail(kernel));
    assert.equal(answer.body.thread.status, 'FAILED');
    const receipt = await waitForDelivery(kernel, sessionId, runId, d => !WORKING_REASONS.includes(d.reason));
    assert.deepEqual([receipt.reason, receipt.integration, receipt.attention], ['TASK_ENDED', 'none', false], JSON.stringify(receipt));
    const thread = await until(async () => {
      const t = await threadOf(runId);
      return t?.receipt ? t : undefined;
    }, 'the receipt of the ended task');
    assert.deepEqual([thread.status, thread.receipt.status, thread.receipt.summary], ['FAILED', 'FAILED', '任务已被用户手动终止']);
    assert.equal(kernel.git('rev-parse', 'HEAD'), head, 'nothing was merged');
    const offered = await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId } });
    assert.ok(!offered.body.some((r: { runId: string }) => r.runId === runId), 'the ended task is offered again');
  });

  it('after the merge neither stop claims to have stopped anything', { timeout: 300_000 }, async () => {
    kernel.setScript({ plan: { tasks: [task('late', 'src/late.ts')] },
      workers: [{ match: '[执行单] late ', write: { 'src/late.ts': 'export const late = 1;\n' } }] });
    const { mergedRun } = await runToMerge(kernel, events, sessionId);
    const merged = await waitForDelivery(kernel, sessionId, mergedRun, ['MERGED']);
    assert.equal(merged.integration, 'merged');
    const head = kernel.git('rev-parse', 'HEAD');
    const thread = await threadOf(mergedRun);
    const one = await abort(thread.id);
    assert.deepEqual([one.status, one.body.code, one.body.error], [409, 'ALREADY_MERGED', '已经合入，来不及中止。']);
    await until(async () => (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } })).body.session.session.planStatus === 'COMPLETED' || undefined,
      'the session is completed');
    const all = await kernel.api<any>('POST /api/sessions/{id}/stop-all', { params: { id: sessionId } });
    assert.deepEqual([all.status, all.body.code, all.body.error], [409, 'ALREADY_MERGED', '已经合入，来不及中止。']);
    const receipt = await waitForDelivery(kernel, sessionId, mergedRun, d => !WORKING_REASONS.includes(d.reason));
    assert.deepEqual([receipt.reason, receipt.integration], ['MERGED', 'merged']);
    assert.equal((await threadOf(mergedRun)).status, 'DONE');
    assert.equal(kernel.git('rev-parse', 'HEAD'), head);
    const session = (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } })).body.session.session;
    assert.equal(session.planStatus, 'COMPLETED', 'the stop changed the state of a finished session');
  });

  /** Runs a plan with one task up to the middle of its merge, where `click` is called; then lets git go on. */
  const duringMerge = async (id: string, click: (threadId: string, goOn: () => void) => Promise<void>) => {
    const dir = path.join(kernel.root, 'merge-' + id);
    const hook = path.join(kernel.workspace, '.git', 'hooks', 'post-merge');
    const file = (name: string) => path.join(dir, name).replaceAll('\\', '/');
    mkdirSync(dir, { recursive: true });
    mkdirSync(path.dirname(hook), { recursive: true });
    // It gives up by itself, so that it never outlives a test that failed.
    writeFileSync(hook, `#!/bin/sh\n[ "$(git symbolic-ref --short -q HEAD)" = main ] || exit 0\n: > "${file('merging')}"\ni=0\nwhile [ ! -e "${file('go')}" ] && [ $i -lt 100 ]; do i=$((i+1)); sleep 0.1; done\n`, { mode: 0o755 });
    try {
      kernel.setScript({ plan: { tasks: [task(id, `src/${id}.ts`)] },
        workers: [{ match: `[执行单] ${id} `, write: { [`src/${id}.ts`]: `export const ${id} = 1;\n` } }] });
      const from = events.events.length;
      const runId = await approveNextPlan(kernel, events, sessionId);
      await until(() => existsSync(path.join(dir, 'merging')) || undefined, 'git to be in the middle of the merge', 120_000);
      await click((await threadOf(runId)).id, () => writeFileSync(path.join(dir, 'go'), ''));
      const receipt = await waitForDelivery(kernel, sessionId, runId, d => !WORKING_REASONS.includes(d.reason));
      assert.deepEqual([receipt.reason, receipt.integration], ['MERGED', 'merged'], JSON.stringify(receipt) + kernelLogTail(kernel));
      assert.match(kernel.git('show', `HEAD:src/${id}.ts`), new RegExp(id), 'the result is in the project');
      // Merged is merged: paid once, and nothing that was sent or can be read calls it cancelled.
      const pay = await events.waitFor('LEDGER_APPENDED', e => e.entries.some((x: any) => x.salary?.runId === runId), 60_000);
      assert.equal(pay.entries.filter((x: any) => x.salary?.runId === runId).length, 1);
      const ledger = await kernel.api<any>('GET /api/world/ledger', { query: { limit: '200' } });
      assert.equal(ledger.body.entries.filter((x: any) => x.salary?.runId === runId).length, 1);
      assert.equal((await threadOf(runId)).status, 'DONE');
      const detail = (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } })).body.session;
      assert.equal(detail.session.planStatus, 'COMPLETED');
      const told = events.events.slice(from).filter(e => e.sessionId === sessionId || e.message?.sessionId === sessionId);
      assert.doesNotMatch(JSON.stringify(told), /已取消|已紧急终止|CANCELLED/);
      return runId;
    } finally {
      rmSync(hook, { force: true });
    }
  };

  const clicked: string[] = [];

  it('during the merge a task cannot be ended alone any more, and the answer says so', { timeout: 300_000 }, async () => {
    clicked.push(await duringMerge('single', async (threadId, goOn) => {
      const answer = await abort(threadId);
      goOn();
      assert.deepEqual([answer.status, answer.body.code], [409, 'TASK_NOT_STOPPABLE'], JSON.stringify(answer.body));
      assert.match(answer.body.error, /不能再单独中止/);
    }));
  });

  it('a stop of everything during the merge waits for it and says that it came too late', { timeout: 300_000 }, async () => {
    clicked.push(await duringMerge('every', async (_, goOn) => {
      const answer = kernel.api<any>('POST /api/sessions/{id}/stop-all', { params: { id: sessionId } });
      // Two more round trips, so that the stop is with the kernel before git goes on. An answer that is
      // there already was given without knowing how the merge ends.
      let early = false;
      void answer.then(() => { early = true; });
      for (let i = 0; i < 2; i++) await kernel.api('GET /api/bootstrap');
      const guessed = early;
      goOn();
      const { status, body } = await answer;
      assert.deepEqual([status, body.code], [409, 'ALREADY_MERGED'], JSON.stringify(body));
      assert.match(body.error, /^已经合入，来不及中止。/);
      assert.equal(guessed, false, 'answered in the middle of the merge');
    }));
  });

  it('no event seen on the socket broke the schema', () => {
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });

  it('no stored run is both merged and cancelled', async () => {
    await kernel.stop();
    const db = new DatabaseSync(dbPath(kernel.home), { readOnly: true });
    try {
      const runs = (db.prepare("SELECT key, value_json FROM app_settings WHERE key LIKE 'orchestration_run:%'").all() as Array<{ key: string; value_json: string }>)
        .map(r => ({ id: r.key.slice('orchestration_run:'.length), ...JSON.parse(r.value_json) }));
      const merged = runs.filter(r => r.phase === 'PUBLISHED');
      assert.equal(merged.length, 3);
      for (const id of clicked) assert.ok(merged.some(r => r.id === id), id);
      assert.deepEqual(runs.filter(r => r.phase === 'PUBLISHED' && (r.cancelled || r.endedTasks)), []);
    } finally { db.close(); }
  });
});
