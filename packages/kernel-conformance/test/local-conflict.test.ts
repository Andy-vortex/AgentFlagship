import assert from 'node:assert/strict';
import { readdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { waitForDelivery } from '../src/flow.js';
import { id, contents, recoveryOf, openForWork, deliver } from './local.js';

// A file that the user changed too is never written over without their word.
describe('local folder projects: conflicts', () => {
  it('never writes over a file the user changed too; the user may choose the member\'s version', { timeout: 600_000 }, async t => {
    const p = await openForWork(t, { '说明.txt': '第一版\n' });
    const run = await deliver(p, { '说明.txt': '成员写的\n' }, async () => { writeFileSync(path.join(p.folder, '说明.txt'), '用户写的\n'); });
    await waitForDelivery(p.kernel, p.sessionId, run, ['AWAITING_MERGE', 'TARGET_CHANGED', 'MERGED']);
    assert.equal(contents(p.folder)['说明.txt'], '用户写的\n');
    const shown = await recoveryOf(p, run);
    assert.deepEqual([shown.targetKind, shown.writeBack.state, shown.writeBack.conflicts], ['localFolder', 'conflict', [{ path: '说明.txt', text: '你也改了它' }]]);
    assert.ok(shown.actions.includes('publish') && shown.actions.includes('overwrite'), JSON.stringify(shown.actions));
    const click = async (action: 'publish' | 'overwrite') => {
      const preview = await recoveryOf(p, run);
      return p.kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: p.sessionId, runId: run },
        body: { action, revision: preview.revision, expectedSha: preview.expectedSha, idempotencyKey: action + preview.revision, shown: preview.shown } });
    };
    const refused = await click('publish');
    assert.deepEqual([refused.status, refused.body.code], [409, 'WRITEBACK_CONFLICT']);
    assert.equal(contents(p.folder)['说明.txt'], '用户写的\n');
    // The result waits, so the project cannot be deleted in passing.
    const project = (await p.kernel.api<any>('GET /api/local-projects')).body.projects[0];
    const deleting = await p.kernel.api<any>('DELETE /api/local-projects/{id}', id(project));
    assert.deepEqual([deleting.status, deleting.body.code], [409, 'LOCAL_PROJECT_UNMERGED']);
    assert.equal((await click('overwrite')).status, 200);
    assert.equal(contents(p.folder)['说明.txt'], '成员写的\n');
    const merged = await waitForDelivery(p.kernel, p.sessionId, run, ['MERGED']) as any;
    assert.ok(readdirSync(merged.writeBack.replaced, { recursive: true }).length > 0, 'the user\'s version was kept');
  });
});
