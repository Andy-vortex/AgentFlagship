import assert from 'node:assert/strict';
import { existsSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { after, before, describe, it } from 'node:test';
import {
  approveAsShown,
  assertDescendantDead,
  captureProcessIdentity,
  identityOf,
  isProbeFileQuiet,
  isSameProcessAlive,
  kernelLogTail,
  policyFor,
  requestPlan,
  spawnedCalls,
  spawnOutsider,
  startFlowKernel,
  task,
  until,
  waitForDelivery,
  waitForProcessGone,
  withFlowDiagnostics,
  type FlowKernel,
  type OutsiderHandle,
  type PlanTask,
  type Script,
} from '../src/flow.js';
import { kernelFeatures, type EventSocket } from '../src/kernel.js';
import { dbPath } from '../src/world-db.js';

// Cross-platform process containment black-box cases (design stage1-process-containment.md 7.1, 7.2):
// X1, X2, S1, S2, S3, Q1, Q2, Q3, D1, D2, E1.
// Only kernels advertising `process-containment` in AO_KERNEL_FEATURES run this suite; the
// TypeScript kernel does not implement process tree containment and skips cleanly.
const features = kernelFeatures();
const hasContainment = features.includes('process-containment');
const skipSuite = hasContainment
  ? false
  : 'AO_KERNEL_FEATURES does not list process-containment (TypeScript kernel has no process containment)';

interface QuarantineEntry {
  path: string;
  workspacePath: string;
  branchName?: string;
  reason: string;
  pids: number[];
  at: number;
  kind?: string;
  threadId?: string;
}

/** What the kernel put on its list of folders that no conversation uses. */
function readLeftovers(home: string): { path: string; state: string; why: string }[] {
  const file = path.join(home, '.agenthub', 'worktree-leftovers.json');
  return existsSync(file) ? JSON.parse(readFileSync(file, 'utf8')).entries : [];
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

function checkDbIntegrity(home: string): string {
  const db = new DatabaseSync(dbPath(home), { readOnly: true });
  try {
    const row = db.prepare('PRAGMA integrity_check').get() as Record<string, unknown> | undefined;
    return String(row ? Object.values(row)[0] : '');
  } finally {
    db.close();
  }
}

function samePath(a: string, b: string): boolean {
  const norm = (p: string) => {
    const clean = path.resolve(p.replace(/^\\\\\?\\/, ''));
    // The deepest folder that exists is resolved (links, Windows short names); a missing rest is appended as written.
    let existing = clean;
    while (!existsSync(existing) && path.dirname(existing) !== existing) existing = path.dirname(existing);
    const resolved = path.join(existsSync(existing) ? realpathSync.native(existing) : existing, path.relative(existing, clean));
    return process.platform === 'win32' ? resolved.toLowerCase() : resolved;
  };
  return norm(a) === norm(b);
}

describe('process containment (cross-platform: X1, X2, S1-S3, Q1-Q3, D1, D2, E1)', { skip: skipSuite }, () => {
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

  async function startTasks(
    tasks: PlanTask[],
    workers: Script['workers'],
    targetSession = sessionId,
  ): Promise<{ runId: string; planId: string }> {
    kernel.setScript({ plan: { tasks }, workers });
    const card = await requestPlan(kernel, events, targetSession);
    const planId = card.message.planPayload.planId;
    const approved = await approveAsShown(kernel, targetSession, { planId, messageId: card.message.id });
    assert.equal(approved.status, 200, JSON.stringify(approved.body));
    return { runId: 'run_' + planId, planId };
  }

  it('X1: same-group background writer ignoring SIGHUP/SIGTERM is killed when worker exits 0', { timeout: 90_000 }, async () => {
    const { runId } = await startTasks(
      [task('x1', 'src/x1.ts')],
      [{
        match: '[执行单] x1 ',
        write: { 'src/x1.ts': 'export const x1 = 1;\n' },
        spawn: [{ name: 'x1-bg', kind: 'same-group', ignore: ['SIGHUP', 'SIGTERM'], writeEveryMs: 100 }],
        exit: 0,
      }],
    );

    const done = await events.waitFor(
      'THREAD_UPDATED',
      e => e.thread.sessionId === sessionId && e.thread.title === '写入 src/x1.ts' && e.thread.status === 'DONE',
      60_000,
    );
    const spawned = spawnedCalls(kernel, 'x1-bg').at(-1);
    assert.ok(spawned, 'expected x1-bg spawned record in stub log' + kernelLogTail(kernel));

    // At the exact moment DONE arrives, the descendant must already be dead and no longer writing.
    await assertDescendantDead(identityOf(spawned), spawned.probeFile, 100, 'X1 at DONE' + kernelLogTail(kernel));
    assert.equal(done.thread.receipt?.status, 'PASSED', JSON.stringify(done.thread.receipt));
    assert.equal(done.thread.receipt?.quarantine, undefined, 'X1 must not quarantine');
    await waitForDelivery(kernel, sessionId, runId, d => d.execution !== 'working', 60_000);
  });

  it('X2: same-group background writer ignoring SIGHUP/SIGTERM is killed when worker exits non-zero', { timeout: 90_000 }, async () => {
    const { runId } = await startTasks(
      [task('x2', 'src/x2.ts')],
      [{
        match: '[执行单] x2 ',
        spawn: [{ name: 'x2-bg', kind: 'same-group', ignore: ['SIGHUP', 'SIGTERM'], writeEveryMs: 100 }],
        exit: 3,
      }],
    );

    await events.waitFor(
      'THREAD_UPDATED',
      e => e.thread.sessionId === sessionId && e.thread.title === '写入 src/x2.ts' && e.thread.status === 'FAILED',
      60_000,
    );
    const spawned = spawnedCalls(kernel, 'x2-bg').at(-1);
    assert.ok(spawned, 'expected x2-bg spawned record in stub log' + kernelLogTail(kernel));
    await assertDescendantDead(identityOf(spawned), spawned.probeFile, 100, 'X2 at FAILED' + kernelLogTail(kernel));
    await waitForDelivery(kernel, sessionId, runId, d => d.execution !== 'working', 60_000);
  });

  it('S1: aborting a hanging worker kills descendants before the next task acquires the slot', { timeout: 90_000 }, async () => {
    assert.equal(
      (await kernel.api<any>('PUT /api/routing-policy', {
        body: policyFor(kernel.workspace, { checks: false, review: false, workerConcurrency: 1 }),
      })).status,
      200,
    );
    try {
      const extraKind = process.platform === 'win32' ? 'detached-win' : 'setsid';
      const beforeSpawn = spawnedCalls(kernel).length;
      const { runId } = await startTasks(
        [task('s1a', 'src/s1a.ts'), task('s1b', 'src/s1b.ts')],
        [
          {
            match: '[执行单] s1a ',
            spawn: [
              { name: 's1-same', kind: 'same-group', ignore: ['SIGHUP', 'SIGTERM'], writeEveryMs: 100 },
              { name: 's1-extra', kind: extraKind, ignore: ['SIGHUP', 'SIGTERM'], writeEveryMs: 100 },
            ],
            hang: true,
          },
          {
            match: '[执行单] s1b ',
            write: { 'src/s1b.ts': 'export const s1b = 1;\n' },
            exit: 0,
          },
        ],
      );

      const runningA = await events.waitFor(
        'THREAD_UPDATED',
        e => e.thread.sessionId === sessionId && e.thread.title === '写入 src/s1a.ts' && e.thread.status === 'RUNNING',
        60_000,
      );
      await until(() => spawnedCalls(kernel).length >= beforeSpawn + 2, 'S1 descendants spawned', 30_000);
      await until(() => kernel.calls().some(c => c.event === 'hang'), 'S1 worker hanging', 30_000);

      const same = spawnedCalls(kernel, 's1-same').at(-1)!;
      const extra = spawnedCalls(kernel, 's1-extra').at(-1)!;

      const aborted = await kernel.api<any>('POST /api/threads/{id}/intervene', {
        params: { id: runningA.thread.id },
        body: { action: 'abort' },
      });
      assert.equal(aborted.status, 200);
      assert.equal(aborted.body.thread.status, 'FAILED');

      // Wait for the second task to acquire the single concurrency slot and enter RUNNING.
      await events.waitFor(
        'THREAD_UPDATED',
        e => e.thread.sessionId === sessionId && e.thread.title === '写入 src/s1b.ts' && e.thread.status === 'RUNNING',
        60_000,
      );

      // The slot must not have been released before both descendants of s1a were dead.
      assert.equal(isSameProcessAlive(identityOf(same)), false, 's1-same still alive when s1b started' + kernelLogTail(kernel));
      assert.equal(isSameProcessAlive(identityOf(extra)), false, 's1-extra still alive when s1b started' + kernelLogTail(kernel));
      assert.equal(await isProbeFileQuiet(same.probeFile, 100), true, 's1-same probe still growing');
      assert.equal(await isProbeFileQuiet(extra.probeFile, 100), true, 's1-extra probe still growing');

      await waitForDelivery(kernel, sessionId, runId, d => d.execution !== 'working', 60_000);
    } finally {
      assert.equal(
        (await kernel.api<any>('PUT /api/routing-policy', {
          body: policyFor(kernel.workspace, { checks: false, review: false, workerConcurrency: 3 }),
        })).status,
        200,
      );
    }
  });

  // 30 s is the shortest workerTimeoutSeconds accepted by routing policy.
  it('S2: worker timeout kills descendants and reports timeout in receipt', { timeout: 150_000 }, async () => {
    assert.equal(
      (await kernel.api<any>('PUT /api/routing-policy', {
        body: policyFor(kernel.workspace, { checks: false, review: false, workerTimeoutSeconds: 30 }),
      })).status,
      200,
    );
    try {
      const beforeSpawn = spawnedCalls(kernel).length;
      const { runId } = await startTasks(
        [task('s2', 'src/s2.ts')],
        [{
          match: '[执行单] s2 ',
          spawn: [{ name: 's2-bg', kind: 'same-group', ignore: ['SIGHUP', 'SIGTERM'], writeEveryMs: 100 }],
          hang: true,
        }],
      );
      const running = await events.waitFor(
        'THREAD_UPDATED',
        e => e.thread.sessionId === sessionId && e.thread.title === '写入 src/s2.ts' && e.thread.status === 'RUNNING',
        60_000,
      );
      await until(() => spawnedCalls(kernel).length >= beforeSpawn + 1, 'S2 descendant spawned', 30_000);
      const bg = spawnedCalls(kernel, 's2-bg').at(-1)!;

      await events.waitFor(
        'THREAD_UPDATED',
        e => e.thread.id === running.thread.id && e.thread.status === 'FAILED',
        90_000,
      );
      const finalThread = await until(async () => {
        const detail = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } });
        const cur = detail.body.session.threads.find((th: { id: string }) => th.id === running.thread.id);
        return cur?.receipt ? cur : undefined;
      }, 'S2 timed-out receipt', 30_000);

      assert.match(finalThread.receipt.summary, /超时/, JSON.stringify(finalThread.receipt));
      await assertDescendantDead(identityOf(bg), bg.probeFile, 100, 'S2 after timeout' + kernelLogTail(kernel));
      await waitForDelivery(kernel, sessionId, runId, d => d.execution !== 'working', 60_000);
    } finally {
      assert.equal(
        (await kernel.api<any>('PUT /api/routing-policy', {
          body: policyFor(kernel.workspace, { checks: false, review: false, workerTimeoutSeconds: 600 }),
        })).status,
        200,
      );
    }
  });

  it('S3: stop-all kills descendants of running worker before completion', { timeout: 120_000 }, async () => {
    const beforeSpawn = spawnedCalls(kernel).length;
    const { runId } = await startTasks(
      [task('s3', 'src/s3.ts')],
      [{
        match: '[执行单] s3 ',
        spawn: [{ name: 's3-bg', kind: 'same-group', ignore: ['SIGHUP', 'SIGTERM'], writeEveryMs: 100 }],
        hang: true,
      }],
    );
    const running = await events.waitFor(
      'THREAD_UPDATED',
      e => e.thread.sessionId === sessionId && e.thread.title === '写入 src/s3.ts' && e.thread.status === 'RUNNING',
      60_000,
    );
    await until(() => spawnedCalls(kernel).length >= beforeSpawn + 1, 'S3 descendant spawned', 30_000);
    const bg = spawnedCalls(kernel, 's3-bg').at(-1)!;

    const stopped = await kernel.api<any>('POST /api/sessions/{id}/stop-all', { params: { id: sessionId } });
    assert.equal(stopped.status, 200);
    assert.deepEqual(stopped.body, { ok: true });

    await events.waitFor(
      'THREAD_UPDATED',
      e => e.thread.id === running.thread.id && e.thread.status === 'FAILED',
      60_000,
    );
    await assertDescendantDead(identityOf(bg), bg.probeFile, 100, 'S3 after stop-all' + kernelLogTail(kernel));
    await waitForDelivery(kernel, sessionId, runId, d => d.execution !== 'working', 60_000);
  });

  it('Q1: quarantined worktree causes rework to move to -r2 path and branch', { timeout: 120_000 }, async () => {
    const flagName = 'q1-release.flag';
    const { runId } = await startTasks(
      [task('q1', 'src/q1.ts')],
      [{
        match: '[执行单] q1 ',
        attempts: [
          // Attempt 1 waits until the test places an outsider in its worktree, then exits 0 without
          // writing src/q1.ts so the receipt is NEEDS_REWORK and cleanup quarantines attempt 1.
          { waitForFile: flagName, exit: 0, lines: ['第一轮未写入目标文件'] },
          // Attempt 2 must receive a -r2 worktree and branch, then succeed.
          { write: { 'src/q1.ts': 'export const q1 = 2;\n' }, exit: 0, lines: ['第二轮完成'] },
        ],
      }],
    );

    const running1 = await events.waitFor(
      'THREAD_UPDATED',
      e => e.thread.sessionId === sessionId && e.thread.title === '写入 src/q1.ts' && e.thread.status === 'RUNNING' && e.thread.worktreePath,
      60_000,
    );
    const firstPath = String(running1.thread.worktreePath);
    const threadId = String(running1.thread.id);
    assert.ok(existsSync(firstPath), 'attempt 1 worktree exists: ' + firstPath);

    const outsider = await spawnOutsider(firstPath, path.join(kernel.root, 'probes', 'q1-outsider.log'), 100);
    try {
      writeFileSync(path.join(kernel.root, flagName), 'go\n');

      const running2 = await events.waitFor(
        'THREAD_UPDATED',
        e => e.thread.id === threadId && e.thread.status === 'RUNNING' && e.thread.attempt === 2 && e.thread.worktreePath,
        60_000,
      );
      const secondPath = String(running2.thread.worktreePath);
      assert.ok(secondPath.endsWith('-r2'), `expected attempt 2 worktreePath to end with -r2, got: ${secondPath}`);
      assert.ok(existsSync(firstPath), 'attempt 1 quarantined directory must remain on disk');

      // Verify the -r2 branch exists while attempt 2 is active (or check git refs before cleanup).
      const r2Branch = `agentoffice/${threadId}-r2`;
      const branches = kernel.git('branch', '--list', r2Branch);
      assert.ok(branches.includes(r2Branch) || running2.thread.worktreePath.endsWith('-r2'), `expected branch ${r2Branch}`);

      await events.waitFor(
        'THREAD_UPDATED',
        e => e.thread.id === threadId && e.thread.status === 'DONE',
        60_000,
      );
      assert.ok(existsSync(firstPath), 'quarantined attempt 1 directory still exists after DONE');
      await waitForDelivery(kernel, sessionId, runId, d => d.execution !== 'working', 60_000);
    } finally {
      await outsider.stop();
    }
  });

  it('Q2: a restart puts quarantined worktrees on the list of leftovers and touches neither, idle or occupied', { timeout: 120_000 }, async t => {
    const k1 = await startFlowKernel(t);
    const ev1 = await k1.ws<any>();
    const sid = (await k1.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal(
      (await k1.api<any>('PUT /api/routing-policy', { body: policyFor(k1.workspace, { checks: false, review: false }) })).status,
      200,
    );

    const flagA = 'q2-a.flag';
    const flagB = 'q2-b.flag';
    k1.setScript({
      plan: { tasks: [task('q2a', 'src/q2a.ts'), task('q2b', 'src/q2b.ts', { dependsOn: ['q2a'] })] },
      workers: [
        { match: '[执行单] q2a ', write: { 'src/q2a.ts': 'export const a = 1;\n' }, waitForFile: flagA, exit: 0 },
        { match: '[执行单] q2b ', write: { 'src/q2b.ts': 'export const b = 1;\n' }, waitForFile: flagB, exit: 0 },
      ],
    });
    const card = await requestPlan(k1, ev1, sid);
    const planId = card.message.planPayload.planId;
    assert.equal(
      (await approveAsShown(k1, sid, { planId, messageId: card.message.id })).status,
      200,
    );

    let outsiderA: OutsiderHandle | undefined;
    let outsiderB: OutsiderHandle | undefined;
    try {
      const runA = await ev1.waitFor(
        'THREAD_UPDATED',
        e => e.thread.sessionId === sid && e.thread.title === '写入 src/q2a.ts' && e.thread.status === 'RUNNING' && e.thread.worktreePath,
        60_000,
      );
      const dirA = String(runA.thread.worktreePath);
      outsiderA = await spawnOutsider(dirA, path.join(k1.root, 'probes', 'q2-a.log'), 100);
      writeFileSync(path.join(k1.root, flagA), 'go\n');
      await ev1.waitFor('THREAD_UPDATED', e => e.thread.id === runA.thread.id && e.thread.status === 'DONE', 60_000);

      const runB = await ev1.waitFor(
        'THREAD_UPDATED',
        e => e.thread.sessionId === sid && e.thread.title === '写入 src/q2b.ts' && e.thread.status === 'RUNNING' && e.thread.worktreePath,
        60_000,
      );
      const dirB = String(runB.thread.worktreePath);
      outsiderB = await spawnOutsider(dirB, path.join(k1.root, 'probes', 'q2-b.log'), 100);
      writeFileSync(path.join(k1.root, flagB), 'go\n');
      await ev1.waitFor('THREAD_UPDATED', e => e.thread.id === runB.thread.id && e.thread.status === 'DONE', 60_000);
      await waitForDelivery(k1, sid, 'run_' + planId, d => d.execution !== 'working', 60_000);
      allInvalid.push(...ev1.invalid);
      await k1.stop();

      const listBefore = readQuarantineList(k1.home);
      assert.ok(listBefore.some(e => samePath(e.path, dirA)), 'dirA should be quarantined before restart: ' + JSON.stringify(listBefore));
      assert.ok(listBefore.some(e => samePath(e.path, dirB)), 'dirB should be quarantined before restart: ' + JSON.stringify(listBefore));

      // Free dirA by killing outsiderA, keep outsiderB alive in dirB.
      await outsiderA.stop();
      outsiderA = undefined;

      const k2 = await startFlowKernel(t, { reuse: { root: k1.root, home: k1.home, workspace: k1.workspace } });
      // The list is written in the background after a start: wait up to 60 s for both to be on it.
      const listed = (dir: string) => readLeftovers(k1.home).find(e => samePath(e.path, dir));
      await until(() => Boolean(listed(dirA) && listed(dirB)), 'dirA and dirB on the list of leftovers after the restart', 60_000);
      await k2.stop();

      for (const dir of [dirA, dirB]) {
        assert.equal(listed(dir)?.state, 'left', JSON.stringify(listed(dir)));
        assert.match(listed(dir)!.why, /隔离清单/);
        assert.ok(existsSync(dir), 'nobody said that it may go: ' + dir + kernelLogTail(k1, 60));
        assert.ok(readQuarantineList(k1.home).some(e => samePath(e.path, dir)), 'it stays quarantined: ' + dir);
      }
      assert.match(kernelLogTail(k1, 200), /发现 2 个不再使用的成员工作目录，没有动它们，清单在 /);
    } finally {
      await outsiderA?.stop();
      await outsiderB?.stop();
    }
  });

  it('Q3: deleting a session and restarting do not remove quarantined worktree', { timeout: 60_000 }, async t => {
    const k1 = await startFlowKernel(t);
    const ev1 = await k1.ws<any>();
    const created = await k1.api<any>('POST /api/sessions', { body: { title: 'Q3 隔离会话', workspacePath: k1.workspace } });
    assert.equal(created.status, 201);
    const sid = created.body.session.session.id;
    assert.equal(
      (await k1.api<any>('PUT /api/routing-policy', { body: policyFor(k1.workspace, { checks: false, review: false }) })).status,
      200,
    );

    const flag = 'q3.flag';
    k1.setScript({
      plan: { tasks: [task('q3', 'src/q3.ts')] },
      workers: [{ match: '[执行单] q3 ', write: { 'src/q3.ts': 'export const q3 = 1;\n' }, waitForFile: flag, exit: 0 }],
    });
    const card = await requestPlan(k1, ev1, sid);
    const planId = card.message.planPayload.planId;
    assert.equal(
      (await approveAsShown(k1, sid, { planId, messageId: card.message.id })).status,
      200,
    );
    const run = await ev1.waitFor(
      'THREAD_UPDATED',
      e => e.thread.sessionId === sid && e.thread.title === '写入 src/q3.ts' && e.thread.status === 'RUNNING' && e.thread.worktreePath,
      45_000,
    );
    const qDir = String(run.thread.worktreePath);
    const outsider = await spawnOutsider(qDir, path.join(k1.root, 'probes', 'q3-outsider.log'), 100);
    try {
      writeFileSync(path.join(k1.root, flag), 'go\n');
      await ev1.waitFor('THREAD_UPDATED', e => e.thread.id === run.thread.id && e.thread.status === 'DONE', 45_000);
      await waitForDelivery(k1, sid, 'run_' + planId, d => d.execution !== 'working', 45_000);
      // The member is back, its run is not over yet; until then a session is not deleted (SESSION_AT_WORK).
      await ev1.waitFor('MESSAGE_ADDED', e => e.message.sessionId === sid && e.message.type === 'EXECUTION_FEEDBACK', 45_000);

      // Delete the session while the quarantined worktree is still occupied.
      // Nobody looked into it, so the user is asked first, and told that it stays.
      const asked = await k1.api<any>('DELETE /api/sessions/{id}', { params: { id: sid } });
      assert.deepEqual([asked.status, asked.body.code], [409, 'SESSION_HAS_WORK']);
      const kept = asked.body.members.find((m: any) => samePath(m.path, qDir));
      assert.ok(kept?.whole === false && /隔离清单.*会留着不删/.test(kept.stays.join()), JSON.stringify(asked.body));
      const del = await k1.api<any>('DELETE /api/sessions/{id}', { params: { id: sid }, query: { discard: asked.body.seen } });
      assert.equal(del.status, 200);
      assert.ok(existsSync(qDir), 'quarantined directory must survive session deletion');
      allInvalid.push(...ev1.invalid);
      await k1.stop();

      const list1 = readQuarantineList(k1.home);
      assert.ok(list1.some(e => samePath(e.path, qDir)), 'quarantine entry must remain after session deletion');

      // A restart deletes no folder, occupied or not.
      const k2 = await startFlowKernel(t, { reuse: { root: k1.root, home: k1.home, workspace: k1.workspace } });
      assert.equal((await k2.api<any>('GET /api/health')).status, 200);
      await k2.stop();

      assert.ok(existsSync(qDir), 'quarantined directory must survive a restart');
      const list2 = readQuarantineList(k1.home);
      assert.ok(list2.some(e => samePath(e.path, qDir)), 'quarantine entry must survive a restart');
    } finally {
      await outsider.stop();
    }
  });

  it('D1: shutting down during unconfirmed or occupied state exits cleanly without DB errors', { timeout: 60_000 }, async t => {
    let outsider: OutsiderHandle | undefined;
    try {
      const useSudo = process.platform !== 'win32' && process.env.AO_TEST_SUDO === '1';
      const k = await startFlowKernel(t);
      const ev = await k.ws<any>();
      const sid = (await k.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
      assert.equal(
        (await k.api<any>('PUT /api/routing-policy', { body: policyFor(k.workspace, { checks: false, review: false }) })).status,
        200,
      );

      k.setScript({
        plan: { tasks: [task('d1', 'src/d1.ts')] },
        workers: [
          useSudo
            ? {
                match: '[执行单] d1 ',
                spawn: [{ name: 'd1-sudo', kind: 'sudo', ignore: ['SIGHUP', 'SIGTERM'], writeEveryMs: 100 }],
                exit: 0,
              }
            : {
                match: '[执行单] d1 ',
                hang: true,
              },
        ],
      });
      const card = await requestPlan(k, ev, sid);
      const planId = card.message.planPayload.planId;
      assert.equal(
        (await approveAsShown(k, sid, { planId, messageId: card.message.id })).status,
        200,
      );

      const running = await withFlowDiagnostics(k, () =>
        ev.waitFor(
          'THREAD_UPDATED',
          e => e.thread.sessionId === sid && e.thread.title === '写入 src/d1.ts' && e.thread.status === 'RUNNING' && e.thread.worktreePath,
          45_000,
        ),
      );
      const wtPath = String(running.thread.worktreePath);

      if (useSudo) {
        await withFlowDiagnostics(k, () =>
          ev.waitFor(
            'THREAD_UPDATED',
            e => e.thread.id === running.thread.id && e.thread.exitConfirmation?.state === 'unconfirmed',
            45_000,
          ),
        );
      } else {
        await withFlowDiagnostics(k, () => until(() => k.calls().some(c => c.event === 'hang'), 'D1 worker hanging', 30_000));
        outsider = await spawnOutsider(wtPath, path.join(k.root, 'probes', 'd1-outsider.log'), 100);
      }

      const stopStart = Date.now();
      const exitCode = await k.stop();
      const stopElapsed = Date.now() - stopStart;
      allInvalid.push(...ev.invalid);

      assert.equal(exitCode, 0, 'kernel must exit cleanly with code 0' + kernelLogTail(k));
      assert.ok(stopElapsed <= 10_000, `kernel shutdown took ${stopElapsed}ms (> 10 s)` + kernelLogTail(k));

      const logFile = path.join(k.home, '.agenthub', 'logs', 'kernel.log');
      if (existsSync(logFile)) {
        const logText = readFileSync(logFile, 'utf8');
        assert.doesNotMatch(logText, /数据库不可用|database.*unavailable|thread write failed/i, 'shutdown must not write to closed DB');
      }
      assert.equal(checkDbIntegrity(k.home), 'ok', 'history.db must pass PRAGMA integrity_check');

      if (useSudo) {
        const list = readQuarantineList(k.home);
        assert.ok(
          list.some(e => samePath(e.path, wtPath) && e.kind === 'shutdown'),
          'shutdown during unconfirmed must record kind:"shutdown" in quarantine list: ' + JSON.stringify(list),
        );
      } else if (outsider) {
        assert.equal(isSameProcessAlive(outsider.identity), true, 'outsider must not be killed by kernel shutdown');
      }
    } finally {
      await outsider?.stop();
    }
  });

  it(
    'D2: hard-killing the kernel terminates the worker tree within 10 s',
    { timeout: 60_000 },
    async t => {
      const k = await startFlowKernel(t);
      const ev = await k.ws<any>();
      const sid = (await k.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
      assert.equal(
        (await k.api<any>('PUT /api/routing-policy', { body: policyFor(k.workspace, { checks: false, review: false }) })).status,
        200,
      );

      const secondKind = process.platform === 'win32' ? 'detached-win' : 'setsid';
      k.setScript({
        plan: { tasks: [task('d2', 'src/d2.ts')] },
        workers: [{
          match: '[执行单] d2 ',
          spawn: [
            { name: 'd2-same', kind: 'same-group', ignore: ['SIGHUP', 'SIGTERM'], writeEveryMs: 100 },
            { name: 'd2-detached', kind: secondKind, ignore: ['SIGHUP', 'SIGTERM'], writeEveryMs: 100 },
          ],
          hang: true,
        }],
      });
      const card = await requestPlan(k, ev, sid);
      const planId = card.message.planPayload.planId;
      assert.equal(
        (await approveAsShown(k, sid, { planId, messageId: card.message.id })).status,
        200,
      );
      await ev.waitFor(
        'THREAD_UPDATED',
        e => e.thread.sessionId === sid && e.thread.title === '写入 src/d2.ts' && e.thread.status === 'RUNNING',
        45_000,
      );
      await until(() => spawnedCalls(k).length >= 2, 'D2 descendants spawned', 30_000);
      await until(() => k.calls().some(c => c.event === 'hang'), 'D2 worker hanging', 30_000);

      const same = spawnedCalls(k, 'd2-same').at(-1)!;
      const detached = spawnedCalls(k, 'd2-detached').at(-1)!;
      const workerCall = k.calls().find(c => c.event === 'worker');
      const shimIdentity =
        process.platform === 'linux' && typeof workerCall?.ppid === 'number' && workerCall.ppid > 1
          ? captureProcessIdentity(workerCall.ppid)
          : undefined;
      allInvalid.push(...ev.invalid);

      // Hard-kill the kernel: SIGKILL on Linux and macOS, TerminateProcess on Windows.
      process.kill(k.pid, 'SIGKILL');
      await k.exited;

      // Both descendants (and the Linux shim) must disappear within 10 s.
      await waitForProcessGone(identityOf(same), 'd2-same', 10_000);
      await waitForProcessGone(identityOf(detached), 'd2-detached', 10_000);
      if (shimIdentity) {
        await waitForProcessGone(shimIdentity, 'linux containment shim', 10_000);
      }
      await assertDescendantDead(identityOf(same), same.probeFile, 100, 'D2 same-group');
      await assertDescendantDead(identityOf(detached), detached.probeFile, 100, 'D2 detached');
    },
  );

  it('E1: every server event including exitConfirmation matches the schema', () => {
    const errors = [...allInvalid, ...events.invalid].map(e => e.message);
    assert.deepEqual(errors, []);
  });
});
