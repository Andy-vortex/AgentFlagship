import assert from 'node:assert/strict';
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { kernelLogTail, startFlowKernel, waitForDelivery } from '../src/flow.js';
import { contents, openForWork, deliver } from './local.js';

// The next start finishes what the last kernel left in the middle.
describe('local folder projects: a kernel killed while it writes', () => {
  it('finishes a write-back that was killed in the middle at the next start', { timeout: 900_000 }, async t => {
    const p = await openForWork(t, { '说明.txt': '第一版\n' });
    const many = Object.fromEntries(Array.from({ length: 150 }, (_, i) => [`src/f${i}.txt`, `第 ${i} 个\n`]));
    const run = await deliver(p, { '说明.txt': '成员写的\n', ...many });
    const there = () => existsSync(path.join(p.folder, 'src')) ? readdirSync(path.join(p.folder, 'src')).filter(f => /^f\d+\.txt$/u.test(f)).length : 0;
    const journals = path.join(p.mirror, '..', 'journal');
    const open = () => existsSync(journals) && readdirSync(journals).length > 0;
    // No pause between the looks: the kernel is killed while it writes.
    const deadline = Date.now() + 300_000;
    while (!(open() && there() > 0)) {
      if (Date.now() > deadline) throw new Error('nothing was written' + kernelLogTail(p.kernel));
      await new Promise(resolve => setImmediate(resolve));
    }
    process.kill(p.kernel.pid, 'SIGKILL');
    await p.kernel.exited;
    const half = there();
    assert.ok(half < 150 && open(), `killed too late: ${half} files`);

    const second = await startFlowKernel(t, { reuse: { root: p.kernel.root, home: p.kernel.home, workspace: p.kernel.workspace } });
    const receipt = await waitForDelivery(second, p.sessionId, run, ['MERGED']) as any;
    assert.deepEqual(contents(p.folder), { 'package.json': contents(p.folder)['package.json'], '说明.txt': '成员写的\n', ...many });
    assert.deepEqual([receipt.writeBack.state, receipt.writeBack.completedAfterRestart, open()], ['written', true, false]);
    assert.match(receipt.writeBack.message, /上次写回被中断/u);
    assert.equal(readFileSync(path.join(p.mirror, 'src', 'f149.txt'), 'utf8'), '第 149 个\n');
    const undone = await second.api<any>('POST /api/sessions/{id}/deliveries/{runId}/undo', { params: { id: p.sessionId, runId: run },
      body: { revision: receipt.revision, writeBackId: receipt.writeBack.id } });
    assert.equal(undone.status, 200, JSON.stringify(undone.body));
    assert.deepEqual([contents(p.folder)['说明.txt'], there()], ['第一版\n', 0]);
  });
});
