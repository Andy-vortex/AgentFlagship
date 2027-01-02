import assert from 'node:assert/strict';
import { mkdirSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { kernelLogTail, receiptOf, waitForDelivery } from '../src/flow.js';
import { contents, deliver, id, openForWork, recoveryOf, snapshot } from './local.js';

const OTHER = '这个位置上现在不是登记时的那个文件夹';

// A project is a folder, not a path: whatever else is put at its place is somebody else's.
describe('local folder projects: another folder at the place of the user\'s', () => {
  it('writes nothing into it until the user says that it is theirs, and undoes nothing in it', { timeout: 600_000 }, async t => {
    const p = await openForWork(t, { '说明.txt': '第一版\n' });
    const own = p.folder + '-原来的';
    const swap = (from: string, to: string) => { renameSync(p.folder, to); renameSync(from, p.folder); };
    const files = contents(p.folder);
    const run = await deliver(p, { '说明.txt': '成员写的\n' }, async () => {
      // The very same files, so that nothing but the folder itself tells them apart.
      renameSync(p.folder, own);
      for (const [rel, text] of Object.entries(files)) {
        mkdirSync(path.dirname(path.join(p.folder, rel)), { recursive: true });
        writeFileSync(path.join(p.folder, rel), text);
      }
    });
    const before = { other: snapshot(p.folder), own: snapshot(own) };
    const untouched = (what: string) => assert.deepEqual({ other: snapshot(p.folder), own: snapshot(own) }, before, what);
    await waitForDelivery(p.kernel, p.sessionId, run, ['AWAITING_MERGE', 'TARGET_CHANGED', 'MERGED']);
    untouched('the end of the run');
    const waits = await recoveryOf(p, run);
    assert.deepEqual([waits.writeBack.state, waits.writeBack.askFolder], ['failed', true], JSON.stringify(waits.writeBack) + kernelLogTail(p.kernel));
    assert.ok(waits.writeBack.message.includes(OTHER) && waits.writeBack.message.includes('没有写回'), waits.writeBack.message);

    const publish = async () => {
      const preview = await recoveryOf(p, run);
      return p.kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: p.sessionId, runId: run },
        body: { action: 'publish', revision: preview.revision, expectedSha: preview.expectedSha, idempotencyKey: 'publish' + preview.revision, shown: preview.shown } });
    };
    const refused = await publish();
    assert.deepEqual([refused.status, refused.body.code], [409, 'WRITEBACK_FAILED'], JSON.stringify(refused.body));
    untouched('the click');

    const project = (await p.kernel.api<any>('GET /api/local-projects')).body.projects[0];
    const folder = async () => (await p.kernel.api<any>('GET /api/local-projects/{id}', id(project))).body.folder;
    const recognize = (body: Record<string, unknown>) => p.kernel.api<any>('POST /api/local-projects/{id}/recognize', { ...id(project), body });
    const shown = await folder();
    assert.equal(shown.state, 'otherFolder');
    assert.ok(shown.message.includes(OTHER), shown.message);
    assert.deepEqual([(await recognize({})).body.code, (await recognize({ shown: 'made-up' })).body.code], ['SHOWN_MISSING', 'SHOWN_CHANGED']);
    assert.equal((await folder()).state, 'otherFolder');
    assert.equal((await recognize({ shown: shown.shown })).status, 200);
    assert.deepEqual(await folder(), { state: 'there', message: null });
    assert.equal((await publish()).status, 200);
    assert.equal(contents(p.folder)['说明.txt'], '成员写的\n');
    assert.deepEqual(snapshot(own), before.own, 'the folder from before');

    // The one from before is back: what was written was never in it.
    const aside = p.folder + '-另一个';
    swap(own, aside);
    const receipt = await receiptOf(p.kernel, p.sessionId, run) as any;
    const undone = await p.kernel.api<any>('POST /api/sessions/{id}/deliveries/{runId}/undo',
      { params: { id: p.sessionId, runId: run }, body: { revision: receipt.revision, writeBackId: receipt.writeBack.id } });
    assert.deepEqual([undone.status, undone.body.code], [409, 'WRITEBACK_UNDO_FAILED'], JSON.stringify(undone.body));
    assert.deepEqual(snapshot(p.folder), before.own, 'the undo');
    rmSync(aside, { recursive: true });
  });
});
