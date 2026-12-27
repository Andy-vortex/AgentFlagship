import assert from 'node:assert/strict';
import { chmodSync, mkdirSync, readdirSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { kernelLogTail, waitForDelivery } from '../src/flow.js';
import { traced } from '../src/steps.js';
import { copyOf, deliver, id, importFolder, open, openForWork, type Work } from './local.js';
import { bytes, click, deliverWhile, memberIn, tree, tried, undo } from './local-platform.js';

// Local folder projects on Linux and macOS (design ext-local-folder.md 4.7, 4.10): links and permissions. What is
// asserted is the user's folder, what lies outside of it, and the permission bits.

const skipSuite = process.platform === 'win32' ? 'POSIX-only local folder cases (skipped on Windows)' : false;
const state = (p: Work, receipt: unknown): string => JSON.stringify(receipt) + kernelLogTail(p.kernel);

describe('local folder projects on Linux and macOS: links and permissions', { skip: skipSuite }, () => {
  it('an import follows no link, whether it leads inside, outside, nowhere or in a circle, and names each', { timeout: 120_000 }, async t => {
    const w = await open(t, { '说明.txt': '正文\n', '资料/一.txt': '一\n' });
    const outside = path.join(w.kernel.root, '外面');
    mkdirSync(outside);
    writeFileSync(path.join(outside, '别人的.txt'), '不该进来\n');
    const links: Record<string, string> = {
      '里面的文件': '说明.txt', '里面的文件夹': '资料', '外面的文件': path.join(outside, '别人的.txt'), '外面的文件夹': outside,
      '悬空': '没有这个', '圈一': '圈二', '圈二': '圈一', '资料/回到上面': '..',
    };
    for (const [name, to] of Object.entries(links)) symlinkSync(to, path.join(w.folder, name));
    const [before, theirs] = [tree(w.folder), tree(outside)];
    const project = await importFolder(w);
    assert.equal(project.status, 'READY', JSON.stringify(project));
    const { report } = (await w.kernel.api<any>('GET /api/local-projects/{id}', id(project))).body;
    assert.deepEqual([report.totalFiles, report.leftOut.links.total, report.leftOut.links.items.map((i: any) => i.path).sort()],
      [2, Object.keys(links).length, Object.keys(links).sort()]);
    const copy = Object.entries(tree(path.join(copyOf(w, project), 'mirror'))).filter(([rel]) => !rel.startsWith('.git/'));
    assert.deepEqual(copy.map(([rel, what]) => [rel, what.replace(/^\d+ /u, '')]),
      [['说明.txt', bytes('正文\n')], ['资料/', 'folder'], ['资料/一.txt', bytes('一\n')]]);
    assert.deepEqual([tree(w.folder), tree(outside)], [before, theirs]);
  });

  it('writes through no link of the user, neither for the file nor for its folder, and nothing outside the folder', { timeout: 170_000 }, traced(async t => {
    const p = await openForWork(t, { '说明.txt': '第一版\n', '资料/一.txt': '一\n' });
    const outside = path.join(p.kernel.root, '外面');
    mkdirSync(outside);
    writeFileSync(path.join(outside, '说明.txt'), '第一版\n');
    // Left out at the import, so the member does not know that the name is taken.
    symlinkSync(outside, path.join(p.folder, '通到外面'));
    const theirs = tree(outside);
    const refused = async (what: string, files: Record<string, string>, meanwhile: () => Promise<void>, named: string) => {
      const run = await deliverWhile(p, files, meanwhile);
      const receipt = await waitForDelivery(p.kernel, p.sessionId, run, tried) as any;
      const text = String(receipt.writeBack.message);
      assert.deepEqual([what, receipt.writeBack.state, tree(outside)], [what, 'refused', theirs], state(p, receipt));
      assert.ok(text.includes(named) && text.includes('链接'), `${what}: ${text}`);
      return run;
    };
    let now: Record<string, string> = {};
    const after = async (run: string, what: string) => {
      assert.deepEqual(tree(p.folder), now, what);
      assert.equal((await click(p, run, 'end')).status, 200);
      assert.deepEqual([tree(p.folder), tree(outside)], [now, theirs], what);
    };

    now = tree(p.folder);
    await after(await refused('a folder that is a link', { '通到外面/新.txt': '成员写的\n' }, async () => {}, '通到外面/新.txt'), 'a folder that is a link');

    // The same bytes are behind the link, so only a look at the link itself can tell.
    await after(await refused('a file that gave way to a link', { '说明.txt': '成员写的\n' }, async () => {
      rmSync(path.join(p.folder, '说明.txt'));
      symlinkSync(path.join(outside, '说明.txt'), path.join(p.folder, '说明.txt'));
      now = tree(p.folder);
    }, '说明.txt'), 'a file that gave way to a link');

    await after(await refused('a link to nothing', { '悬空.txt': '成员写的\n' }, async () => {
      symlinkSync(path.join(outside, '还没有.txt'), path.join(p.folder, '悬空.txt'));
      now = tree(p.folder);
    }, '悬空.txt'), 'a link to nothing');
  }));

  it('keeps the permission bits of what it writes, sets the executable one as the member did, and undo brings both back', { timeout: 170_000 }, traced(async t => {
    assert.notEqual(process.getuid!(), 0, 'root may read everything: this case needs an ordinary account');
    const p = await openForWork(t, { '运行.sh': '#!/bin/sh\necho 1\n', '自己的.txt': '一\n', '变成程序.sh': '#!/bin/sh\necho 2\n' });
    chmodSync(path.join(p.folder, '运行.sh'), 0o755);
    chmodSync(path.join(p.folder, '自己的.txt'), 0o600);
    chmodSync(path.join(p.folder, '变成程序.sh'), 0o644);
    writeFileSync(path.join(p.folder, '读不了.txt'), '秘密\n');
    chmodSync(path.join(p.folder, '读不了.txt'), 0);
    const look = () => {
      chmodSync(path.join(p.folder, '读不了.txt'), 0o400);
      try { return tree(p.folder); } finally { chmodSync(path.join(p.folder, '读不了.txt'), 0); }
    };
    const before = look();
    let seen: string[] = [];
    const run = await deliverWhile(p, { '运行.sh': '#!/bin/sh\necho 成员\n', '自己的.txt': '二\n', '新程序.sh': '#!/bin/sh\necho 3\n', '变成程序.sh': '#!/bin/sh\necho 2\n' }, async () => {
      const cwd = memberIn(p);
      seen = readdirSync(cwd);
      chmodSync(path.join(cwd, '新程序.sh'), 0o755);
      chmodSync(path.join(cwd, '变成程序.sh'), 0o755);
    });
    assert.ok(!seen.includes('读不了.txt'), 'the member got a file the user cannot read');
    const receipt = await waitForDelivery(p.kernel, p.sessionId, run, tried) as any;
    assert.equal(receipt.reason, 'MERGED', state(p, receipt));
    assert.deepEqual(look(), {
      ...before, '运行.sh': '755 ' + bytes('#!/bin/sh\necho 成员\n'), '自己的.txt': '600 ' + bytes('二\n'),
      '新程序.sh': '755 ' + bytes('#!/bin/sh\necho 3\n'), '变成程序.sh': '755 ' + bytes('#!/bin/sh\necho 2\n'),
    });
    const project = (await p.kernel.api<any>('GET /api/local-projects')).body.projects[0];
    const undone = await undo(p, run, receipt);
    assert.equal(undone.status, 200, JSON.stringify(undone.body));
    assert.deepEqual(look(), before);
    // The report of a scan with that file in the folder says which it is and why.
    p.events.clear();
    assert.equal((await p.kernel.api<any>('POST /api/local-projects/{id}/refresh', id(project))).status, 202);
    await p.events.waitFor('LOCAL_PROJECT_UPDATED', e => e.id === project.id && e.project?.progress === null, 60_000);
    const { report } = (await p.kernel.api<any>('GET /api/local-projects/{id}', id(project))).body;
    assert.deepEqual(report.leftOut.unreadable.items, [{ path: '读不了.txt', reason: '没有读取权限' }]);
    assert.deepEqual(look(), before);
  }));

  it('a program that only its owner may run is written and undone with just those permissions', { timeout: 170_000 }, traced(async t => {
    const p = await openForWork(t, { '私人.sh': '#!/bin/sh\necho 1\n', '同组.sh': '#!/bin/sh\necho 2\n' });
    chmodSync(path.join(p.folder, '私人.sh'), 0o700);
    chmodSync(path.join(p.folder, '同组.sh'), 0o750);
    const before = tree(p.folder);
    const run = await deliver(p, { '私人.sh': '#!/bin/sh\necho 成员\n', '同组.sh': '#!/bin/sh\necho 成员 2\n' });
    const receipt = await waitForDelivery(p.kernel, p.sessionId, run, tried) as any;
    assert.equal(receipt.reason, 'MERGED', state(p, receipt));
    const written = tree(p.folder);
    const undone = await undo(p, run, receipt);
    assert.equal(undone.status, 200, JSON.stringify(undone.body));
    assert.deepEqual([written, tree(p.folder)], [
      { ...before, '私人.sh': '700 ' + bytes('#!/bin/sh\necho 成员\n'), '同组.sh': '750 ' + bytes('#!/bin/sh\necho 成员 2\n') }, before,
    ], 'after the write-back, after undo');
  }));
});
