import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { kernelLogTail, policyFor, requestPlan, startFlowKernel, task, until, WORKER, type FlowKernel } from '../src/flow.js';
import type { EventSocket } from '../src/kernel.js';

// An interrupted run: the kernel stops while a worker is running, starts again on the same data
// folder, shows the run as interrupted, and the recoveries route resumes it to a finished thread.

/** A process that ended but was not reaped yet (a zombie on Linux) counts as gone. */
function alive(pid: number): boolean {
  try { process.kill(pid, 0); } catch { return false; }
  if (process.platform !== 'linux') return true;
  try { return !/^\d+ \(.*\) Z/.test(readFileSync(`/proc/${pid}/stat`, 'utf8')); } catch { return false; }
}

// The first kernel is stopped cleanly, as SIGTERM does on POSIX. Windows has no SIGTERM, so there a
// kernel that announces exit-when-stdin-closes is started to exit when its stdin closes.
const cleanStop = process.platform === 'win32' && (process.env.AO_KERNEL_FEATURES ?? '').split(',').map(f => f.trim()).includes('exit-when-stdin-closes')
  ? { args: ['--exit-when-stdin-closes'], stdinPipe: true }
  : {};

type Recovery = { runId: string; phase: string; revision: number; expectedSha: string; actions: string[]; reason?: string; tasks: Array<{ id: string }> };

describe('interrupted run: restart on the same data folder, then resume', () => {
  let first: FlowKernel;
  let second: FlowKernel;
  let events: EventSocket<any>;
  let sessionId: string;
  let runId: string;
  const cleanups: Array<() => unknown> = [];
  const t = { after: (fn: () => unknown) => { cleanups.push(fn); } };
  before(async () => {
    first = await startFlowKernel(t, {
      ...cleanStop,
      script: { plan: { tasks: [task('resumed', 'src/resumed.ts')] }, workers: [{ match: '[执行单] resumed ', hang: true, lines: ['运行到一半'] }] },
    });
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  it('a run with a running worker is stopped together with the kernel', { timeout: 120_000 }, async () => {
    const socket = await first.ws<any>();
    sessionId = (await first.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal((await first.api<any>('PUT /api/routing-policy', { body: policyFor(first.workspace) })).status, 200);
    const card = await requestPlan(first, socket, sessionId);
    const planId = card.message.planPayload.planId;
    runId = 'run_' + planId;
    const approved = await first.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId }, body: { planId, messageId: card.message.id } });
    assert.equal(approved.status, 200);
    await socket.waitFor('THREAD_UPDATED', e => e.thread.sessionId === sessionId && e.thread.status === 'RUNNING' && e.thread.agentId === WORKER, 60_000);
    await until(() => first.calls().some(c => c.event === 'hang'), 'worker stub waiting');
    assert.deepEqual(socket.invalid.map(e => e.message), []);
    await first.stop();
  });

  it('after a restart the run is listed as interrupted with a resume action', { timeout: 120_000 }, async () => {
    second = await startFlowKernel(t, { reuse: { root: first.root, home: first.home, workspace: first.workspace } });
    events = await second.ws<any>();
    assert.equal((await second.api<any>('GET /api/bootstrap')).body.activeSession.session.id, sessionId);
    const list = await until(async () => {
      const r = await second.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId } });
      assert.equal(r.status, 200);
      return (r.body as Recovery[]).find(x => x.runId === runId);
    }, 'recovery entry for the interrupted run');
    assert.ok(list.actions.includes('resume'), 'actions: ' + list.actions.join(',') + '; reason: ' + list.reason + kernelLogTail(second));
    assert.deepEqual(list.tasks.map(x => x.id), ['resumed']);
    assert.match(list.expectedSha, /^[0-9a-f]{40}$/);
    assert.equal(list.phase, 'INTERRUPTED');
    const view = await second.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId }, headers: { 'X-Delivery-View': '1' } });
    assert.equal(view.status, 200);
    const receipt = (view.body.deliveries as Array<Record<string, unknown>>).find(d => d.runId === runId);
    assert.ok(receipt, 'a delivery receipt for the interrupted run');
    assert.equal(receipt.integration, 'none');
  });

  it('resume runs the task again and the worker finishes it', { timeout: 120_000 }, async () => {
    second.setScript({ workers: [{ match: '[执行单] resumed ', write: { 'src/resumed.ts': 'export const resumed = true;\n' }, lines: ['恢复后完成'] }] });
    const workerCalls = second.calls().filter(c => c.event === 'worker' || c.event === 'hang').length;
    const preview = ((await second.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId } })).body as Recovery[]).find(x => x.runId === runId)!;
    const body = { action: 'resume' as const, revision: preview.revision, expectedSha: preview.expectedSha, idempotencyKey: 'resume-' + runId };
    const resumed = await second.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: sessionId, runId }, body });
    assert.equal(resumed.status, 200);
    assert.deepEqual(resumed.body, { ok: true, duplicate: false });
    const again = await second.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: sessionId, runId }, body });
    assert.equal(again.status, 200);
    assert.equal(again.body.duplicate, true, 'the same idempotency key is answered as a duplicate');
    await events.waitFor('THREAD_UPDATED', e => e.thread.sessionId === sessionId && e.thread.status === 'DONE' && e.thread.agentId === WORKER, 90_000);
    assert.equal(second.calls().filter(c => c.event === 'worker' || c.event === 'hang').length, workerCalls + 1);
    await until(async () => {
      const r = await second.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId } });
      return !(r.body as Recovery[]).some(x => x.runId === runId && x.actions.includes('resume'));
    }, 'the run no longer offers resume');
    assert.equal(existsSync(path.join(second.workspace, 'src', 'resumed.ts')), false, 'resume does not publish into the workspace by itself');
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });

  it('the worker that was running when the kernel stopped did not outlive it', { timeout: 60_000 }, async () => {
    const pid = second.calls().find(c => c.event === 'hang')?.pid;
    assert.ok(pid);
    await until(() => !alive(pid), 'the first worker process exited', 30_000);
  });
});
