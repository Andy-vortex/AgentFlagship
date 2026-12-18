import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { policyFor, startFlowKernel, type FlowKernel } from '../src/flow.js';

// Behaviour the desktop app depends on that the other files did not pin
// (docs/kernel-contract/parity.md).

describe('bootstrap routing view', () => {
  let kernel: FlowKernel;
  const cleanups: Array<() => unknown> = [];
  before(async () => {
    kernel = await startFlowKernel({ after: (fn: () => unknown) => { cleanups.push(fn); } });
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  it('carries the stored routing policy and the routing pool', async () => {
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) })).status, 200);
    const boot = await kernel.api<any>('GET /api/bootstrap');
    assert.equal(boot.status, 200);
    const routing = await kernel.api<any>('GET /api/routing-policy');
    assert.deepEqual(boot.body.routingPolicy, routing.body.policy);
    assert.deepEqual(boot.body.routingPool, routing.body.pool);
  });
});
