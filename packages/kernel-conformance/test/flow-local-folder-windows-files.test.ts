import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { chmodSync, realpathSync, rmSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { kernelLogTail, waitForDelivery } from '../src/flow.js';
import { traced } from '../src/steps.js';
import { deliver, id, openForWork, type Work } from './local.js';
import { bytes, click, conflictContent, deliverWhile, ended, memberIn, raw, tree, tried, undo } from './local-platform.js';

// Local folder projects on Windows (design ext-local-folder.md 4.7): long paths, read-only and hidden files. What is
// asserted is the user's folder, byte for byte, and the attributes of the file.

const skipSuite = process.platform !== 'win32' ? 'Windows-only local folder cases' : false;
const state = (p: Work, receipt: unknown): string => JSON.stringify(receipt) + kernelLogTail(p.kernel);

/** The letters `attrib` prints before the path. */
function attributes(file: string): string {
  return execFileSync('attrib', [realpathSync.native(file)], { encoding: 'latin1', windowsHide: true }).slice(0, 20).replaceAll(' ', '');
}

describe('local folder projects on Windows: long paths and file attributes', { skip: skipSuite }, () => {
  it('paths longer than 260 characters, deep and with spaces, are imported, changed, written and undone like any other', { timeout: 170_000 }, traced(async t => {
    const deep = '深/' + Array.from({ length: 24 }, (_, i) => `第 ${i} 层 folder`).join('/');
    const wide = '宽/' + '很长的 name '.repeat(16).trim() + '.txt';
    const gone = deep + '/要删.txt';
    const p = await openForWork(t, { '说明.txt': '短\n', [deep + '/最里 面.txt']: '最里面\r\n', [wide]: '长名字\n', [gone]: '删我\n' });
    assert.ok(path.join(p.folder, deep).length > 260);
    const before = tree(p.folder);
    const project = (await p.kernel.api<any>('GET /api/local-projects')).body.projects[0];
    const { report } = (await p.kernel.api<any>('GET /api/local-projects/{id}', id(project))).body;
    assert.deepEqual([report.totalFiles, report.leftOut.unreadable.total], [5, 0], JSON.stringify(report));
    assert.ok(report.notes.longPaths.items.some((i: any) => i.path === deep + '/最里 面.txt'), 'the report does not warn of the long path: ' + JSON.stringify(report.notes));
    const copy = tree(p.mirror);
    for (const rel of [deep + '/最里 面.txt', wide, gone]) assert.equal(copy[rel], before[rel]);
    let seen: Record<string, string> = {};
    const run = await deliverWhile(p, { '说明.txt': '成员写的\n', [deep + '/最里 面.txt']: '成员改的\r\n', [wide]: '成员改的 2\n', [deep + '/再深 一层/新的.txt']: '新的\n' }, async () => {
      seen = tree(memberIn(p));
      rmSync(raw(path.join(memberIn(p), gone)));
    });
    assert.equal(seen[gone], before[gone]);
    const receipt = await waitForDelivery(p.kernel, p.sessionId, run, ended) as any;
    assert.equal(receipt.reason, 'MERGED', state(p, receipt));
    const { [gone]: _gone, ...kept } = before;
    assert.deepEqual(tree(p.folder), {
      ...kept, '说明.txt': bytes('成员写的\n'), [deep + '/最里 面.txt']: bytes('成员改的\r\n'), [wide]: bytes('成员改的 2\n'),
      [deep + '/再深 一层/']: 'folder', [deep + '/再深 一层/新的.txt']: bytes('新的\n'),
    });
    const undone = await undo(p, run, receipt);
    assert.equal(undone.status, 200, JSON.stringify(undone.body));
    assert.deepEqual(tree(p.folder), before);
  }));

  it('a read-only file is a conflict that says so, and is written once the user takes that off', { timeout: 170_000 }, traced(async t => {
    const p = await openForWork(t, { '只读.txt': '第一版\n', '旁边.txt': '一\n' });
    const file = path.join(p.folder, '只读.txt');
    chmodSync(file, 0o444);
    const before = tree(p.folder);
    const run = await deliver(p, { '只读.txt': '成员写的\n', '旁边.txt': '二\n' });
    const receipt = await waitForDelivery(p.kernel, p.sessionId, run, tried) as any;
    assert.deepEqual([receipt.writeBack.state, receipt.writeBack.conflicts], ['conflict', [{ path: '只读.txt', text: '它是只读的，请先去掉只读', canUseMember: false }]], state(p, receipt));
    assert.match(attributes(file), /R/u);
    assert.deepEqual(tree(p.folder), before);
    // Read-only row cannot useMember.
    const viewed = await conflictContent(p, run, '只读.txt');
    assert.equal(viewed.status, 200, JSON.stringify(viewed.body));
    assert.equal(viewed.body.canUseMember, false);
    assert.equal(viewed.body.seen, null);
    assert.ok(viewed.body.seenUnavailableReason);
    const refused = await click(p, run, 'overwrite', [{ path: '只读.txt', choice: 'useMember', seen: '0'.repeat(64) }]);
    assert.deepEqual([refused.status, refused.body.code], [409, 'OVERWRITE_NOT_ALLOWED_FOR_FILE'], JSON.stringify(refused.body));
    assert.deepEqual(tree(p.folder), before);
    assert.match(attributes(file), /R/u);
    chmodSync(file, 0o666);
    const written = await click(p, run, 'publish');
    assert.equal(written.status, 200, JSON.stringify(written.body));
    const done = await waitForDelivery(p.kernel, p.sessionId, run, ['MERGED']);
    assert.deepEqual(tree(p.folder), { ...before, '只读.txt': bytes('成员写的\n'), '旁边.txt': bytes('二\n') });
    const undone = await undo(p, run, done);
    assert.equal(undone.status, 200, JSON.stringify(undone.body));
    assert.deepEqual(tree(p.folder), before);

    // Choosing keepMine on the read-only row writes the remaining non-conflict files while leaving the read-only file untouched.
    chmodSync(file, 0o444);
    const run2 = await deliver(p, { '只读.txt': '成员写的2\n', '旁边.txt': '三\n' });
    const receipt2 = await waitForDelivery(p.kernel, p.sessionId, run2, tried) as any;
    assert.deepEqual([receipt2.writeBack.state, receipt2.writeBack.conflicts],
      ['conflict', [{ path: '只读.txt', text: '它是只读的，请先去掉只读', canUseMember: false }]], state(p, receipt2));
    const kept = await click(p, run2, 'overwrite', [{ path: '只读.txt', choice: 'keepMine' }]);
    assert.equal(kept.status, 200, JSON.stringify(kept.body));
    const done2 = await waitForDelivery(p.kernel, p.sessionId, run2, ['MERGED']) as any;
    assert.equal(done2.writeBack.state, 'written', state(p, done2));
    assert.deepEqual(done2.writeBack.keptByUser, ['只读.txt']);
    assert.equal(done2.writeBack.keptByUserCount, 1);
    assert.equal(done2.writeBack.conflicts, undefined);
    assert.deepEqual(tree(p.folder), { ...before, '旁边.txt': bytes('三\n') });
    assert.match(attributes(file), /R/u);
    const undone2 = await undo(p, run2, done2);
    assert.equal(undone2.status, 200, JSON.stringify(undone2.body));
    assert.deepEqual(tree(p.folder), before);
    assert.match(attributes(file), /R/u);
  }));

  it('a hidden file is written like any other and stays hidden, also after undo', { timeout: 170_000 }, traced(async t => {
    const p = await openForWork(t, { '藏着.txt': '第一版\n' });
    const file = path.join(p.folder, '藏着.txt');
    execFileSync('attrib', ['+h', file], { stdio: 'pipe', windowsHide: true });
    const before = tree(p.folder);
    const run = await deliver(p, { '藏着.txt': '成员写的\n' });
    const receipt = await waitForDelivery(p.kernel, p.sessionId, run, tried) as any;
    assert.equal(receipt.reason, 'MERGED', state(p, receipt));
    assert.deepEqual(tree(p.folder), { ...before, '藏着.txt': bytes('成员写的\n') });
    const written = attributes(file);
    const undone = await undo(p, run, receipt);
    assert.equal(undone.status, 200, JSON.stringify(undone.body));
    assert.deepEqual(tree(p.folder), before);
    assert.deepEqual([written.includes('H'), attributes(file).includes('H')], [true, true], `hidden after the write-back, after undo; attributes: ${written}, ${attributes(file)}`);
  }));
});
