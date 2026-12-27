import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, renameSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it, type TestContext } from 'node:test';
import { kernelLogTail, waitForDelivery } from '../src/flow.js';
import { traced } from '../src/steps.js';
import { copyOf, deliver, id, importFolder, open, openForWork, type World } from './local.js';
import { bytes, click, deliverWhile, ended, memberIn, raw, told, tree, tried, undo } from './local-platform.js';

// Local folder projects on Windows (design ext-local-folder.md 4.7, 4.10): names that Windows reads in its own way.
// What is asserted is the user's folder, name for name and byte for byte.

const skipSuite = process.platform !== 'win32' ? 'Windows-only local folder cases' : false;
const state = (p: World, receipt: unknown): string => JSON.stringify(receipt) + kernelLogTail(p.kernel);

/** Writes a file with exactly this name, whatever Windows would make of it. */
function put(folder: string, rel: string, text: string): void {
  const file = raw(folder) + '\\' + rel.replaceAll('/', '\\');
  mkdirSync(path.dirname(file), { recursive: true });
  writeFileSync(file, text);
}

/** Imports one folder for every case; says for each whether it came in, what the copy holds and what was left out. */
async function imports(t: TestContext, cases: Record<string, string[]>): Promise<Record<string, unknown>> {
  const w = await open(t, {});
  const seen: Record<string, unknown> = {};
  let nr = 0;
  for (const [name, odd] of Object.entries(cases)) {
    const folder = path.join(w.kernel.root, `资料 ${++nr}`);
    mkdirSync(folder);
    put(folder, '说明.txt', '正文\n');
    for (const rel of odd) put(folder, rel, '内容 ' + rel);
    const before = tree(folder);
    for (const rel of odd) assert.equal(before[rel], bytes('内容 ' + rel), `the disk did not take the name: ${JSON.stringify(before)}`);
    const project = await importFolder({ ...w, folder });
    const { report } = (await w.kernel.api<any>('GET /api/local-projects/{id}', id(project))).body;
    const left = Object.values<any>(report?.leftOut ?? {}).flatMap(list => list.items.map((i: any) => i.path)).sort();
    const copy = project.status === 'READY' ? Object.entries(tree(path.join(copyOf(w, project), 'mirror'))).filter(([rel]) => !rel.startsWith('.git/')) : [];
    seen[name] = { status: project.status, said: project.problem?.message ?? null, copy: Object.fromEntries(copy), left };
    assert.deepEqual(tree(folder), before, 'an import changed the folder');
  }
  return seen;
}
const cameIn = (left: string[], more: Record<string, string> = {}) =>
  ({ status: 'READY', said: null, copy: { '说明.txt': bytes('正文\n'), ...more }, left: left.sort() });

describe('local folder projects on Windows: names', { skip: skipSuite }, () => {
  it('a file with a device name (aux.txt, NUL, CON, com1.log) is left out by name and does not keep the rest from coming in', { timeout: 120_000 }, async t => {
    const names = ['NUL', 'aux.txt', 'CON', 'com1.log'];
    const seen = await imports(t, Object.fromEntries(names.map(name => [name, [name]])));
    assert.deepEqual(seen, Object.fromEntries(names.map(name => [name, cameIn([name])])));
  });

  it('a name that ends in a dot or a space is left out by name, and the rest comes in', { timeout: 120_000 }, async t => {
    const seen = await imports(t, { dot: ['尾点.'], space: ['尾格 '], folder: ['目录./x.txt'] });
    assert.deepEqual(seen, { dot: cameIn(['尾点.']), space: cameIn(['尾格 ']), folder: cameIn(['目录./']) });
  });

  it('beside a name that ends in a dot, the file without the dot comes in with its own content', { timeout: 120_000 }, async t => {
    const seen = await imports(t, { pair: ['尾点.', '尾点'] });
    assert.deepEqual(seen, { pair: cameIn(['尾点.'], { '尾点': bytes('内容 尾点') }) });
  });

  it('a member\'s file with a device name or a dot at the end reaches the user as words, not as a file', { timeout: 170_000 }, traced(async t => {
    const p = await openForWork(t, { '说明.txt': '一\n' });
    const before = tree(p.folder);
    for (const name of ['aux.txt', '尾点.']) {
      const run = await deliverWhile(p, { 'src/k.txt': name + '\n' }, async () => put(memberIn(p), 'src/' + name, '成员写的\n'));
      const receipt = await waitForDelivery(p.kernel, p.sessionId, run, ended) as any;
      assert.notEqual(receipt.reason, 'MERGED', state(p, receipt));
      assert.ok((await told(p)).includes('src/' + name), 'it is not said which file: ' + state(p, receipt));
      assert.deepEqual(tree(p.folder), before);
    }
    // And the folder is not stuck with it.
    const next = await deliver(p, { '说明.txt': '二\n' });
    const receipt = await waitForDelivery(p.kernel, p.sessionId, next, ended) as any;
    assert.equal(receipt.reason, 'MERGED', state(p, receipt));
    assert.deepEqual(tree(p.folder), { ...before, '说明.txt': bytes('二\n') });
  }));

  it('two files of the user that differ only in case are both named and neither stands for the other', { timeout: 120_000 }, async t => {
    const w = await open(t, { '说明.txt': '正文\n' });
    const pair = path.join(w.folder, '一对');
    mkdirSync(pair);
    execFileSync('fsutil', ['file', 'setCaseSensitiveInfo', pair, 'enable'], { stdio: 'pipe', windowsHide: true });
    writeFileSync(path.join(pair, 'A.txt'), '大写\n');
    writeFileSync(path.join(pair, 'a.txt'), '小写\n');
    const before = tree(w.folder);
    assert.deepEqual([before['一对/A.txt'], before['一对/a.txt']], [bytes('大写\n'), bytes('小写\n')]);
    const project = await importFolder(w);
    assert.equal(project.status, 'READY', JSON.stringify(project));
    const { report } = (await w.kernel.api<any>('GET /api/local-projects/{id}', id(project))).body;
    assert.deepEqual(report.leftOut.unreadable.items, ['一对/A.txt', '一对/a.txt'].map(p => ({ path: p, reason: '与另一个文件只差大小写，未纳入' })));
    assert.deepEqual(Object.keys(tree(path.join(copyOf(w, project), 'mirror'))).filter(rel => !rel.startsWith('.git/')), ['说明.txt']);
    assert.deepEqual(tree(w.folder), before);
  });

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
    assert.equal((await click(p, run, 'overwrite')).status, 200);
    const done = await waitForDelivery(p.kernel, p.sessionId, run, ['MERGED']);
    const now = tree(p.folder);
    const same = Object.keys(now).filter(name => name.toLowerCase() === 'src/a.txt');
    assert.deepEqual(same.map(name => now[name]), [bytes('成员的\n')], JSON.stringify(now));
    const undone = await undo(p, run, done);
    assert.equal(undone.status, 200, JSON.stringify(undone.body));
    assert.deepEqual(tree(p.folder), mine);
  }));

  it('a name the member changed only in its case: refused with the reason, or the user\'s name stays and the content is written', { timeout: 170_000 }, traced(async t => {
    const p = await openForWork(t, { 'src/Readme.md': '第一版\n' });
    const mine = tree(p.folder);
    // As Git does it: the old name goes and the new one comes.
    const moved = await deliverWhile(p, { 'src/b.txt': 'b\n' }, async () => {
      execFileSync('git', ['mv', 'src/Readme.md', 'src/README.md'], { cwd: memberIn(p), stdio: 'pipe', windowsHide: true });
    });
    const second = await waitForDelivery(p.kernel, p.sessionId, moved, tried) as any;
    assert.equal(second.writeBack.state, 'refused', state(p, second));
    assert.match(second.writeBack.message, /src\/README\.md：和“src\/Readme\.md”只差大小写/u);
    assert.deepEqual(tree(p.folder), mine);
    assert.equal((await click(p, moved, 'end')).status, 200);

    // And as a file manager does it: Git keeps the name it knows, the content is the member's.
    const plain = await deliverWhile(p, { 'src/c.txt': 'c\n' }, async () => {
      const src = path.join(memberIn(p), 'src');
      renameSync(path.join(src, 'Readme.md'), path.join(src, 'README.md'));
      writeFileSync(path.join(src, 'README.md'), '成员写的\n');
    });
    const third = await waitForDelivery(p.kernel, p.sessionId, plain, tried) as any;
    assert.equal(third.reason, 'MERGED', state(p, third));
    assert.deepEqual(tree(p.folder), { ...mine, 'src/Readme.md': bytes('成员写的\n'), 'src/c.txt': bytes('c\n') });
  }));

});
