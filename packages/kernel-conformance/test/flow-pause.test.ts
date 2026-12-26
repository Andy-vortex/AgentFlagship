import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtempSync, rmSync, statSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { describe, it } from 'node:test';
import {
  approveNextPlan, assertDescendantDead, GOAL, grantTestCommand, identityOf, kernelLogTail, onlyMembers, policyFor, requestPlan, spawnedCalls, startFlowKernel, task, until,
  waitForDelivery, waitForProcessGone, withFlowDiagnostics, WORKER, type FlowKernel,
} from '../src/flow.js';
import type { EventSocket } from '../src/kernel.js';

// Pausing a worker: what the kernel calls paused does not run, the processes it started included; what is said to it
// meanwhile is read after the resume; stopping it, or the kernel being killed, ends it like a running one. That
// something stands still is shown against a process of the test's own that goes on meanwhile, not against the clock.

const size = (file: string) => { try { return statSync(file).size; } catch { return 0; } };

/** Writes like the worker's descendants do, but nobody pauses it. */
function other(t: { after(fn: () => unknown): void }) {
  const dir = mkdtempSync(path.join(tmpdir(), 'af-pause-'));
  const file = path.join(dir, 'other');
  const child = spawn(process.execPath, ['-e', "setInterval(()=>require('fs').appendFileSync(process.argv[1],'.'),50)", file], { stdio: 'ignore', windowsHide: true });
  const gone = new Promise(resolve => child.once('exit', resolve));
  t.after(async () => { child.kill('SIGKILL'); await gone; rmSync(dir, { recursive: true, force: true }); });
  return (n: number) => {
    const from = size(file);
    return until(() => size(file) >= from + n, 'the process of the test goes on', 60_000);
  };
}

async function working(t: { after(fn: () => unknown): void }, id: string) {
  // Before the kernel: after hooks run in this order, and a failing one skips the rest.
  const goesOn = other(t);
  const k: FlowKernel = await startFlowKernel(t);
  const ev: EventSocket<any> = await k.ws<any>();
  const sid = (await k.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
  assert.equal((await k.api<any>('PUT /api/routing-policy', { body: policyFor(k.workspace, { checks: false, review: false }) })).status, 200);
  k.setScript({
    plan: { tasks: [task(id, `src/${id}.ts`)] },
    workers: [{
      spawn: [
        { name: `${id}-same`, kind: 'same-group', writeEveryMs: 50 },
        { name: `${id}-apart`, kind: process.platform === 'win32' ? 'detached-win' : 'setsid', writeEveryMs: 50 },
      ],
      hang: true,
    }],
  });
  const card = await requestPlan(k, ev, sid);
  const planId = card.message.planPayload.planId;
  const approved = await k.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sid }, body: { planId, messageId: card.message.id } });
  assert.equal(approved.status, 200);
  await until(() => spawnedCalls(k).length >= 2 && k.calls().some(c => c.event === 'hang'), 'the worker and what it started', 60_000);
  const running = await ev.waitFor('THREAD_UPDATED', e => e.thread.sessionId === sid && e.thread.status === 'RUNNING', 60_000);
  const tid: string = running.thread.id;
  const probes = [spawnedCalls(k, `${id}-same`).at(-1)!, spawnedCalls(k, `${id}-apart`).at(-1)!];
  const sizes = () => probes.map(p => size(p.probeFile));
  return {
    k, ev, sid, tid, probes, sizes,
    /** The CLI, and what the kernel started for it alone (on Windows the `cmd` of its shim). Where the kernel starts the
     *  CLI itself, the parent is the kernel, which does not end with its worker. */
    pids: [k.calls().filter(c => c.event === 'hang').at(-1)!.pid, ...[k.calls().filter(c => c.event === 'worker').at(-1)!.ppid].filter(pid => pid !== k.pid)] as number[],
    act: (action: string, input?: string) =>
      k.api<any>('POST /api/threads/{id}/intervene', { params: { id: tid }, body: { action, ...(input === undefined ? {} : { input }) } }),
    async standsStill() {
      await goesOn(3);
      const at = sizes();
      await goesOn(40);
      assert.deepEqual(sizes(), at, 'what the worker started went on' + kernelLogTail(k));
    },
  };
}

describe('pausing a worker', () => {
  it('pause stops it and what it started, resume lets them go on, abort ends a paused one', { timeout: 180_000 }, async t => {
    const w = await working(t, 'halt');
    const paused = await w.act('pause');
    assert.deepEqual([paused.status, paused.body.thread?.paused], [200, true], JSON.stringify(paused.body));
    assert.ok(Math.abs(paused.body.thread.pausedAt - Date.now()) < 120_000, 'since when');
    const member = paused.body.thread.agentId;
    const listed = (halted?: boolean) => (e: any) => e.agents.some((a: any) => a.id === member && a.status === 'RUNNING' && a.currentTaskPaused === halted);
    const told = await w.ev.waitFor('AGENTS_UPDATED', listed(true));
    await w.ev.waitFor('THREAD_UPDATED', e => e.thread.id === w.tid && e.thread.paused === true);
    await w.ev.waitFor('PTY_DATA', e => e.threadId === w.tid && e.data.includes('线程已暂停'));
    await w.standsStill();
    const stored = await w.k.api<any>('GET /api/sessions/{id}', { params: { id: w.sid } });
    assert.equal(stored.body.session.threads.find((x: any) => x.id === w.tid).paused, true, 'a page opened now sees it too');
    // Said to it now: with the process, not read.
    const said = await w.act('input', '先看测试');
    assert.deepEqual([said.status, said.body.delivery], [200, 'handed-over']);
    await w.ev.waitFor('PTY_DATA', e => e.threadId === w.tid && e.data.includes('恢复后才会读到'));
    await w.standsStill();
    const echoed = (e: any) => e.type === 'PTY_DATA' && e.threadId === w.tid && e.data.includes('stub-echo:先看测试');
    assert.ok(!w.ev.events.some(echoed), 'it was read while paused');

    const at = w.sizes();
    const resumed = await w.act('resume');
    assert.equal(resumed.status, 200);
    assert.ok(!('paused' in resumed.body.thread) && !('pausedAt' in resumed.body.thread));
    await until(() => w.ev.events.slice(w.ev.events.indexOf(told) + 1).some(e => e.type === 'AGENTS_UPDATED' && listed()(e)), 'the list of members says that it goes on');
    await until(() => w.sizes().every((n, i) => n > at[i]), 'what it started goes on', 60_000);
    await w.ev.waitFor('PTY_DATA', echoed, 60_000);

    assert.equal((await w.act('pause')).status, 200);
    const standing = w.sizes();
    const aborted = await w.act('abort');
    assert.deepEqual([aborted.status, aborted.body.thread.status], [200, 'FAILED']);
    for (const p of w.probes) await waitForProcessGone(identityOf(p), 'a paused descendant after abort', 60_000);
    await waitForProcessGone({ pid: w.pids[0] }, 'the paused worker after abort', 60_000);
    assert.deepEqual(w.sizes(), standing, 'what it started ran again before it was ended' + kernelLogTail(w.k));
    const settled = await w.ev.waitFor('THREAD_UPDATED', e => e.thread.id === w.tid && e.thread.status === 'FAILED' && !e.thread.paused, 60_000);
    assert.ok(settled);
    for (const action of ['pause', 'resume']) {
      const late = await until(async () => {
        const r = await w.act(action);
        return r.status === 409 ? r : undefined;
      }, `${action} of a member that is over`, 60_000);
      assert.equal(late.body.code, 'THREAD_NOT_RUNNING');
    }
    const odd = await w.act('freeze');
    assert.deepEqual([odd.status, odd.body.code], [400, 'INVALID_INTERVENE']);
    assert.deepEqual(w.ev.invalid.map(e => e.message), []);
  });

  // Whatever goes on beside it: another card approved, its task given back by the review and worked on anew, that new worker
  // paused and resumed, its run merged, a scheduled task posted. The pause ends with the request for this very worker only.
  it('a paused worker stays so while another card is approved, given back, merged, and a scheduled task runs', { timeout: 300_000 }, async t => {
    const goesOn = other(t);
    // The member that is paused is busy: another one has to be there for the other card.
    const k = await startFlowKernel(t, {
      scriptedClis: ['opencode'], prepare: ({ bin }) => onlyMembers(bin, [WORKER, 'opencode']),
      script: { plan: { tasks: [task('first', 'src/first.ts')] }, workers: [{ match: '[执行单] first ', write: { 'src/first.ts': 'export const first = 1;\n' } }] },
    });
    const ev: EventSocket<any> = await k.ws<any>();
    const sid = (await k.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal((await k.api<any>('PUT /api/routing-policy', { body: { ...policyFor(k.workspace), workerConcurrency: 3 } })).status, 200);
    await grantTestCommand(k, ev, sid);
    const halted = { match: '[执行单] halted ', spawn: [{ name: 'beside', kind: 'same-group' as const, writeEveryMs: 50 }], hang: true };
    k.setScript({ plan: { tasks: [task('halted', 'src/halted.ts')] }, workers: [halted] });
    const act = (id: string, action: string, input?: string) => k.api<any>('POST /api/threads/{id}/intervene', { params: { id }, body: { action, ...(input === undefined ? {} : { input }) } });
    const hangs = (n: number) => withFlowDiagnostics(k, () => until(() => k.calls().filter(c => c.event === 'hang').length >= n, `worker ${n} waits`, 90_000));
    const atWork = async (file: string, attempt = 1) => (await ev.waitFor('THREAD_UPDATED', e => e.thread.title === '写入 ' + file && e.thread.attempt >= attempt
      && e.thread.status === 'RUNNING' && e.thread.memberRun, 60_000)).thread;

    await approveNextPlan(k, ev, sid);
    await hangs(1);
    const probe = await until(() => spawnedCalls(k, 'beside').at(-1), 'what the worker started');
    await until(() => size(probe.probeFile) > 0, 'it writes');
    const own = await atWork('src/halted.ts');
    const since = (await act(own.id, 'pause')).body.thread.pausedAt;
    assert.ok(since > 0);
    await goesOn(3);
    const at = size(probe.probeFile);
    /** The same pause as at first, not another one. */
    const stands = async (after: string) => {
      const { threads } = (await k.api<any>('GET /api/sessions/{id}', { params: { id: sid } })).body.session;
      const now = threads.find((x: any) => x.id === own.id);
      assert.deepEqual([now.paused, now.pausedAt, now.memberRun], [true, since, own.memberRun], `after ${after}` + kernelLogTail(k));
      await goesOn(20);
      assert.equal(size(probe.probeFile), at, `it went on after ${after}` + kernelLogTail(k));
    };
    await stands('the pause');

    const made = await k.api<any>('POST /api/sessions', { body: { title: '另一张卡', workspacePath: k.workspace } });
    const beside: string = made.body.session.session.id;
    k.setScript({
      plan: { tasks: [task('again', 'src/again.ts', { agentId: 'opencode' })] },
      review: { verdicts: ['NEEDS_REWORK', 'PASS'] },
      workers: [halted, {
        match: '[执行单] again ',
        attempts: [{ write: { 'src/again.ts': 'export const again = 1;\n' } }, { write: { 'src/again.ts': 'export const again = 2;\n' }, hang: true, leaveAt: '收工' }],
      }],
    });
    const runId = await approveNextPlan(k, ev, beside);
    await stands('another card was approved');
    // Given back by the review: the task has a new worker, which is not paused, and can be.
    await hangs(2);
    const anew = await atWork('src/again.ts', 2);
    assert.ok(!anew.paused, JSON.stringify(anew));
    await stands('another task was given back');
    assert.equal((await act(anew.id, 'pause')).body.thread.paused, true);
    await stands('another member was paused');
    assert.ok(!('paused' in (await act(anew.id, 'resume')).body.thread));
    await stands('another member was resumed');
    assert.equal((await act(anew.id, 'input', '收工')).status, 200);
    await waitForDelivery(k, beside, runId, ['MERGED'], 120_000);
    await stands('another run was merged');
    // The receipt says so a moment before the session is free for a scheduled task.
    await until(async () => (await k.api<any>('GET /api/sessions/{id}', { params: { id: beside } })).body.session.session.planStatus === 'COMPLETED' || undefined, 'the other run is over', 60_000);

    const set = await k.api<any>('POST /api/sessions/{id}/schedules', { params: { id: beside }, body: { name: '早会', content: GOAL, spec: { kind: 'daily', time: '09:00' }, costAck: true } });
    assert.equal(set.status, 201, JSON.stringify(set.body));
    const ran = await k.api<any>('POST /api/schedules/{id}/run', { params: { id: set.body.schedule.id } });
    assert.deepEqual([ran.status, ran.body.run.status], [200, 'posted'], JSON.stringify(ran.body));
    await stands('a scheduled task ran');

    assert.ok(!('paused' in (await act(own.id, 'resume')).body.thread));
    await until(() => size(probe.probeFile) > at, 'it goes on once it is resumed', 60_000);
    assert.equal((await act(own.id, 'abort')).status, 200);
    await waitForProcessGone(identityOf(probe), 'what it started, after its end', 60_000);
    assert.deepEqual(ev.invalid.map(e => e.message), []);
  });

  // No page is there for a while, and the one that comes back asks for all that it missed.
  it('a paused worker stays so when the page goes away and comes back', { timeout: 180_000 }, async t => {
    const w = await working(t, 'page');
    const { paused, pausedAt } = (await w.act('pause')).body.thread;
    assert.equal(paused, true);
    await w.standsStill();
    const at = w.sizes();
    await w.ev.close();
    await w.standsStill();
    const back = await w.k.ws<any>();
    back.send({ type: 'SUBSCRIBE_SESSION', sessionId: w.sid, resume: true });
    const { detail } = await back.waitFor('SESSION_RESUMED');
    const told = detail.threads.find((x: any) => x.id === w.tid);
    assert.deepEqual([told.paused, told.pausedAt], [true, pausedAt], 'the same pause');
    await w.standsStill();
    assert.deepEqual(w.sizes(), at, 'it ran while the page was away or came back' + kernelLogTail(w.k));
    assert.ok(!('paused' in (await w.act('resume')).body.thread));
    await until(() => w.sizes().every((n, i) => n > at[i]), 'it goes on once it is resumed', 60_000);
    assert.equal((await w.act('abort')).status, 200);
    for (const p of w.probes) await waitForProcessGone(identityOf(p), 'what it started, after its end', 60_000);
    assert.deepEqual([...w.ev.invalid, ...back.invalid].map(e => e.message), []);
  });

  it('全部停止 ends a paused worker as it stands', { timeout: 180_000 }, async t => {
    const w = await working(t, 'all');
    assert.equal((await w.act('pause')).body.thread.paused, true);
    const standing = w.sizes();
    assert.equal((await w.k.api<any>('POST /api/sessions/{id}/stop-all', { params: { id: w.sid } })).status, 200);
    for (const p of w.probes) await waitForProcessGone(identityOf(p), 'a paused descendant after 全部停止', 60_000);
    for (const pid of w.pids) await waitForProcessGone({ pid }, 'the paused worker after 全部停止', 60_000);
    assert.deepEqual(w.sizes(), standing, 'what it started ran again before it was ended' + kernelLogTail(w.k));
  });

  it('hard-killing the kernel ends a paused worker and what it started', {
    timeout: 180_000,
    skip: process.platform === 'darwin' ? 'macOS has no subreaper or Job kill-on-close after SIGKILL' : false,
  }, async t => {
    const w = await working(t, 'killed');
    assert.equal((await w.act('pause')).body.thread.paused, true);
    process.kill(w.k.pid, 'SIGKILL');
    await w.k.exited;
    for (const p of w.probes) await waitForProcessGone(identityOf(p), 'a paused descendant after the kernel died', 30_000);
    for (const pid of w.pids) await waitForProcessGone({ pid }, 'the paused worker after the kernel died', 30_000);
    for (const p of w.probes) await assertDescendantDead(identityOf(p), p.probeFile, 50, 'after the kernel died');
  });
});
