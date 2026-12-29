import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it, type TestContext } from 'node:test';
import { kernelLogTail, waitForDelivery } from '../src/flow.js';
import { traced } from '../src/steps.js';
import { copyOf, deliver, id, importFolder, open, openForWork, type World } from './local.js';
import { bytes, deliverWhile, ended, memberIn, raw, told, tree } from './local-platform.js';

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
    const copy = project.status === 'READY' ? tree(path.join(copyOf(w, project), 'mirror')) : {};
    seen[name] = { status: project.status, said: project.problem?.message ?? null, copy, left };
    assert.deepEqual(tree(folder), before, 'an import changed the folder');
  }
  return seen;
}
const cameIn = (left: string[], more: Record<string, string> = {}) =>
  ({ status: 'READY', said: null, copy: { '说明.txt': bytes('正文\n'), ...more }, left: left.sort() });

/** Makes Windows tell names in this folder apart by case. fsutil can be refused that and still exit with 0. */
function tellCaseApart(folder: string): void {
  const asked = spawnSync('fsutil', ['file', 'setCaseSensitiveInfo', folder, 'enable'], { encoding: 'utf8', windowsHide: true });
  writeFileSync(path.join(folder, 'Case'), '');
  const apart = !existsSync(path.join(folder, 'case'));
  rmSync(path.join(folder, 'Case'));
  const answer = `${asked.error?.message ?? ''}${asked.stdout ?? ''}${asked.stderr ?? ''}`.trim();
  assert.ok(apart, 'This is the machine, not the program under test: Windows does not let this test have a folder that tells names '
    + `apart by case on the disk of ${folder}, so two such files cannot be made. Run it with TEMP on another disk, or with the right `
    + `to do that. fsutil (exit ${asked.status}): ${answer}`);
}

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
    const send = async (name: string) => {
      const run = await deliverWhile(p, { 'src/k.txt': name + '\n' }, async () => put(memberIn(p), 'src/' + name, '成员写的\n'));
      return await waitForDelivery(p.kernel, p.sessionId, run, ended) as any;
    };
    const refused = await send('aux.txt');
    assert.notEqual(refused.reason, 'MERGED', state(p, refused));
    assert.ok((await told(p)).includes('src/aux.txt'), 'it is not said which file: ' + state(p, refused));
    assert.deepEqual(tree(p.folder), before);
    // Git does not take this one at all, so the member is told, and does its work again: this time without that file.
    const again = await send('尾点.');
    assert.equal(again.reason, 'MERGED', state(p, again));
    assert.match(await told(p), /"reworkReason":"[^"]*src\/尾点\.[^"]*请换个名字再做/u);
    assert.equal(again.quality.tasks[0].attempts, 2, state(p, again));
    Object.assign(before, { 'src/': 'folder', 'src/k.txt': bytes('尾点.\n') });
    assert.deepEqual(tree(p.folder), before);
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
    tellCaseApart(pair);
    writeFileSync(path.join(pair, 'A.txt'), '大写\n');
    writeFileSync(path.join(pair, 'a.txt'), '小写\n');
    const before = tree(w.folder);
    assert.deepEqual([before['一对/A.txt'], before['一对/a.txt']], [bytes('大写\n'), bytes('小写\n')]);
    const project = await importFolder(w);
    assert.equal(project.status, 'READY', JSON.stringify(project));
    const { report } = (await w.kernel.api<any>('GET /api/local-projects/{id}', id(project))).body;
    assert.deepEqual(report.leftOut.unreadable.items, ['一对/A.txt', '一对/a.txt'].map(p => ({ path: p, reason: '与另一个文件只差大小写，未纳入' })));
    assert.deepEqual(Object.keys(tree(path.join(copyOf(w, project), 'mirror'))), ['说明.txt']);
    assert.deepEqual(tree(w.folder), before);
  });
});
