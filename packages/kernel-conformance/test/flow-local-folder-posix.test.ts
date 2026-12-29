import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { lstatSync, mkdtempSync, readdirSync, realpathSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { kernelLogTail, waitForDelivery } from '../src/flow.js';
import { traced } from '../src/steps.js';
import { deliver, openForWork, type Work } from './local.js';
import { bytes, click, deliverWhile, ended, memberIn, told, tree, tried, undo } from './local-platform.js';

// Local folder projects on Linux and macOS (design ext-local-folder.md 4.7): names the disk takes for the same,
// links, and permissions. What is asserted is the user's folder, byte for byte and name for name.

// The two ways to write the same visible name: one code point, or a letter and a mark.
const COMPOSED: string = '\u00e9t\u00e9 \u304c.txt';
const DECOMPOSED: string = 'e\u0301te\u0301 \u304b\u3099.txt';
const HAN_COMPOSED: string = '中文 \u00fc.txt';
const HAN_DECOMPOSED: string = '中文 u\u0308.txt';

const skipSuite = process.platform === 'win32' ? 'POSIX-only local folder cases (skipped on Windows)' : false;

/** What the disk of the test folders takes for the same name. Found out, not assumed. */
interface Disk { ignoresCase: boolean; ignoresForm: boolean }
let disk: Disk;

/** Whether `other` finds the file that was made as `made`. Anything but "it is this file" and "it is not there" is an error. */
function finds(folder: string, made: string, other: string): boolean {
  writeFileSync(path.join(folder, made), made);
  assert.ok(readdirSync(folder).includes(made), `the disk did not keep the name ${JSON.stringify(made)}: ${JSON.stringify(readdirSync(folder))}`);
  const there = lstatSync(path.join(folder, other), { throwIfNoEntry: false });
  if (there) assert.equal(there.ino, lstatSync(path.join(folder, made)).ino, 'another file has that name');
  return !!there;
}

const state = (p: Work, receipt: unknown): string => JSON.stringify(receipt) + kernelLogTail(p.kernel);
const files = (folder: string): string[] => Object.keys(tree(folder));

describe('local folder projects on Linux and macOS', { skip: skipSuite }, () => {
  before(() => {
    const probe = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'af-disk-')));
    try {
      disk = { ignoresCase: finds(probe, 'Case.txt', 'cASE.txt'), ignoresForm: finds(probe, 'form-' + DECOMPOSED, 'form-' + COMPOSED) };
    } finally {
      rmSync(probe, { recursive: true, force: true });
    }
  });
  after(() => console.log('disk of the test folders: ' + JSON.stringify(disk)));

  it('keeps names in the form the user\'s disk has them, and writes to the same file whichever form the member uses', { timeout: 170_000 }, traced(async t => {
    const p = await openForWork(t, { ['src/' + DECOMPOSED]: '第一版\r\n', ['src/' + HAN_COMPOSED]: '中\n' });
    const before = tree(p.folder);
    assert.ok(before['src/' + DECOMPOSED] && before['src/' + HAN_COMPOSED], 'the names of the folder: ' + JSON.stringify(before));
    let seen: string[] = [];
    const run = await deliverWhile(p, { 'src/a.txt': '普通的\n' }, async () => {
      const src = path.join(memberIn(p), 'src');
      seen = readdirSync(src).filter(name => name !== 'a.txt').sort();
      // A program usually writes the composed form.
      writeFileSync(path.join(src, COMPOSED), '成员写的\r\n');
      writeFileSync(path.join(src, HAN_DECOMPOSED), '成员写的中\n');
    });
    assert.deepEqual(seen, [DECOMPOSED, HAN_COMPOSED].sort(), 'the member sees the names as the disk has them');
    const receipt = await waitForDelivery(p.kernel, p.sessionId, run, tried) as any;
    assert.equal(receipt.reason, 'MERGED', state(p, receipt));
    const mode = '644 ';
    const now = { ...before, 'src/a.txt': mode + bytes('普通的\n') };
    if (disk.ignoresForm) {
      Object.assign(now, { ['src/' + DECOMPOSED]: mode + bytes('成员写的\r\n'), ['src/' + HAN_COMPOSED]: mode + bytes('成员写的中\n') });
    } else {
      // Two names on this disk, so two files: the user's own stay as they are.
      Object.assign(now, { ['src/' + COMPOSED]: mode + bytes('成员写的\r\n'), ['src/' + HAN_DECOMPOSED]: mode + bytes('成员写的中\n') });
    }
    assert.deepEqual(tree(p.folder), now, 'the same names as before, and no second file that looks the same');
    for (const { path: rel } of receipt.writeBack.files) assert.ok(files(p.folder).includes(rel), 'the receipt names a file by another name than the disk: ' + JSON.stringify(rel));
    const undone = await undo(p, run, receipt);
    assert.equal(undone.status, 200, JSON.stringify(undone.body));
    assert.deepEqual(tree(p.folder), before);
  }));

  it('a name the member only respelled in the other form makes no second file, is not blamed on the user, and the project goes on', { timeout: 170_000 }, traced(async t => {
    const p = await openForWork(t, { ['src/' + DECOMPOSED]: '第一版\n' });
    const before = tree(p.folder);
    const run = await deliverWhile(p, { 'src/a.txt': 'a\n' }, async () => {
      const src = path.join(memberIn(p), 'src');
      // Over a third name: a disk that ignores the form may take the direct way for no change.
      renameSync(path.join(src, DECOMPOSED), path.join(src, 'between.txt'));
      renameSync(path.join(src, 'between.txt'), path.join(src, COMPOSED));
      writeFileSync(path.join(src, COMPOSED), '成员写的\n');
    });
    const receipt = await waitForDelivery(p.kernel, p.sessionId, run, ended) as any;
    const now = tree(p.folder);
    const said = JSON.stringify(receipt) + await told(p);
    assert.doesNotMatch(said, /你也(?:新建了同名的文件|改了它)/u, 'the user did nothing: ' + state(p, receipt));
    if (receipt.reason === 'MERGED') {
      const same = Object.keys(now).filter(name => name.normalize('NFC') === 'src/' + COMPOSED);
      assert.equal(same.length, 1, 'more or less than one file with that name: ' + JSON.stringify(now));
      // The member may be sent back for the file (the stub then leaves the name alone); that has to say for which.
      if (disk.ignoresForm && now[same[0]] === before['src/' + DECOMPOSED]) {
        assert.ok([...said.matchAll(/"reworkReason":"([^"]*)"/gu)].some(m => m[1].normalize('NFC').includes('src/' + COMPOSED)), state(p, receipt));
      } else assert.equal(now[same[0]], '644 ' + bytes('成员写的\n'));
      assert.equal(now['src/a.txt'], '644 ' + bytes('a\n'));
      const undone = await undo(p, run, receipt);
      assert.equal(undone.status, 200, JSON.stringify(undone.body));
    } else {
      assert.equal(disk.ignoresForm, true, 'two names on this disk, nothing stands in the way: ' + state(p, receipt));
      assert.match(said, /\u00e9t|e\u0301t/u, 'it is not said which file');
      assert.deepEqual(now, before);
      const ending = await click(p, run, 'end');
      assert.equal(ending.status, 200, JSON.stringify(ending.body));
    }
    assert.deepEqual(tree(p.folder), before);
    // The copy took no harm: the next task still gets in.
    const next = await deliver(p, { 'src/b.txt': 'b\n' });
    const later = await waitForDelivery(p.kernel, p.sessionId, next, ended) as any;
    assert.equal(later.reason, 'MERGED', state(p, later));
    assert.deepEqual(tree(p.folder), { ...before, 'src/b.txt': '644 ' + bytes('b\n') });
  }));

  it('a name the member changed only in its case, as a file manager does, leaves one whole file, and undo brings the old one back', { timeout: 170_000 }, traced(async t => {
    const p = await openForWork(t, { 'src/Readme.md': '第一版\n' });
    const before = tree(p.folder);
    const src = () => path.join(memberIn(p), 'src');
    // As a file manager does it.
    const plain = await deliverWhile(p, { 'src/a.txt': 'a\n' }, async () => {
      renameSync(path.join(src(), 'Readme.md'), path.join(src(), 'README.md'));
      writeFileSync(path.join(src(), 'README.md'), '成员写的\n');
    });
    const first = await waitForDelivery(p.kernel, p.sessionId, plain, tried) as any;
    assert.equal(first.reason, 'MERGED', state(p, first));
    const { 'src/Readme.md': original, ...others } = before;
    const own = '644 ' + bytes('成员写的\n');
    // On a disk that ignores case Git keeps the name it knows, and the member may be sent back for the file (the stub
    // then leaves the name alone); that has to say for which.
    const takenBack = disk.ignoresCase && tree(p.folder)['src/Readme.md'] === original;
    if (takenBack) assert.match(await told(p), /"reworkReason":"[^"]*src\/Readme\.md/iu);
    const name = disk.ignoresCase ? 'src/Readme.md' : 'src/README.md';
    const now = { ...others, 'src/a.txt': '644 ' + bytes('a\n'), [name]: takenBack ? original : own };
    assert.deepEqual(tree(p.folder), now);
    for (const f of first.writeBack.files) if (f.kind !== 'deleted') assert.ok(files(p.folder).includes(f.path), 'the receipt names a file the disk does not have: ' + f.path);
    const back = await undo(p, plain, first);
    assert.equal(back.status, 200, JSON.stringify(back.body));
    assert.deepEqual(tree(p.folder), before);
  }));

  it('a name the member changed only in its case with git mv: refused where the disk takes both for one, and never lost', { timeout: 170_000 }, traced(async t => {
    const p = await openForWork(t, { 'src/Readme.md': '第一版\n' });
    const before = tree(p.folder);
    const { 'src/Readme.md': original, ...others } = before;
    for (const [file, content] of [['src/a.txt', '改了名也改了字\n'], ['src/b.txt', null]] as const) {
      const run = await deliverWhile(p, { [file]: 'x\n' }, async () => {
        execFileSync('git', ['mv', 'src/Readme.md', 'src/README.md'], { cwd: memberIn(p), stdio: 'pipe' });
        if (content) writeFileSync(path.join(memberIn(p), 'src', 'README.md'), content);
      });
      const receipt = await waitForDelivery(p.kernel, p.sessionId, run, tried) as any;
      const now = tree(p.folder);
      assert.equal(Object.keys(now).filter(name => name.toLowerCase() === 'src/readme.md').length, 1,
        `the user's file; the folder is now ${JSON.stringify(now)}, the user was told: ${receipt.writeBack.message}`);
      if (disk.ignoresCase) {
        assert.equal(receipt.writeBack.state, 'refused', state(p, receipt));
        assert.match(receipt.writeBack.message, /src\/README\.md：和“src\/Readme\.md”只差大小写/u);
        assert.equal((await click(p, run, 'end')).status, 200);
      } else {
        assert.equal(receipt.reason, 'MERGED', state(p, receipt));
        assert.deepEqual(now, { ...others, 'src/README.md': content ? '644 ' + bytes(content) : original, [file]: '644 ' + bytes('x\n') });
        const undone = await undo(p, run, receipt);
        assert.equal(undone.status, 200, JSON.stringify(undone.body));
      }
      assert.deepEqual(tree(p.folder), before);
    }
  }));
});
