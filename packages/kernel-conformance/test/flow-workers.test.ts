import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, describe, it } from 'node:test';
import { approveAsShown, policyFor, requestPlan, startFlowKernel, task, until, WORKER, type FlowKernel, type Script } from '../src/flow.js';
import type { EventSocket } from '../src/kernel.js';

// Worker threads that need the user: terminal input and abort on a running worker, a worker that
// fails, one that exceeds the worker time limit, and stop-all during a run.

/** A process that ended but was not reaped yet (a zombie on Linux) counts as gone. */
function alive(pid: number): boolean {
  try { process.kill(pid, 0); } catch { return false; }
  if (process.platform !== 'linux') return true;
  try { return !/^\d+ \(.*\) Z/.test(readFileSync(`/proc/${pid}/stat`, 'utf8')); } catch { return false; }
}

describe('worker threads: intervene, failure, time limit, stop-all', () => {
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

  /** Plans one task, approves it and resolves with the run id and the worker thread once it is RUNNING. */
  async function startRun(id: string, worker: Script['workers']): Promise<{ runId: string; thread: any }> {
    kernel.setScript({ plan: { tasks: [task(id, `src/${id}.ts`)] }, workers: worker });
    const card = await requestPlan(kernel, events, sessionId);
    const planId = card.message.planPayload.planId;
    const approved = await approveAsShown(kernel, sessionId, { planId, messageId: card.message.id });
    assert.equal(approved.status, 200);
    const running = await events.waitFor('THREAD_UPDATED', e => e.thread.sessionId === sessionId && e.thread.status === 'RUNNING' &&
      e.thread.title === `写入 src/${id}.ts` && e.thread.agentId === WORKER, 60_000);
    return { runId: 'run_' + planId, thread: running.thread };
  }

  /** The stub's own log says it started and is waiting. */
  const hanging = (count: number) => until(() => kernel.calls().filter(c => c.event === 'hang').length >= count, 'worker stub waiting');
  const waitDelivery = (runId: string, match: (d: Record<string, unknown>) => boolean) => until(async () => {
    const view = await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId }, headers: { 'X-Delivery-View': '1' } });
    return (view.body.deliveries as Array<Record<string, unknown>>).find(d => d.runId === runId && match(d));
  }, 'delivery receipt of ' + runId, 90_000);

  /** Nobody is there any more: the kernel says so, and neither the events nor the log show the line as said. */
  async function refusesInput(threadId: string) {
    const said = '这条谁也收不到';
    const late = await kernel.api<any>('POST /api/threads/{id}/intervene', { params: { id: threadId }, body: { action: 'input', input: said } });
    assert.deepEqual([late.status, late.body.code], [409, 'THREAD_ENDED'], JSON.stringify(late.body));
    assert.match(late.body.error, /没有送到/);
    const detail = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } });
    const thread = detail.body.session.threads.find((t: { id: string }) => t.id === threadId);
    assert.ok(thread);
    assert.ok(!JSON.stringify(thread).includes(said), 'the log does not show it');
    assert.ok(!events.events.some(e => e.type === 'PTY_DATA' && e.data.includes(said)), 'nor does the terminal');
  }

  it('intervene: input reaches the running worker; PTY_INPUT too; abort stops it', { timeout: 120_000 }, async () => {
    const { runId, thread } = await startRun('steer', [{ hang: true, lines: ['等待指挥官输入'] }]);
    await hanging(1);
    await events.waitFor('PTY_DATA', e => e.threadId === thread.id && e.data.includes('等待指挥官输入'));
    const input = await kernel.api<any>('POST /api/threads/{id}/intervene', { params: { id: thread.id }, body: { action: 'input', input: '继续写' } });
    assert.equal(input.status, 200);
    assert.equal(input.body.ok, true);
    assert.equal(input.body.thread.id, thread.id);
    assert.equal(input.body.delivery, 'handed-over', 'with the process, which is not to say that it was read');
    await events.waitFor('PTY_DATA', e => e.threadId === thread.id && e.data.includes('[指挥官纠偏输入] 继续写'));
    // One number is one line, sent twice at once and once more; the echo of a line of its own shows that nothing else came.
    const memberRun = input.body.thread.memberRun;
    assert.match(memberRun, /^[0-9a-f]{32}$/);
    assert.equal(input.body.memberRun, memberRun, 'the run that has it is the one at work');
    await events.waitFor('THREAD_UPDATED', e => e.thread.id === thread.id && e.thread.memberRun === memberRun);
    const again = { params: { id: thread.id }, body: { action: 'input', input: '只说一次', inputId: 'once-1', memberRun } };
    const twice = [...await Promise.all([1, 2].map(() => kernel.api<any>('POST /api/threads/{id}/intervene', again))), await kernel.api<any>('POST /api/threads/{id}/intervene', again)];
    assert.deepEqual(twice.map(r => [r.status, r.body.delivery]), Array(3).fill([200, 'handed-over']));
    assert.deepEqual(twice.map(r => r.body.repeated ?? false).sort(), [false, true, true]);
    assert.deepEqual(twice.map(r => r.body.memberRun), Array(3).fill(memberRun));
    // For another run than the one at work, or for none, a number is not typed, and the answer names the run that is there.
    for (const other of [{ memberRun: '0'.repeat(32) }, {}]) {
      const refused = await kernel.api<any>('POST /api/threads/{id}/intervene', { params: { id: thread.id }, body: { action: 'input', input: '给上一次的', inputId: 'other-1', ...other } });
      assert.deepEqual([refused.status, refused.body.code, refused.body.memberRun], [409, 'THREAD_RUN_CHANGED', memberRun]);
    }
    await kernel.api<any>('POST /api/threads/{id}/intervene', { params: { id: thread.id }, body: { action: 'input', input: '说完了' } });
    await events.waitFor('PTY_DATA', e => e.threadId === thread.id && e.data.includes('[指挥官纠偏输入] 说完了'));
    const told = events.events.filter(e => e.type === 'PTY_DATA' && e.data.includes('[指挥官纠偏输入] 只说一次'));
    assert.equal(told.length, 1);
    assert.ok(!events.events.some(e => e.type === 'PTY_DATA' && e.data.includes('给上一次的')));
    const nothing = await kernel.api<any>('POST /api/threads/{id}/intervene', { params: { id: thread.id }, body: { action: 'input' } });
    assert.deepEqual([nothing.status, nothing.body.code], [400, 'INVALID_INTERVENE']);
    await events.waitFor('PTY_DATA', e => e.threadId === thread.id && e.data.includes('stub-echo:继续写'), 30_000);
    // Enter, as the UI terminal (xterm.js) sends it: a Windows console only ends a line on \r.
    events.send({ type: 'PTY_INPUT', threadId: thread.id, data: '从终端输入\r' });
    await events.waitFor('PTY_DATA', e => e.threadId === thread.id && e.data.includes('stub-echo:从终端输入'), 30_000);
    events.send({ type: 'PTY_RESIZE', threadId: thread.id, cols: 100, rows: 30 });
    const aborted = await kernel.api<any>('POST /api/threads/{id}/intervene', { params: { id: thread.id }, body: { action: 'abort' } });
    assert.equal(aborted.status, 200);
    assert.equal(aborted.body.thread.status, 'FAILED');
    await events.waitFor('THREAD_UPDATED', e => e.thread.id === thread.id && e.thread.status === 'FAILED');
    const pid = kernel.calls().filter(c => c.event === 'hang').at(-1)?.pid;
    assert.ok(pid);
    await until(() => !alive(pid), 'the worker process exited', 30_000);
    const receipt = await waitDelivery(runId, d => d.reason === 'TASK_ENDED');
    assert.equal(receipt.integration, 'none');
    await refusesInput(thread.id);
  });

  it('a worker that exits non-zero fails its thread and nothing is merged', { timeout: 120_000 }, async () => {
    const head = kernel.git('rev-parse', 'HEAD');
    const { runId, thread } = await startRun('broken', [{ exit: 3, lines: ['出错了：无法写入'] }]);
    await events.waitFor('PTY_DATA', e => e.threadId === thread.id && e.data.includes('出错了'));
    await events.waitFor('THREAD_UPDATED', e => e.thread.id === thread.id && e.thread.status === 'FAILED', 90_000);
    const receipt = await waitDelivery(runId, d => d.execution !== 'working');
    assert.equal(receipt.integration, 'none');
    assert.equal(kernel.git('rev-parse', 'HEAD'), head, 'nothing was merged');
    await refusesInput(thread.id);
  });

  // 30 s is the shortest limit the routing policy accepts, so this case takes about half a minute.
  it('a worker that exceeds workerTimeoutSeconds is stopped and its thread fails as timed out', { timeout: 150_000 }, async () => {
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace, { workerTimeoutSeconds: 30 }) })).status, 200);
    try {
      const before = kernel.calls().filter(c => c.event === 'hang').length;
      const beforeWorkers = kernel.calls().filter(c => c.event === 'worker').length;
      const { runId, thread } = await startRun('slow', [{ hang: true, lines: ['处理中'] }]);
      await hanging(before + 1);
      const failed = await events.waitFor('THREAD_UPDATED', e => e.thread.id === thread.id && e.thread.status === 'FAILED', 60_000);
      const final = await until(async () => {
        const detail = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } });
        const current = detail.body.session.threads.find((t: { id: string }) => t.id === thread.id);
        return current?.receipt ? current : undefined;
      }, 'receipt of the timed-out thread');
      assert.match(final.receipt.summary, /超时/, JSON.stringify(failed.thread.receipt));
      const receipt = await waitDelivery(runId, d => d.execution !== 'working');
      assert.equal(receipt.integration, 'none');
      assert.equal(kernel.calls().filter(c => c.event === 'worker').length, beforeWorkers + 1, 'timed-out worker is invoked only once');
      assert.equal(kernel.calls().filter(c => c.event === 'hang').length, before + 1, 'timed-out worker stub only hung once');
    } finally {
      assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace, { workerTimeoutSeconds: 600 }) })).status, 200);
    }
  });

  it('stop-all during a run stops the running worker and repeat clicks write nothing more', { timeout: 120_000 }, async () => {
    const before = kernel.calls().filter(c => c.event === 'hang').length;
    const { runId, thread } = await startRun('stopped', [{ hang: true, lines: ['长时间运行'] }]);
    await hanging(before + 1);
    const stopMsg = (m: any) => m?.content === '已紧急终止当前会话全部活跃执行线程。';
    const beforeStops = (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } })).body.session.messages.filter(stopMsg).length;
    const stopped = await kernel.api<any>('POST /api/sessions/{id}/stop-all', { params: { id: sessionId } });
    assert.equal(stopped.status, 200);
    assert.deepEqual(stopped.body, { ok: true });
    // The thread passes through REVIEWING on the way down; it must end FAILED.
    await events.waitFor('THREAD_UPDATED', e => e.thread.id === thread.id && e.thread.status === 'FAILED', 60_000);
    const receipt = await waitDelivery(runId, d => d.execution !== 'working');
    assert.equal(receipt.integration, 'none');
    const afterFirst = (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } })).body.session.messages.filter(stopMsg).length;
    assert.equal(afterFirst, beforeStops + 1, 'the active stop-all writes once');
    const fromRepeat = events.events.length;
    for (let i = 0; i < 2; i++) {
      const again = await kernel.api<any>('POST /api/sessions/{id}/stop-all', { params: { id: sessionId } });
      assert.equal(again.status, 200);
      assert.deepEqual(again.body, { ok: true });
    }
    const afterRepeat = (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } })).body.session.messages.filter(stopMsg).length;
    assert.equal(afterRepeat, afterFirst, 'repeat stop-all clicks write nothing more');
    const repeatAdded = events.events.slice(fromRepeat).filter(e => e.type === 'MESSAGE_ADDED' && e.message?.sessionId === sessionId);
    assert.equal(repeatAdded.length, 0, 'repeat stop-all clicks emit no MESSAGE_ADDED');
  });

  it('no event seen on the socket broke the schema', () => {
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});
