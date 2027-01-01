import assert from 'node:assert/strict';
import { existsSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { waitForDelivery, type DeliveryReceipt } from '../src/flow.js';
import { traced } from '../src/steps.js';
import { contents, deliver, openForWork, recoveryOf, type Work } from './local.js';

const tried = (d: DeliveryReceipt): boolean => !!(d as any).writeBack && !['ACTIVE', 'RETURNED'].includes(d.reason);
const undo = (p: Work, run: string, receipt: any) => p.kernel.api<any>('POST /api/sessions/{id}/deliveries/{runId}/undo',
  { params: { id: p.sessionId, runId: run }, body: { revision: receipt.revision, writeBackId: receipt.writeBack.id } });

describe('local folder projects: undo after the member\'s version was chosen', () => {
  it('keeps the user\'s version when the member\'s is chosen over it, and undo brings it back', { timeout: 170_000 }, traced(async t => {
    const p = await openForWork(t, { '说明.txt': '第一版\n' });
    const run = await deliver(p, { '说明.txt': '成员写的\n' }, async () => { writeFileSync(path.join(p.folder, '说明.txt'), '用户写的\n'); });
    await waitForDelivery(p.kernel, p.sessionId, run, tried);
    const shown = await recoveryOf(p, run);
    assert.equal(contents(p.folder)['说明.txt'], '用户写的\n');
    const viewed = await p.kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}/conflict-content',
      { params: { id: p.sessionId, runId: run }, body: { path: '说明.txt' } });
    assert.equal(viewed.status, 200, JSON.stringify(viewed.body));
    const chosen = await p.kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: p.sessionId, runId: run },
      body: {
        action: 'overwrite', revision: shown.revision, expectedSha: shown.expectedSha, idempotencyKey: 'overwrite', shown: shown.shown,
        decisions: [{ path: '说明.txt', choice: 'useMember', seen: viewed.body.seen }],
      } });
    assert.equal(chosen.status, 200, JSON.stringify(chosen.body));
    const receipt = await waitForDelivery(p.kernel, p.sessionId, run, ['MERGED']) as any;
    assert.equal(contents(p.folder)['说明.txt'], '成员写的\n');
    assert.ok(existsSync(receipt.writeBack.replaced ?? ''), 'no copy of what was written over: ' + JSON.stringify(receipt.writeBack));
    assert.deepEqual(Object.values(contents(receipt.writeBack.replaced)), ['用户写的\n'], 'the version that was written over can be found');
    const undone = await undo(p, run, receipt);
    assert.equal(undone.status, 200, JSON.stringify(undone.body));
    assert.equal(contents(p.folder)['说明.txt'], '用户写的\n');
  }));
});
