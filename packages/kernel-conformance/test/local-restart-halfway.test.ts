import assert from 'node:assert/strict';
import { existsSync, readdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { kernelLogTail, startFlowKernel, waitForDelivery, type FlowKernel } from '../src/flow.js';
import { traced } from '../src/steps.js';
import { contents, deliver, openForWork, type Work } from './local.js';

const again = (t: Parameters<typeof startFlowKernel>[0], { kernel }: Work): Promise<FlowKernel> =>
  startFlowKernel(t, { reuse: { root: kernel.root, home: kernel.home, workspace: kernel.workspace } });

describe('local folder projects: a half-written result and a change of the user', () => {
  it('takes a half-written result back when the user changed one of its files before the next start', { timeout: 170_000 }, traced(async t => {
    const p = await openForWork(t, { '说明.txt': '第一版\n' });
    const before = contents(p.folder);
    const many = Object.fromEntries(Array.from({ length: 100 }, (_, i) => [`src/f${i}.txt`, `第 ${i} 个\n`]));
    const run = await deliver(p, { '说明.txt': '成员写的\n', ...many });
    const src = path.join(p.folder, 'src');
    const there = () => existsSync(src) ? readdirSync(src).filter(f => /^f\d+\.txt$/u.test(f)) : [];
    // No pause between the looks: the kernel is killed while it writes.
    const deadline = Date.now() + 120_000;
    while (there().length === 0) {
      if (Date.now() > deadline) throw new Error('nothing was written' + kernelLogTail(p.kernel));
      await new Promise(resolve => setImmediate(resolve));
    }
    process.kill(p.kernel.pid, 'SIGKILL');
    await p.kernel.exited;
    const missing = Object.keys(many).filter(rel => !existsSync(path.join(p.folder, rel)));
    assert.ok(missing.length > 0, 'killed too late: every file was written');
    const own = missing.at(-1)!;
    writeFileSync(path.join(p.folder, own), '用户写的\n');

    const second = await again(t, p);
    const receipt = await waitForDelivery(second, p.sessionId, run, d => !['writing', undefined].includes((d as any).writeBack?.state)) as any;
    assert.equal(receipt.writeBack.state, 'restored', JSON.stringify(receipt) + kernelLogTail(second));
    assert.notEqual(receipt.integration, 'merged');
    assert.match(receipt.writeBack.message, /上次写回被中断/u);
    assert.deepEqual(contents(p.folder), { ...before, [own]: '用户写的\n' }, 'neither half a result nor a lost change of the user');
  }));
});
