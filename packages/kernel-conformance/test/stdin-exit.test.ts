import assert from 'node:assert/strict';
import { it } from 'node:test';
import { startKernel } from '../src/kernel.js';

// `--exit-when-stdin-closes` is optional (see docs/kernel-contract/process.md). A kernel that
// supports it is announced by listing `exit-when-stdin-closes` in AO_KERNEL_FEATURES (comma
// separated); otherwise this case is skipped.
const features = (process.env.AO_KERNEL_FEATURES ?? '').split(',').map(f => f.trim());
const supported = features.includes('exit-when-stdin-closes');

it('with --exit-when-stdin-closes the kernel exits 0 when its stdin closes', { skip: supported ? false : 'AO_KERNEL_FEATURES does not list exit-when-stdin-closes' }, async t => {
  const kernel = await startKernel(t, { args: ['--exit-when-stdin-closes'], stdinPipe: true });
  const health = await kernel.api<any>('GET /api/health');
  assert.equal(health.status, 200, 'an open stdin keeps the kernel running');
  kernel.closeStdin();
  const code = await Promise.race([kernel.exited, new Promise<'timeout'>(r => setTimeout(() => r('timeout'), 15_000))]);
  assert.equal(code, 0, 'closing stdin is a clean shutdown\n' + kernel.output());
});
