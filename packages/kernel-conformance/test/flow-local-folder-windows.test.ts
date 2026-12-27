import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { rmSync } from 'node:fs';
import path from 'node:path';
import { describe, it, type TestContext } from 'node:test';
import { kernelLogTail, waitForDelivery } from '../src/flow.js';
import { traced } from '../src/steps.js';
import { id, openForWork, recoveryOf, type Work } from './local.js';
import { bytes, click, deliverWhile, ended, memberIn, raw, tree, tried, undo } from './local-platform.js';

// Local folder projects on Windows (design ext-local-folder.md 4.7): a file that another program holds, and long
// paths. What is asserted is the user's folder, byte for byte.

const skipSuite = process.platform !== 'win32' ? 'Windows-only local folder cases' : false;

// The other program: a process of its own that opens files as it is told, one line of JSON each.
const HOLDER = `
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::InputEncoding = [Text.Encoding]::UTF8
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$held = @()
while ($null -ne ($line = [Console]::In.ReadLine())) {
  try {
    $c = $line | ConvertFrom-Json
    if ($c.path) {
      $share = $(if ($c.how -eq 'mapped') { 'ReadWrite, Delete' } else { $c.how })
      $s = New-Object IO.FileStream($c.path, [IO.FileMode]::Open, [IO.FileAccess]::Read, ([IO.FileShare]$share))
      if ($c.how -eq 'mapped') {
        $m = [IO.MemoryMappedFiles.MemoryMappedFile]::CreateFromFile($s, [NullString]::Value, 0, [IO.MemoryMappedFiles.MemoryMappedFileAccess]::Read, $null, [IO.HandleInheritability]::None, $false)
        $v = $m.CreateViewAccessor(0, 0, [IO.MemoryMappedFiles.MemoryMappedFileAccess]::Read)
        $null = $v.ReadByte(0)
        $held += $v; $held += $m
      }
      $held += $s
    } else {
      foreach ($h in $held) { $h.Dispose() }
      $held = @()
    }
    [Console]::Out.WriteLine('ok')
  } catch { [Console]::Out.WriteLine('error ' + $_.Exception.Message) }
}`;

type How = 'None' | 'Read' | 'mapped';

/** Starts the other program; the test ends it by its pid. */
function otherProgram(t: TestContext): { hold(file: string, how: How): Promise<void>; letGo(): Promise<void> } {
  const child = spawn('powershell.exe', ['-NoProfile', '-NonInteractive', '-EncodedCommand', Buffer.from(HOLDER, 'utf16le').toString('base64')],
    { windowsHide: true, stdio: ['pipe', 'pipe', 'pipe'] });
  const gone = new Promise<void>(resolve => { child.once('exit', () => resolve()); child.once('error', () => resolve()); });
  t.after(async () => { if (child.exitCode === null && child.pid) process.kill(child.pid); await gone; });
  let [out, err] = ['', ''];
  const waiting: Array<(line: string) => void> = [];
  child.stderr.setEncoding('utf8').on('data', d => { err += d; });
  child.stdout.setEncoding('utf8').on('data', d => {
    out += d;
    for (let end = out.indexOf('\n'); end >= 0; end = out.indexOf('\n')) {
      waiting.shift()?.(out.slice(0, end).trim());
      out = out.slice(end + 1);
    }
  });
  const say = async (order: object) => {
    const answer = new Promise<string>(resolve => { waiting.push(resolve); });
    child.stdin.write(JSON.stringify(order) + '\n');
    assert.equal(await Promise.race([answer, gone.then(() => 'the other program ended: ' + err)]), 'ok');
  };
  return { hold: (file, how) => say({ how, path: file }), letGo: () => say({}) };
}

const state = (p: Work, receipt: unknown): string => JSON.stringify(receipt) + kernelLogTail(p.kernel);

/** The ways to hold a file. A mapping that lets others delete does not keep a new file from taking the name. */
const HOLDERS: Array<{ how: How; what: string }> = [
  { how: 'None', what: 'opened for itself alone' },
  { how: 'Read', what: 'opened with others allowed to read' },
  { how: 'mapped', what: 'mapped into its memory' },
];

describe('local folder projects on Windows', { skip: skipSuite }, () => {
  for (const { how, what } of HOLDERS) {
    it(`a file that another program has ${what}: ${how === 'mapped' ? 'written' : 'nothing is written, the file is named, and one click later all of it is'}; undo as well`, { timeout: 170_000 }, traced(async t => {
      const p = await openForWork(t, { 'a 第一个.txt': '第一版\r\n', '报表.txt': '一月\n', '旁边.txt': '用户的\n' });
      const other = otherProgram(t);
      const report = path.join(p.folder, '报表.txt');
      const before = tree(p.folder);
      const after = { ...before, 'a 第一个.txt': bytes('成员写的\r\n'), '报表.txt': bytes('二月\n'), '新/x.txt': bytes('新的\n'), '新/': 'folder' };
      // Look at the folder only when nobody holds the file: then every byte can be read.
      const run = await deliverWhile(p, { 'a 第一个.txt': '成员写的\r\n', '报表.txt': '二月\n', '新/x.txt': '新的\n' }, () => other.hold(report, how));
      const receipt = await waitForDelivery(p.kernel, p.sessionId, run, tried) as any;
      const heldBack = (text: string, action: string) => {
        assert.ok(text.includes('“报表.txt”') && text.includes(action) && /正被其他程序打开/u.test(text) && /关掉/u.test(text), text);
        assert.ok(!text.includes('旁边.txt'), text);
      };
      if (how === 'mapped') {
        assert.equal(receipt.reason, 'MERGED', state(p, receipt));
        await other.letGo();
      } else {
        assert.notEqual(receipt.reason, 'MERGED', state(p, receipt));
        assert.deepEqual([receipt.writeBack.state, receipt.writeBack.busy], ['busy', ['报表.txt']], state(p, receipt));
        heldBack(receipt.writeBack.message, '没有写回');
        assert.deepEqual((await recoveryOf(p, run)).actions.sort(), ['end', 'publish']);
        const early = await click(p, run, 'publish');
        assert.deepEqual([early.status, early.body.code], [409, 'WRITEBACK_FILE_BUSY'], JSON.stringify(early.body));
        heldBack(early.body.error, '没有写回');
        await other.letGo();
        assert.deepEqual(tree(p.folder), before, 'nothing was written, also not the files that nobody held');
        const written = await click(p, run, 'publish');
        assert.equal(written.status, 200, JSON.stringify(written.body));
      }
      const done = await waitForDelivery(p.kernel, p.sessionId, run, ['MERGED']) as any;
      assert.deepEqual(tree(p.folder), after);

      await other.hold(report, how);
      const refused = await undo(p, run, done);
      await other.letGo();
      if (how === 'mapped') {
        assert.equal(refused.status, 200, JSON.stringify(refused.body));
      } else {
        assert.equal(refused.status, 409, JSON.stringify(refused.body));
        heldBack(refused.body.error, '没有撤销');
        assert.deepEqual(tree(p.folder), after, 'an undo that could not be done changed something');
        const now = await waitForDelivery(p.kernel, p.sessionId, run, ['MERGED']);
        const undone = await undo(p, run, now);
        assert.equal(undone.status, 200, JSON.stringify(undone.body));
      }
      assert.deepEqual(tree(p.folder), before);
    }));
  }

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
});
