import assert from 'node:assert/strict';
import { existsSync, realpathSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { after, before, describe, it } from 'node:test';
import {
  assertDescendantDead,
  identityOf,
  isSameProcessAlive,
  kernelLogTail,
  policyFor,
  requestPlan,
  spawnedCalls,
  spawnOutsider,
  startFlowKernel,
  task,
  waitForDelivery,
  type FlowKernel,
  type Script,
} from '../src/flow.js';
import type { EventSocket } from '../src/kernel.js';
import { dbPath } from '../src/world-db.js';

// Windows-specific process containment black-box cases (design stage1-process-containment.md 7.1, 7.2):
// W1 (cmd /c start /b grandchild), W2 (detached-win & new-console-win), W3 (outsider cwd lock), E1.
const features = (process.env.AO_KERNEL_FEATURES ?? '').split(',').map(f => f.trim());
const hasContainment = features.includes('process-containment');
const skipSuite = !hasContainment
  ? 'AO_KERNEL_FEATURES does not list process-containment (TypeScript kernel has no process containment)'
  : process.platform !== 'win32'
    ? 'Windows-only process containment cases (skipped on non-Windows)'
    : false;

interface QuarantineEntry {
  path: string;
  workspacePath: string;
  reason: string;
  pids: number[];
  at: number;
  kind?: string;
}

function readQuarantineList(home: string): QuarantineEntry[] {
  const file = dbPath(home);
  if (!existsSync(file)) return [];
  const db = new DatabaseSync(file, { readOnly: true });
  try {
    const row = db.prepare("SELECT value_json FROM app_settings WHERE key = 'worktree_quarantine:v1'").get() as
      | { value_json?: string }
      | undefined;
    if (!row?.value_json) return [];
    const parsed = JSON.parse(row.value_json) as unknown;
    return Array.isArray(parsed) ? (parsed as QuarantineEntry[]) : [];
  } finally {
    db.close();
  }
}

function normalizePath(p: string): string {
  const clean = p.replace(/^\\\\\?\\/, '');
  const resolved = existsSync(clean) ? realpathSync.native(clean) : path.resolve(clean);
  return process.platform === 'win32' ? resolved.toLowerCase() : resolved;
}

function sameWinPath(a: string, b: string): boolean {
  return normalizePath(a) === normalizePath(b);
}

describe('process containment (Windows: W1, W2, W3, E1)', { skip: skipSuite }, () => {
  let kernel: FlowKernel;
  let events: EventSocket<any>;
  let sessionId: string;
  const cleanups: Array<() => unknown> = [];
  const allInvalid: Error[] = [];

  before(async () => {
    kernel = await startFlowKernel({ after: (fn: () => unknown) => { cleanups.push(fn); } });
    events = await kernel.ws<any>();
    sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal(
      (await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace, { checks: false, review: false }) })).status,
      200,
    );
  });

  after(async () => {
    if (events) allInvalid.push(...events.invalid);
    for (const fn of cleanups.reverse()) await fn();
  });

  async function startOne(id: string, worker: Script['workers']): Promise<{ runId: string }> {
    kernel.setScript({ plan: { tasks: [task(id, `src/${id}.ts`)] }, workers: worker });
    const card = await requestPlan(kernel, events, sessionId);
    const planId = card.message.planPayload.planId;
    const approved = await kernel.api<any>('POST /api/sessions/{id}/plan/approve', {
      params: { id: sessionId },
      body: { planId, messageId: card.message.id },
    });
    assert.equal(approved.status, 200, JSON.stringify(approved.body));
    return { runId: 'run_' + planId };
  }

  it('W1: grandchild spawned via cmd /c start /b outliving its parent is killed by Job', { timeout: 90_000 }, async () => {
    const { runId } = await startOne('w1', [{
      match: '[执行单] w1 ',
      write: { 'src/w1.ts': 'export const w1 = 1;\n' },
      spawn: [{ name: 'w1-grandchild', kind: 'cmd-start-b-win', writeEveryMs: 100 }],
      exit: 0,
    }]);

    const done = await events.waitFor(
      'THREAD_UPDATED',
      e => e.thread.sessionId === sessionId && e.thread.title === '写入 src/w1.ts' && e.thread.status === 'DONE',
      60_000,
    );
    const spawned = spawnedCalls(kernel, 'w1-grandchild').at(-1);
    assert.ok(spawned, 'expected w1-grandchild spawned record' + kernelLogTail(kernel));

    await assertDescendantDead(identityOf(spawned), spawned.probeFile, 100, 'W1 at DONE' + kernelLogTail(kernel));
    assert.equal(done.thread.receipt?.status, 'PASSED');
    await waitForDelivery(kernel, sessionId, runId, d => d.execution !== 'working', 60_000);
  });

  it('W2: detached-win and new-console-win descendants are killed by Job', { timeout: 90_000 }, async () => {
    const { runId } = await startOne('w2', [{
      match: '[执行单] w2 ',
      write: { 'src/w2.ts': 'export const w2 = 1;\n' },
      spawn: [
        { name: 'w2-detached', kind: 'detached-win', writeEveryMs: 100 },
        { name: 'w2-newcon', kind: 'new-console-win', writeEveryMs: 100 },
      ],
      exit: 0,
    }]);

    const done = await events.waitFor(
      'THREAD_UPDATED',
      e => e.thread.sessionId === sessionId && e.thread.title === '写入 src/w2.ts' && e.thread.status === 'DONE',
      60_000,
    );
    const detached = spawnedCalls(kernel, 'w2-detached').at(-1);
    const newcon = spawnedCalls(kernel, 'w2-newcon').at(-1);
    assert.ok(detached, 'expected w2-detached spawned record' + kernelLogTail(kernel));
    assert.ok(newcon, 'expected w2-newcon spawned record' + kernelLogTail(kernel));

    await assertDescendantDead(identityOf(detached), detached.probeFile, 100, 'W2 detached-win' + kernelLogTail(kernel));
    await assertDescendantDead(identityOf(newcon), newcon.probeFile, 100, 'W2 new-console-win' + kernelLogTail(kernel));

    // If any exitConfirmation appeared for this thread, its containment must be 'job'.
    const confirmEvents = events.events.filter(
      e => e.type === 'THREAD_UPDATED' && e.thread?.id === done.thread.id && e.thread?.exitConfirmation,
    );
    for (const ev of confirmEvents) {
      assert.equal(ev.thread.exitConfirmation.containment, 'job', JSON.stringify(ev.thread.exitConfirmation));
    }

    assert.equal(done.thread.receipt?.status, 'PASSED');
    await waitForDelivery(kernel, sessionId, runId, d => d.execution !== 'working', 60_000);
  });

  it('W3: outsider holding worktree cwd causes quarantine without killing the outsider', { timeout: 90_000 }, async t => {
    const k = await startFlowKernel(t);
    const ev = await k.ws<any>();
    const sid = (await k.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal(
      (await k.api<any>('PUT /api/routing-policy', { body: policyFor(k.workspace, { checks: false, review: false }) })).status,
      200,
    );

    const flag = 'w3-release.flag';
    k.setScript({
      plan: { tasks: [task('w3', 'src/w3.ts')] },
      workers: [{
        match: '[执行单] w3 ',
        write: { 'src/w3.ts': 'export const w3 = 1;\n' },
        waitForFile: flag,
        exit: 0,
      }],
    });
    const card = await requestPlan(k, ev, sid);
    const planId = card.message.planPayload.planId;
    assert.equal(
      (await k.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sid }, body: { planId, messageId: card.message.id } })).status,
      200,
    );

    const running = await ev.waitFor(
      'THREAD_UPDATED',
      e => e.thread.sessionId === sid && e.thread.title === '写入 src/w3.ts' && e.thread.status === 'RUNNING' && e.thread.worktreePath,
      60_000,
    );
    const wtPath = String(running.thread.worktreePath);
    assert.ok(existsSync(wtPath), 'W3 worktree exists: ' + wtPath);

    const outsider = await spawnOutsider(wtPath, path.join(k.root, 'probes', 'w3-outsider.log'), 100);
    try {
      writeFileSync(path.join(k.root, flag), 'go\n');

      const done = await ev.waitFor(
        'THREAD_UPDATED',
        e => e.thread.id === running.thread.id && e.thread.status === 'DONE',
        60_000,
      );
      assert.equal(done.thread.receipt?.status, 'PASSED');
      assert.ok(existsSync(wtPath), 'occupied worktree must not be deleted');
      assert.equal(isSameProcessAlive(outsider.identity), true, 'outsider must not be killed');

      await waitForDelivery(k, sid, 'run_' + planId, d => d.execution !== 'working', 60_000);
      allInvalid.push(...ev.invalid);
      await k.stop();

      const list = readQuarantineList(k.home);
      const entry = list.find(e => sameWinPath(e.path, wtPath));
      assert.ok(entry, 'occupied worktree must appear in worktree_quarantine:v1: ' + JSON.stringify(list));
      assert.ok(typeof entry.reason === 'string' && entry.reason.length > 0, 'quarantine entry must carry a reason');
    } finally {
      await outsider.stop();
    }
  });

  it('E1 (Windows): every server event including exitConfirmation matches the schema', () => {
    const errors = [...allInvalid, ...events.invalid].map(e => e.message);
    assert.deepEqual(errors, []);
  });
});
