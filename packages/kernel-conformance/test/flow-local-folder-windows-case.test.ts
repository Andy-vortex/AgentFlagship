import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { renameSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { kernelLogTail, waitForDelivery } from '../src/flow.js';
import { traced } from '../src/steps.js';
import { openForWork, type Work } from './local.js';
import { bytes, click, conflictContent, deliverWhile, memberIn, told, tree, tried, undo } from './local-platform.js';

// Local folder projects on Windows (design ext-local-folder.md 4.7): names that differ only in case, which the disk
// takes for one. What is asserted is the user's folder, name for name and byte for byte.

const skipSuite = process.platform !== 'win32' ? 'Windows-only local folder cases' : false;
const state = (p: Work, receipt: unknown): string => JSON.stringify(receipt) + kernelLogTail(p.kernel);

/** The member gives a file another case, as Git does it. */
function renamedByGit(p: Work): void {
  execFileSync('git', ['mv', 'src/Readme.md', 'src/README.md'], { cwd: memberIn(p), stdio: 'pipe', windowsHide: true });
}

describe('local folder projects on Windows: names that differ only in case', { skip: skipSuite }, () => {
  it('a member\'s file whose name the user has in another case is a conflict, and the user\'s version comes back with its name', { timeout: 170_000 }, traced(async t => {
    const p = await openForWork(t, { 'src/旁边.txt': '一\n' });
    const first = tree(p.folder);
    // The user makes the file while the member works.
    const run = await deliverWhile(p, { 'src/a.txt': '成员的\n' }, async () => writeFileSync(path.join(p.folder, 'src', 'A.TXT'), '用户的\n'));
    const receipt = await waitForDelivery(p.kernel, p.sessionId, run, tried) as any;
    assert.equal(receipt.writeBack.state, 'conflict', state(p, receipt));
    assert.match(receipt.writeBack.message, /src\/a\.txt/iu);
    const mine = { ...first, 'src/A.TXT': bytes('用户的\n') };
    assert.deepEqual(tree(p.folder), mine);
    const viewed = await conflictContent(p, run, 'src/a.txt');
    assert.equal(viewed.status, 200, JSON.stringify(viewed.body));
    assert.equal((await click(p, run, 'overwrite', [{ path: 'src/a.txt', choice: 'useMember', seen: viewed.body.seen }])).status, 200);
    const done = await waitForDelivery(p.kernel, p.sessionId, run, ['MERGED']);
    const now = tree(p.folder);
    const same = Object.keys(now).filter(name => name.toLowerCase() === 'src/a.txt');
    assert.deepEqual(same.map(name => now[name]), [bytes('成员的\n')], JSON.stringify(now));
    const undone = await undo(p, run, done);
    assert.equal(undone.status, 200, JSON.stringify(undone.body));
    assert.deepEqual(tree(p.folder), mine);
  }));

  it('a name the member changed only in its case, with new content, is refused with the reason', { timeout: 170_000 }, traced(async t => {
    const p = await openForWork(t, { 'src/Readme.md': '第一版\n' });
    const mine = tree(p.folder);
    // As Git does it: the old name goes and the new one comes.
    const moved = await deliverWhile(p, { 'src/b.txt': 'b\n' }, async () => {
      renamedByGit(p);
      writeFileSync(path.join(memberIn(p), 'src', 'README.md'), '改了名也改了字\n');
    });
    const second = await waitForDelivery(p.kernel, p.sessionId, moved, tried) as any;
    assert.equal(second.writeBack.state, 'refused', state(p, second));
    assert.match(second.writeBack.message, /src\/README\.md：和“src\/Readme\.md”只差大小写/u);
    assert.deepEqual(tree(p.folder), mine);
    assert.equal((await click(p, moved, 'end')).status, 200);
  }));


  it('a name the member changed as a file manager does leaves the user one whole file under its name, and what was not taken is named', { timeout: 170_000 }, traced(async t => {
    const p = await openForWork(t, { 'src/Readme.md': '第一版\n' });
    const mine = tree(p.folder);
    const run = await deliverWhile(p, { 'src/c.txt': 'c\n' }, async () => {
      const src = path.join(memberIn(p), 'src');
      renameSync(path.join(src, 'Readme.md'), path.join(src, 'README.md'));
      writeFileSync(path.join(src, 'README.md'), '成员写的\n');
    });
    const receipt = await waitForDelivery(p.kernel, p.sessionId, run, tried) as any;
    assert.equal(receipt.reason, 'MERGED', state(p, receipt));
    const { 'src/Readme.md': file, ...rest } = tree(p.folder);
    assert.deepEqual({ ...rest, 'src/Readme.md': mine['src/Readme.md'] }, { ...mine, 'src/c.txt': bytes('c\n') });
    // The member may be sent back for it (the stub then leaves the name alone); that has to say for which file.
    if (file !== bytes('成员写的\n')) {
      assert.equal(file, mine['src/Readme.md']);
      assert.match(await told(p), /"reworkReason":"[^"]*src\/Readme\.md/iu);
    }
  }));

  it('a file whose name the member changed only in its case, and nothing else, is not lost', { timeout: 170_000 }, traced(async t => {
    const p = await openForWork(t, { 'src/Readme.md': '第一版\n' });
    const mine = tree(p.folder);
    const run = await deliverWhile(p, { 'src/b.txt': 'b\n' }, () => renamedByGit(p));
    const receipt = await waitForDelivery(p.kernel, p.sessionId, run, tried) as any;
    const now = tree(p.folder);
    const left = Object.keys(now).filter(name => name.toLowerCase() === 'src/readme.md').map(name => now[name]);
    const undone = receipt.reason === 'MERGED' ? `; undo ${(await undo(p, run, receipt)).status} leaves ${JSON.stringify(tree(p.folder))}` : '';
    assert.deepEqual(left, [mine['src/Readme.md']], `the user's file; the folder was ${JSON.stringify(now)}, the user was told: ${receipt.writeBack.message}${undone}`);
    assert.equal(receipt.writeBack.state, 'refused', state(p, receipt));
    assert.match(receipt.writeBack.message, /src\/README\.md：和“src\/Readme\.md”只差大小写/u);
    assert.deepEqual(now, mine);
  }));
});
