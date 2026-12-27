import assert from 'node:assert/strict';
import { existsSync, mkdirSync, readdirSync, symlinkSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { contents, copyOf, id, importFolder, open, snapshot } from './local.js';

// What does not come into the copy, and that the report says so.
describe('local folder projects: what an import leaves out', () => {
  it('names the folders an ignore rule left out, and takes nothing of them into the copy', async t => {
    const w = await open(t, {
      '说明.txt': '正文\n', 'node_modules/pkg/index.js': 'x', '子项目/node_modules/other/a.js': 'y', 'dist/包.js': 'z', '临时.tmp': 't', '.env': 'KEY=1',
    });
    const before = snapshot(w.folder);
    const project = await importFolder(w);
    assert.equal(project.status, 'READY');
    const { report } = (await w.kernel.api<any>('GET /api/local-projects/{id}', id(project))).body;
    // Three folders and one file; the file is only counted.
    assert.equal(report.ignored, 4);
    assert.deepEqual(report.ignoredFolders, { total: 3, items: ['dist/', 'node_modules/', '子项目/node_modules/'].map(p => ({ path: p })), include: 'no' });
    assert.deepEqual(report.leftOut.sensitive, { total: 1, items: [{ path: '.env' }], include: 'tick' });
    const mirror = path.join(copyOf(w, project), 'mirror');
    assert.deepEqual(readdirSync(mirror).filter(name => name !== '.git').sort(), ['说明.txt']);
    assert.deepEqual(snapshot(w.folder), before);
  });

  it('refuses a folder past the limits at the first import, says which folders are the largest, and leaves no copy', async t => {
    const w = await open(t, { 'a.txt': 'a', '大的/1.txt': '一'.repeat(400), '大的/2.txt': '二'.repeat(400), '小的/3.txt': '3', '小的/4.txt': '4' },
      { AGENTHUB_LOCAL_TEST_FILE_LIMITS: '1,4' });
    const before = snapshot(w.folder);
    const project = await importFolder(w);
    assert.deepEqual([project.status, project.hasCopy, project.ask, project.problem?.code], ['TOO_LARGE', false, null, 'LOCAL_PROJECT_TOO_LARGE']);
    const { report } = (await w.kernel.api<any>('GET /api/local-projects/{id}', id(project))).body;
    assert.deepEqual([report.tier, report.totalFiles], ['refused', 5]);
    assert.deepEqual(report.largestDirs.slice(0, 2).map((d: any) => [d.path.replace(/\/$/u, ''), d.files]), [['大的', 2], ['小的', 2]]);
    assert.ok(!existsSync(path.join(copyOf(w, project), 'mirror')), 'nothing was copied');
    assert.deepEqual(snapshot(w.folder), before);
  });

  it('does not follow a link out of the folder', async t => {
    const w = await open(t, { '说明.txt': '正文\n' });
    const outside = path.join(w.kernel.root, '外面');
    mkdirSync(outside);
    writeFileSync(path.join(outside, '别人的.txt'), '不该进来\n');
    // A junction: Windows lets everybody make one; elsewhere the type is not looked at.
    symlinkSync(outside, path.join(w.folder, '通到外面'), 'junction');
    const project = await importFolder(w);
    assert.equal(project.status, 'READY');
    const { report } = (await w.kernel.api<any>('GET /api/local-projects/{id}', id(project))).body;
    assert.deepEqual([report.totalFiles, report.leftOut.links.total, report.leftOut.links.items[0]?.path.replace(/\/$/u, '')], [1, 1, '通到外面']);
    const mirror = path.join(copyOf(w, project), 'mirror');
    assert.deepEqual(readdirSync(mirror).filter(name => name !== '.git'), ['说明.txt']);
    assert.deepEqual(contents(outside), { '别人的.txt': '不该进来\n' });
  });
});
