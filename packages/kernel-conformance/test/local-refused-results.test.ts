import assert from 'node:assert/strict';
import { mkdirSync, symlinkSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { kernelLogTail, waitForDelivery, type DeliveryReceipt } from '../src/flow.js';
import { traced } from '../src/steps.js';
import { contents, deliver, openForWork, type Work } from './local.js';

const tried = (d: DeliveryReceipt): boolean => !['ACTIVE', 'RETURNED'].includes(d.reason);
/** Where the last member works. */
const memberIn = (p: Work): string => String(p.kernel.calls().filter(c => c.event === 'worker').at(-1)!.cwd);

describe('local folder projects: results that are not written', () => {
  it('takes no link a member made, and nothing of a result with a file named like a secret, and says why', { timeout: 170_000 }, traced(async t => {
    const p = await openForWork(t, { '说明.txt': '第一版\n' });
    const before = contents(p.folder);
    const outside = path.join(p.kernel.root, '外面');
    mkdirSync(outside);
    writeFileSync(path.join(outside, '别人的.txt'), '不能动\n');
    // A junction: Windows lets everybody make one; elsewhere the type is not looked at.
    const linked = await deliver(p, { 'src/a.txt': '普通的\n' }, async () => { symlinkSync(outside, path.join(memberIn(p), 'src', '链接'), 'junction'); });
    const link = await waitForDelivery(p.kernel, p.sessionId, linked, tried) as any;
    // The attempt that left the link is refused when it is read back; the member's next one, which made none, is written.
    assert.deepEqual([link.reason, link.quality.tasks[0].attempts, link.writeBack?.files], ['MERGED', 2, [{ path: 'src/a.txt', kind: 'added' }]],
      JSON.stringify(link) + kernelLogTail(p.kernel));
    const told = JSON.stringify((await p.kernel.api<any>('GET /api/sessions/{id}', { params: { id: p.sessionId } })).body);
    assert.match(told, /src\/链接[^"]*不是工作树内的普通文件/u, 'nobody said why: ' + told.slice(-3000));
    const now = { ...before, 'src/a.txt': '普通的\n' };
    assert.deepEqual(contents(p.folder), now);
    assert.deepEqual(contents(outside), { '别人的.txt': '不能动\n' });

    // Not a name the review stops at (it never sees credentials.json): the last look, before the folder is written, does.
    const secret = await deliver(p, { 'src/b.txt': '普通的\n', 'src/my-secret-notes.txt': '笔记\n' });
    const refused = await waitForDelivery(p.kernel, p.sessionId, secret, tried) as any;
    assert.equal(refused.writeBack?.state, 'refused', JSON.stringify(refused) + kernelLogTail(p.kernel));
    assert.match(refused.writeBack.message, /src\/my-secret-notes\.txt：名字像密钥或隐私文件，不写回/u);
    assert.deepEqual(contents(p.folder), now);
  }));
});
