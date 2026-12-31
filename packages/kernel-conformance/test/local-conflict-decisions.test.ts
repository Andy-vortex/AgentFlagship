import assert from 'node:assert/strict';
import { chmodSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { waitForDelivery } from '../src/flow.js';
import { traced } from '../src/steps.js';
import { openForWork, type Work } from './local.js';
import { bytes, click, conflictContent, deliverWhile, tree, tried, undo } from './local-platform.js';

// Per-file write-back conflict decisions: mixed useMember/keepMine/non-conflict round-trip + undo,
// and all-keepMine receipt semantics.

describe('local folder projects: per-file conflict decisions', () => {
  let p: Work;
  const cleanups: Array<() => unknown> = [];
  const suiteT = { after: (fn: () => unknown) => { cleanups.push(fn); } } as any;

  before(async () => {
    p = await openForWork(suiteT, {
      'A.txt': 'A-初版\n',
      'B.txt': 'B-初版\n',
      'C.txt': 'C-初版\n',
      'K1.txt': 'K1-初版\n',
      'K2.txt': 'K2-初版\n',
    });
  });

  after(async () => {
    for (const fn of cleanups.reverse()) await fn();
  });

  it('writes A (useMember) and C (non-conflict), leaves B (keepMine) untouched, reports keptByUser, and undo restores A and C without touching B', { timeout: 300_000 }, traced(async () => {
    const mode = (bits: string) => process.platform === 'win32' ? '' : bits + ' ';
    if (process.platform !== 'win32') {
      // Pin non-default mode 0o600 on A.txt to verify overwriting a conflict file preserves the user's permission bits,
      // and explicit 0o644 on B.txt and C.txt so comparisons do not depend on the host umask.
      chmodSync(path.join(p.folder, 'A.txt'), 0o600);
      chmodSync(path.join(p.folder, 'B.txt'), 0o644);
      chmodSync(path.join(p.folder, 'C.txt'), 0o644);
    }
    const run = await deliverWhile(p, { 'A.txt': 'A-成员\n', 'B.txt': 'B-成员\n', 'C.txt': 'C-成员\n' }, async () => {
      writeFileSync(path.join(p.folder, 'A.txt'), 'A-用户\n');
      writeFileSync(path.join(p.folder, 'B.txt'), 'B-用户\n');
    });
    const conflict = await waitForDelivery(p.kernel, p.sessionId, run, tried) as any;
    assert.equal(conflict.writeBack.state, 'conflict', JSON.stringify(conflict.writeBack));

    const viewA = await conflictContent(p, run, 'A.txt');
    assert.equal(viewA.status, 200, JSON.stringify(viewA.body));

    const applied = await click(p, run, 'overwrite', [
      { path: 'A.txt', choice: 'useMember', seen: viewA.body.seen },
      { path: 'B.txt', choice: 'keepMine' },
    ]);
    assert.equal(applied.status, 200, JSON.stringify(applied.body));

    const done = await waitForDelivery(p.kernel, p.sessionId, run, ['MERGED']) as any;
    assert.equal(done.writeBack.state, 'written', JSON.stringify(done.writeBack));
    assert.deepEqual(done.writeBack.keptByUser, ['B.txt']);
    assert.equal(done.writeBack.keptByUserCount, 1);
    assert.equal(done.writeBack.conflicts, undefined);
    assert.equal(done.writeBack.canOverwrite, undefined);

    const afterWrite = tree(p.folder);
    assert.equal(afterWrite['A.txt'], mode('600') + bytes('A-成员\n'));
    assert.equal(afterWrite['B.txt'], mode('644') + bytes('B-用户\n'));
    assert.equal(afterWrite['C.txt'], mode('644') + bytes('C-成员\n'));

    const undone = await undo(p, run, done);
    assert.equal(undone.status, 200, JSON.stringify(undone.body));
    const afterUndo = tree(p.folder);
    assert.equal(afterUndo['A.txt'], mode('600') + bytes('A-用户\n'));
    assert.equal(afterUndo['B.txt'], mode('644') + bytes('B-用户\n'));
    assert.equal(afterUndo['C.txt'], mode('644') + bytes('C-初版\n'));
  }));

  it('all-keepMine with no other changes says the folder was untouched and cannot be undone', { timeout: 300_000 }, traced(async () => {
    const run = await deliverWhile(p, { 'K1.txt': 'K1-成员\n', 'K2.txt': 'K2-成员\n' }, async () => {
      writeFileSync(path.join(p.folder, 'K1.txt'), 'K1-用户\n');
      writeFileSync(path.join(p.folder, 'K2.txt'), 'K2-用户\n');
    });
    const conflict = await waitForDelivery(p.kernel, p.sessionId, run, tried) as any;
    assert.equal(conflict.writeBack.state, 'conflict', JSON.stringify(conflict.writeBack));

    const before = tree(p.folder);
    const applied = await click(p, run, 'overwrite', [
      { path: 'K1.txt', choice: 'keepMine' },
      { path: 'K2.txt', choice: 'keepMine' },
    ]);
    assert.equal(applied.status, 200, JSON.stringify(applied.body));

    const done = await waitForDelivery(p.kernel, p.sessionId, run, ['MERGED']) as any;
    assert.equal(done.writeBack.state, 'written', JSON.stringify(done.writeBack));
    assert.match(String(done.writeBack.message), /这次没有改动你的文件夹/);
    assert.deepEqual(done.writeBack.keptByUser, ['K1.txt', 'K2.txt']);
    assert.equal(done.writeBack.keptByUserCount, 2);
    assert.equal(done.writeBack.conflicts, undefined);
    assert.ok(!done.writeBack.undoAvailable, JSON.stringify(done.writeBack));
    assert.deepEqual(tree(p.folder), before);

    const undone = await undo(p, run, done);
    assert.deepEqual([undone.status, undone.body.code], [409, 'WRITEBACK_UNDO_FAILED'], JSON.stringify(undone.body));
    assert.deepEqual(tree(p.folder), before);
  }));
});
