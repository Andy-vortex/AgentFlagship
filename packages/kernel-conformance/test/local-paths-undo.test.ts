import assert from 'node:assert/strict';
import { existsSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { kernelLogTail, waitForDelivery, type DeliveryReceipt } from '../src/flow.js';
import { traced } from '../src/steps.js';
import { contents, deliver, openForWork, type Work } from './local.js';

const tried = (d: DeliveryReceipt): boolean => !!(d as any).writeBack && !['ACTIVE', 'RETURNED'].includes(d.reason);
/** Where the last member works. */
const memberIn = (p: Work): string => String(p.kernel.calls().filter(c => c.event === 'worker').at(-1)!.cwd);
const undo = (p: Work, run: string, receipt: any) => p.kernel.api<any>('POST /api/sessions/{id}/deliveries/{runId}/undo',
  { params: { id: p.sessionId, runId: run }, body: { revision: receipt.revision, writeBackId: receipt.writeBack.id } });

describe('local folder projects: names, ignored folders and undo', () => {
  it('writes to paths with spaces and Chinese names; ignored folders stay out both ways; undo leaves what the user changed since', { timeout: 170_000 }, traced(async t => {
    const p = await openForWork(t, { '项目 测试/旧 文件.txt': '第一版\n', 'node_modules/pkg/index.js': '用户装的\n', '.env': 'KEY=1\n' });
    const before = contents(p.folder);
    let seen: Record<string, boolean> = {};
    const deep = '项目 测试/子 目录/文件 名.txt';
    const run = await deliver(p, { [deep]: '新建的\n', '项目 测试/旧 文件.txt': '成员写的\n', 'node_modules/made/index.js': '成员装的\n' }, async () => {
      const cwd = memberIn(p);
      seen = Object.fromEntries(['项目 测试/旧 文件.txt', 'node_modules/made', 'node_modules/pkg', '.env'].map(rel => [rel, existsSync(path.join(cwd, rel))]));
    });
    // The member sees neither the user's packages nor their secrets.
    assert.deepEqual(seen, { '项目 测试/旧 文件.txt': true, 'node_modules/made': true, 'node_modules/pkg': false, '.env': false });
    const receipt = await waitForDelivery(p.kernel, p.sessionId, run, tried) as any;
    assert.equal(receipt.reason, 'MERGED', JSON.stringify(receipt) + kernelLogTail(p.kernel));
    assert.deepEqual(contents(p.folder), { ...before, [deep]: '新建的\n', '项目 测试/旧 文件.txt': '成员写的\n' });

    writeFileSync(path.join(p.folder, deep), '用户接着写的\n');
    const undone = await undo(p, run, receipt);
    assert.deepEqual([undone.status, undone.body.writeBack?.undo?.state, undone.body.writeBack?.undo?.kept], [200, 'undone', [deep]], JSON.stringify(undone.body));
    assert.match(undone.body.writeBack.undo.message, /你后来又改过，没有动：.*文件 名\.txt/u);
    assert.deepEqual(contents(p.folder), { ...before, [deep]: '用户接着写的\n' });
  }));
});
