import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { WORKER, kernelLogTail, until, waitForDelivery } from '../src/flow.js';
import { contents, openForWork, recoveryOf } from './local.js';

// A member asked by name has no plan card, so nobody said yes to writing its result into the folder.
describe('local folder projects: a member asked by name', () => {
  it('keeps a passed result out of the folder, says where it is, and refuses to write it back', { timeout: 600_000 }, async t => {
    const p = await openForWork(t, { '别的.txt': '别的\n' });
    const before = contents(p.folder);
    p.kernel.setScript({ review: { verdict: 'PASS' }, workers: [{ write: { 'named.txt': '成员写的\n' }, lines: ['已写入'] }] });
    const api = { params: { id: p.sessionId } };
    const receipts = async (): Promise<any[]> =>
      (await p.kernel.api<any>('GET /api/sessions/{id}/recoveries', { ...api, headers: { 'X-Delivery-View': '1' } })).body.deliveries;
    const earlier = new Set((await receipts()).map(d => d.runId));
    const sent = await p.kernel.api<any>('POST /api/sessions/{id}/messages', { ...api, body: { content: `@${WORKER} 在文件夹根目录创建 named.txt，内容为一行文字。` } });
    assert.equal(sent.status, 201, JSON.stringify(sent.body));
    const run = await until(async () => (await receipts()).find(d => !earlier.has(d.runId))?.runId as string | undefined, 'the run of the member', 120_000);
    const receipt = await waitForDelivery(p.kernel, p.sessionId, run, ['PASSED_NOT_MERGED', 'INSUFFICIENT_EVIDENCE', 'AWAITING_MERGE', 'MERGED', 'REWORK', 'INTERRUPTED']) as any;
    assert.equal(receipt.reason, 'PASSED_NOT_MERGED', JSON.stringify(receipt) + kernelLogTail(p.kernel));
    assert.deepEqual([receipt.review, receipt.integration, receipt.canCheck], ['passed', 'none', false]);

    const said = await until(async () => ((await p.kernel.api<any>('GET /api/sessions/{id}', api)).body.session.messages as any[])
      .map(m => String(m.content)).find(text => text.includes(receipt.branch)), 'the message with the place of the result', 60_000);
    assert.match(said, /程序没有写回你的文件夹。成果在程序的内部副本里/u);
    assert.doesNotMatch(said, /中断|已写回/u);
    assert.equal(execFileSync('git', ['-C', p.mirror, 'show', `${receipt.branch}:named.txt`], { encoding: 'utf8' }), '成员写的\n');

    const card = await recoveryOf(p, run);
    assert.deepEqual(card.actions, ['end'], JSON.stringify(card));
    const click = (action: string) => p.kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}',
      { params: { id: p.sessionId, runId: run }, body: { action, revision: card.revision, expectedSha: card.expectedSha, idempotencyKey: `direct-${action}` } });
    const refused = await click('publish');
    assert.deepEqual([refused.status, refused.body.error], [409, card.reason], JSON.stringify(refused.body));
    assert.ok(card.reason.includes(receipt.branch), card.reason);
    assert.deepEqual(contents(p.folder), before);

    // The command of the message, pasted as it is, puts the result beside the folder.
    const get = /取回：(?:`` (.+?) ``|`([^`]+)`)/u.exec(said)!;
    const [shell, flag] = process.platform === 'win32' ? ['powershell', '-Command'] : ['sh', '-c'];
    execFileSync(shell, [flag, get[1] ?? get[2]], { cwd: p.kernel.root, stdio: 'pipe' });
    const beside = `${p.folder}-取回-${receipt.branch.split('-').at(-1)}`;
    assert.ok(existsSync(beside), said);
    assert.equal(readFileSync(path.join(beside, 'named.txt'), 'utf8').trim(), '成员写的');
    assert.deepEqual(contents(p.folder), before);

    const ended = await click('end');
    assert.ok(ended.status < 300, JSON.stringify(ended.body));
    assert.deepEqual((await p.kernel.api<any>('GET /api/sessions/{id}/recoveries', api)).body, []);
    assert.deepEqual(p.events.invalid.map(e => e.message), []);
  });
});
