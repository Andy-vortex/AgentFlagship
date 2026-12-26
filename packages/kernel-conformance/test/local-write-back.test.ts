import assert from 'node:assert/strict';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { kernelLogTail, receiptOf, startFlowKernel, waitForDelivery } from '../src/flow.js';
import type { Kernel } from '../src/kernel.js';
import { contents, openForWork, deliver } from './local.js';

// A passed result goes into the user's folder, and comes out again on their click.
describe('local folder projects: write back and undo', () => {
  it('writes a passed result into the folder after the approval, and takes it back on the user\'s click', { timeout: 600_000 }, async t => {
    const p = await openForWork(t, { '说明.txt': '第一版\r\n', '别的.txt': '别的\n' });
    const before = contents(p.folder);
    const written = { '说明.txt': '成员写的\r\n', 'src/新.txt': '新建的\n' };
    const run = await deliver(p, written, async () => { writeFileSync(path.join(p.folder, '别的.txt'), '用户同期改的\n'); });
    const receipt = await waitForDelivery(p.kernel, p.sessionId, run, ['MERGED', 'AWAITING_MERGE', 'REWORK', 'INTERRUPTED']) as any;
    assert.equal(receipt.reason, 'MERGED', JSON.stringify(receipt) + kernelLogTail(p.kernel));
    const now = { ...before, ...written, '别的.txt': '用户同期改的\n' };
    assert.deepEqual(contents(p.folder), now);
    assert.deepEqual([receipt.targetKind, receipt.canCheck, receipt.writeBack.state, receipt.writeBack.undoAvailable], ['localFolder', false, 'written', true]);
    assert.deepEqual(receipt.writeBack.userChangedElsewhere, ['别的.txt']);
    assert.match(receipt.writeBack.message, /^已写回你的文件夹：改了 1 个文件、新建 1 个。/u);
    assert.equal(readFileSync(path.join(p.mirror, '说明.txt'), 'utf8'), '成员写的\r\n');

    const undo = (body: Record<string, unknown>) =>
      p.kernel.api<any>('POST /api/sessions/{id}/deliveries/{runId}/undo', { params: { id: p.sessionId, runId: run }, body });
    const stale = await undo({ revision: receipt.revision, writeBackId: 'wb-other' });
    assert.deepEqual([stale.status, stale.body.code], [409, 'WRITEBACK_UNDO_FAILED']);
    const undone = await undo({ revision: receipt.revision, writeBackId: receipt.writeBack.id });
    assert.deepEqual([undone.status, undone.body.duplicate, undone.body.writeBack?.undo?.state], [200, false, 'undone'], JSON.stringify(undone.body));
    assert.deepEqual(contents(p.folder), { ...before, '别的.txt': '用户同期改的\n' });
    assert.ok(!existsSync(path.join(p.folder, 'src')));
    // The undo may come before the end of the run is over: that end must not bring back what the run said before.
    await p.events.waitFor('SESSION_UPDATED', e => e.session?.id === p.sessionId && e.session.planStatus === 'COMPLETED', 60_000);
    const staysUndone = async (kernel: Kernel) => {
      const after = await receiptOf(kernel, p.sessionId, run) as any;
      assert.deepEqual([after.writeBack.undo?.state, after.writeBack.undoAvailable], ['undone', false], JSON.stringify(after));
      const again = await kernel.api<any>('POST /api/sessions/{id}/deliveries/{runId}/undo',
        { params: { id: p.sessionId, runId: run }, body: { revision: receipt.revision, writeBackId: receipt.writeBack.id } });
      assert.deepEqual([again.status, again.body.duplicate], [200, true], JSON.stringify(again.body));
      assert.deepEqual(contents(p.folder), { ...before, '别的.txt': '用户同期改的\n' });
    };
    await staysUndone(p.kernel);
    assert.deepEqual(p.events.invalid.map(e => e.message), []);
    await p.kernel.stop();
    await staysUndone(await startFlowKernel(t, { reuse: { root: p.kernel.root, home: p.kernel.home, workspace: p.kernel.workspace } }));
  });
});
