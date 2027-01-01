import assert from 'node:assert/strict';
import { rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { waitForDelivery } from '../src/flow.js';
import { traced } from '../src/steps.js';
import { openForWork, recoveryOf } from './local.js';
import { click, conflictContent, deliverWhile, tree, tried } from './local-platform.js';

// All five OVERWRITE_* refusal codes leave disk bytes and the conflict list untouched.

describe('local folder projects: overwrite decision refusals', () => {
  it('refuses all five OVERWRITE_* error codes without changing disk bytes or the conflict list', { timeout: 300_000 }, traced(async t => {
    const p = await openForWork(t, { 'R1.txt': 'R1-初版\n', 'R2.txt': 'R2-初版\n', 'sub/R3.txt': 'R3-初版\n' });
    const run = await deliverWhile(p, { 'R1.txt': 'R1-成员\n', 'R2.txt': 'R2-成员\n', 'sub/R3.txt': 'R3-成员\n' }, async () => {
      writeFileSync(path.join(p.folder, 'R1.txt'), 'R1-用户\n');
      writeFileSync(path.join(p.folder, 'R2.txt'), 'R2-用户\n');
      // Replace directory `sub` with a regular file -> ParentIsFile -> canUseMember: false on every OS.
      rmSync(path.join(p.folder, 'sub'), { recursive: true, force: true });
      writeFileSync(path.join(p.folder, 'sub'), '我现在是文件\n');
    });
    const conflict = await waitForDelivery(p.kernel, p.sessionId, run, tried) as any;
    assert.equal(conflict.writeBack.state, 'conflict', JSON.stringify(conflict.writeBack));

    const initialRecovery = await recoveryOf(p, run);
    const initialConflicts = initialRecovery.writeBack.conflicts;
    const cRow = initialConflicts.find((r: any) => r.path === 'sub/R3.txt');
    assert.ok(cRow && cRow.canUseMember === false, JSON.stringify(initialConflicts));

    const beforeTree = tree(p.folder);
    const checkUnchanged = async (expectedTree: Record<string, string>) => {
      assert.deepEqual(tree(p.folder), expectedTree);
      const now = await recoveryOf(p, run);
      assert.deepEqual(now.writeBack.conflicts, initialConflicts);
    };

    // 1. OVERWRITE_SELECTION_REQUIRED (409): no `decisions` field.
    const r1 = await click(p, run, 'overwrite');
    assert.deepEqual([r1.status, r1.body.code], [409, 'OVERWRITE_SELECTION_REQUIRED'], JSON.stringify(r1.body));
    await checkUnchanged(beforeTree);

    // 2. OVERWRITE_SELECTION_INVALID (400): `keepMine` carrying `seen`.
    const r2 = await click(p, run, 'overwrite', [
      { path: 'R1.txt', choice: 'keepMine', seen: '0'.repeat(64) },
    ]);
    assert.deepEqual([r2.status, r2.body.code], [400, 'OVERWRITE_SELECTION_INVALID'], JSON.stringify(r2.body));
    await checkUnchanged(beforeTree);

    // 3. OVERWRITE_SELECTION_MISMATCH (409): missing `R2.txt`.
    const r3 = await click(p, run, 'overwrite', [
      { path: 'R1.txt', choice: 'keepMine' },
      { path: 'sub/R3.txt', choice: 'keepMine' },
    ]);
    assert.deepEqual([r3.status, r3.body.code], [409, 'OVERWRITE_SELECTION_MISMATCH'], JSON.stringify(r3.body));
    await checkUnchanged(beforeTree);

    // 4. OVERWRITE_NOT_ALLOWED_FOR_FILE (409): `useMember` on `sub/R3.txt` (canUseMember: false).
    const r4 = await click(p, run, 'overwrite', [
      { path: 'R1.txt', choice: 'keepMine' },
      { path: 'R2.txt', choice: 'keepMine' },
      { path: 'sub/R3.txt', choice: 'useMember', seen: '0'.repeat(64) },
    ]);
    assert.deepEqual([r4.status, r4.body.code], [409, 'OVERWRITE_NOT_ALLOWED_FOR_FILE'], JSON.stringify(r4.body));
    await checkUnchanged(beforeTree);

    // 5. OVERWRITE_SEEN_STALE (409): user modifies `R1.txt` after viewing it.
    const viewR1 = await conflictContent(p, run, 'R1.txt');
    assert.equal(viewR1.status, 200, JSON.stringify(viewR1.body));
    writeFileSync(path.join(p.folder, 'R1.txt'), 'R1-用户又改了\n');
    const afterUserEdit = tree(p.folder);
    const r5 = await click(p, run, 'overwrite', [
      { path: 'R1.txt', choice: 'useMember', seen: viewR1.body.seen },
      { path: 'R2.txt', choice: 'keepMine' },
      { path: 'sub/R3.txt', choice: 'keepMine' },
    ]);
    assert.deepEqual([r5.status, r5.body.code], [409, 'OVERWRITE_SEEN_STALE'], JSON.stringify(r5.body));
    await checkUnchanged(afterUserEdit);

    assert.equal((await click(p, run, 'end')).status, 200);
  }));
});
