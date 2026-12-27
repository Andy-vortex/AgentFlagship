import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { approveNextPlan, kernelLogTail, seenOn, startFlowKernel, task, until, waitForDelivery, type FlowKernel } from '../src/flow.js';
import { traced } from '../src/steps.js';
import { contents, openForWork, recoveryOf, type Work } from './local.js';

const again = (t: Parameters<typeof startFlowKernel>[0], { kernel }: Work): Promise<FlowKernel> =>
  startFlowKernel(t, { reuse: { root: kernel.root, home: kernel.home, workspace: kernel.workspace } });

describe('local folder projects: a run interrupted by a restart', () => {
  it('a run interrupted while the member works goes on when the user says so, and reaches the folder once', { timeout: 170_000 }, traced(async t => {
    const p = await openForWork(t, { '说明.txt': '第一版\n' });
    const before = contents(p.folder);
    const match = '任务标题: 写入 说明.txt';
    p.kernel.setScript({ plan: { tasks: [task('one', '说明.txt')] }, review: { verdict: 'PASS' }, workers: [{ match, hang: true, write: { '说明.txt': '写到一半\n' } }] });
    const run = await approveNextPlan(p.kernel, p.events, p.sessionId);
    await until(() => p.kernel.calls().some(c => c.event === 'hang'), 'the member to work');
    await p.kernel.stop();
    assert.deepEqual(contents(p.folder), before);

    const second = await again(t, p);
    second.setScript({ review: { verdict: 'PASS' }, workers: [{ match, write: { '说明.txt': '成员写的\n' }, lines: ['已写入'] }] });
    const works = () => second.calls().filter(c => c.event === 'worker').length;
    const [started, q] = [works(), { ...p, kernel: second }];
    const preview = await recoveryOf(q, run);
    assert.equal(preview.phase, 'INTERRUPTED');
    assert.ok(preview.actions.includes('resume'), JSON.stringify(preview));
    assert.equal(works(), started, 'nothing goes on without the user');
    assert.deepEqual(contents(p.folder), before);
    const body = { action: 'resume' as const, revision: preview.revision, expectedSha: preview.expectedSha, idempotencyKey: 'resume-' + run, ...seenOn(preview, 'resume') };
    const resume = () => second.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: p.sessionId, runId: run }, body });
    const resumed = await resume();
    assert.deepEqual([resumed.status, resumed.body], [200, { ok: true, duplicate: false }]);
    assert.deepEqual((await resume()).body, { ok: true, duplicate: true });
    // Going on is one agreement, writing into the folder another.
    const ready = await waitForDelivery(second, p.sessionId, run, d => !['ACTIVE', 'RETURNED', 'INTERRUPTED'].includes(d.reason));
    assert.equal(ready.reason, 'AWAITING_MERGE', JSON.stringify(ready) + kernelLogTail(second));
    assert.deepEqual(contents(p.folder), before);
    const result = await recoveryOf(q, run);
    assert.ok(result.actions.includes('publish'), JSON.stringify(result));
    const published = await second.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: p.sessionId, runId: run },
      body: { action: 'publish', revision: result.revision, expectedSha: result.expectedSha, idempotencyKey: 'publish-' + run, ...seenOn(result, 'publish') } });
    assert.equal(published.status, 200, JSON.stringify(published.body));
    const receipt = await waitForDelivery(second, p.sessionId, run, ['MERGED']) as any;
    assert.equal(receipt.writeBack.state, 'written');
    assert.deepEqual(contents(p.folder), { ...before, '说明.txt': '成员写的\n' });
    assert.equal(works(), started + 1);
  }));
});
