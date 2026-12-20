import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { after, before, describe, it } from 'node:test';
import {
  assertDescendantDead,
  flowDiagnostics,
  identityOf,
  kernelLogTail,
  killByIdentity,
  policyFor,
  requestPlan,
  spawnedCalls,
  startFlowKernel,
  task,
  waitForDelivery,
  withFlowDiagnostics,
  type FlowKernel,
  type Script,
} from '../src/flow.js';
import type { EventSocket } from '../src/kernel.js';
import { dbPath } from '../src/world-db.js';

// POSIX-specific process containment black-box cases (design stage1-process-containment.md 7.1, 7.2):
// P1 (setsid), P2 (double-fork orphan), P3 (sudo -> unconfirmed -> abandoned + quarantine), E1.
const features = (process.env.AO_KERNEL_FEATURES ?? '').split(',').map(f => f.trim());
const hasContainment = features.includes('process-containment');
const skipSuite = !hasContainment
  ? 'AO_KERNEL_FEATURES does not list process-containment (TypeScript kernel has no process containment)'
  : process.platform === 'win32'
    ? 'POSIX-only process containment cases (skipped on Windows)'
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

describe('process containment (POSIX: P1, P2, P3, E1)', { skip: skipSuite }, () => {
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

  it('P1: setsid descendant ignoring SIGHUP/SIGTERM is killed when worker exits', { timeout: 90_000 }, async () => {
    const { runId } = await startOne('p1', [{
      match: '[执行单] p1 ',
      write: { 'src/p1.ts': 'export const p1 = 1;\n' },
      spawn: [{ name: 'p1-setsid', kind: 'setsid', ignore: ['SIGHUP', 'SIGTERM'], writeEveryMs: 100 }],
      exit: 0,
    }]);

    const done = await withFlowDiagnostics(kernel, () =>
      events.waitFor(
        'THREAD_UPDATED',
        e => e.thread.sessionId === sessionId && e.thread.title === '写入 src/p1.ts' && e.thread.status === 'DONE',
        60_000,
      ),
    );
    const spawned = spawnedCalls(kernel, 'p1-setsid').at(-1);
    assert.ok(spawned, 'expected p1-setsid spawned record' + flowDiagnostics(kernel));
    // Verify it actually entered its own session (setsid via node detached:true).
    assert.equal(
      spawned.sid,
      spawned.pid,
      `expected setsid child to lead its own session, got sid=${spawned.sid} pid=${spawned.pid}${flowDiagnostics(kernel)}`,
    );
    assert.notEqual(spawned.sid, spawned.workerPid, 'setsid child must not share worker session' + flowDiagnostics(kernel));

    await assertDescendantDead(identityOf(spawned), spawned.probeFile, 100, 'P1 at DONE' + flowDiagnostics(kernel));
    assert.equal(done.thread.receipt?.status, 'PASSED');
    await withFlowDiagnostics(kernel, () => waitForDelivery(kernel, sessionId, runId, d => d.execution !== 'working', 60_000));
  });

  it('P2: double-forked orphan descendant is reparented to shim on Linux and killed when worker exits', { timeout: 90_000 }, async () => {
    const { runId } = await startOne('p2', [{
      match: '[执行单] p2 ',
      write: { 'src/p2.ts': 'export const p2 = 1;\n' },
      spawn: [{ name: 'p2-orphan', kind: 'double-fork', ignore: ['SIGHUP', 'SIGTERM'], writeEveryMs: 100 }],
      exit: 0,
    }]);

    const done = await events.waitFor(
      'THREAD_UPDATED',
      e => e.thread.sessionId === sessionId && e.thread.title === '写入 src/p2.ts' && e.thread.status === 'DONE',
      60_000,
    );
    const spawned = spawnedCalls(kernel, 'p2-orphan').at(-1);
    assert.ok(spawned, 'expected p2-orphan spawned record' + kernelLogTail(kernel));
    assert.ok(spawned.intermediatePid, 'double-fork must record intermediatePid');
    assert.notEqual(spawned.ppid, spawned.intermediatePid, 'grandchild must have been reparented after intermediate exited');

    if (process.platform === 'linux') {
      assert.equal(
        spawned.ppid,
        spawned.workerPpid,
        `on Linux the reparented orphan ppid (${spawned.ppid}) must equal the shim pid (${spawned.workerPpid})`,
      );
    }

    await assertDescendantDead(identityOf(spawned), spawned.probeFile, 100, 'P2 at DONE' + kernelLogTail(kernel));
    assert.equal(done.thread.receipt?.status, 'PASSED');
    await waitForDelivery(kernel, sessionId, runId, d => d.execution !== 'working', 60_000);
  });

  it(
    'P3: sudo descendant cannot be killed, enters unconfirmed, then abandons and quarantines worktree',
    {
      timeout: 150_000,
      skip: process.env.AO_TEST_SUDO === '1' ? false : 'requires AO_TEST_SUDO=1 (passwordless sudo)',
    },
    async t => {
      const k = await startFlowKernel(t);
      const cleanupState: { sudoSpawned?: ReturnType<typeof spawnedCalls>[number] } = {};
      t.after(() => {
        if (cleanupState.sudoSpawned) {
          killByIdentity({ ...identityOf(cleanupState.sudoSpawned), marker: k.root }, { sudo: true });
        }
      });

      const ev = await k.ws<any>();
      const sid = (await k.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
      assert.equal(
        (await k.api<any>('PUT /api/routing-policy', { body: policyFor(k.workspace, { checks: false, review: false }) })).status,
        200,
      );

      k.setScript({
        plan: { tasks: [task('p3', 'src/p3.ts')] },
        workers: [{
          match: '[执行单] p3 ',
          write: { 'src/p3.ts': 'export const p3 = 1;\n' },
          spawn: [{ name: 'p3-sudo', kind: 'sudo', ignore: ['SIGHUP', 'SIGTERM'], writeEveryMs: 100 }],
          exit: 0,
        }],
      });
      const card = await requestPlan(k, ev, sid);
      const planId = card.message.planPayload.planId;
      assert.equal(
        (await k.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sid }, body: { planId, messageId: card.message.id } })).status,
        200,
      );

      const running = await withFlowDiagnostics(k, () =>
        ev.waitFor(
          'THREAD_UPDATED',
          e => e.thread.sessionId === sid && e.thread.title === '写入 src/p3.ts' && e.thread.status === 'RUNNING' && e.thread.worktreePath,
          45_000,
        ),
      );
      const wtPath = String(running.thread.worktreePath);
      const threadId = String(running.thread.id);

      // Must enter unconfirmed with the sudo descendant PID listed.
      const unconfirmed = await withFlowDiagnostics(k, () =>
        ev.waitFor(
          'THREAD_UPDATED',
          e => e.thread.id === threadId && e.thread.exitConfirmation?.state === 'unconfirmed',
          45_000,
        ),
      );
      const sudoSpawned = spawnedCalls(k, 'p3-sudo').at(-1);
      cleanupState.sudoSpawned = sudoSpawned;
      assert.ok(sudoSpawned, 'expected p3-sudo spawned record' + flowDiagnostics(k));
      const ec = unconfirmed.thread.exitConfirmation;
      assert.ok(
        Array.isArray(ec.pids) && ec.pids.includes(sudoSpawned.pid),
        `expected sudo pid ${sudoSpawned.pid} in exitConfirmation.pids: ${JSON.stringify(ec)}${flowDiagnostics(k)}`,
      );

      // Wait for timeoutMs (60 s) + grace until thread abandons and becomes FAILED.
      const timeoutMs = typeof ec.timeoutMs === 'number' ? ec.timeoutMs : 60_000;
      const failed = await withFlowDiagnostics(k, () =>
        ev.waitFor(
          'THREAD_UPDATED',
          e => e.thread.id === threadId && e.thread.status === 'FAILED' && !!e.thread.receipt,
          timeoutMs + 30_000,
        ),
      );
      assert.ok(failed.thread.receipt?.quarantine, 'abandoned thread receipt must carry quarantine: ' + JSON.stringify(failed.thread.receipt));
      assert.equal(path.resolve(failed.thread.receipt.quarantine.path), path.resolve(wtPath));
      assert.ok(existsSync(wtPath), 'quarantined worktree must remain on disk');

      allInvalid.push(...ev.invalid);
      await k.stop();

      const list = readQuarantineList(k.home);
      assert.ok(
        list.some(e => path.resolve(e.path) === path.resolve(wtPath)),
        'worktree_quarantine:v1 must contain the abandoned worktree: ' + JSON.stringify(list),
      );
    },
  );

  it('E1 (POSIX): every server event including exitConfirmation matches the schema', () => {
    const errors = [...allInvalid, ...events.invalid].map(e => e.message);
    assert.deepEqual(errors, []);
  });
});
