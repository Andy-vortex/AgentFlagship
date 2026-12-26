import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { policyFor, runToMerge, startFlowKernel, task, WORKER } from '../src/flow.js';
import { kernelFeatures } from '../src/kernel.js';

// Positions and the batch review through the real kernel. Limits cannot be switched on yet
// (org.test.ts), so what can be shown from outside is that stored positions, also ones that would
// forbid the review, change nothing. The refusals themselves (REVIEW_NOT_PERMITTED, REVIEW_RANK) are
// unit tests of crates/kernel/src/orchestrator/review_gate_tests.rs. Rust kernel only, like org.test.ts.
const skip = kernelFeatures().includes('world') ? false : 'AO_KERNEL_FEATURES does not list world';

const SUPERVISOR = 'claude';

describe('positions and the batch review', { skip }, () => {
  it('while limits are off, a supervisor whose position forbids it still reviews, and the run is merged', { timeout: 300_000 }, async t => {
    const kernel = await startFlowKernel(t, { script: {
      plan: { markdown: '## 方案', tasks: [task('core', 'src/core.ts')] },
      workers: [{ match: '[执行单] core ', write: { 'src/core.ts': 'export const core = 1;\n' }, lines: ['已写入 src/core.ts'] }],
    } });
    const events = await kernel.ws<any>();
    const sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) })).status, 200);

    const org = (await kernel.api<any>('GET /api/org')).body;
    const only = (value: any, keys: string[]) => Object.fromEntries(keys.map(key => [key, value[key]]));
    const positions = org.positions.map((p: any) => only(p, ['id', 'name', 'rank', 'badge', 'grants', 'duties', 'payMultiplierPct', 'sortOrder']));
    const staff = positions.find((p: any) => p.id === 'pos.staff');
    assert.deepEqual([staff.grants.canSupervise, staff.grants.canReview], [false, false]);
    const seat = (agentId: string, positionId: string) => ({ agentId, positionId, departmentId: null, reportsTo: null, personalDuty: '', limits: {} });
    const body = { revision: org.revision, enforced: false, rules: { subtreeDispatch: true, reviewerOutranks: true }, positions, departments: [],
      members: [seat(SUPERVISOR, 'pos.staff'), seat(WORKER, 'pos.gm')] };
    const saved = await kernel.api<any>('PUT /api/org', { body });
    assert.deepEqual([saved.status, saved.body.enforced, saved.body.members.length], [200, false, 2], JSON.stringify(saved.body));

    const runs = await runToMerge(kernel, events, sessionId);
    assert.equal(runs.gated.reason, 'CHECK_PERMISSION');
    assert.equal(runs.review, 'PASSED');
    assert.deepEqual([runs.merged.reason, runs.merged.review, runs.merged.integration], ['MERGED', 'passed', 'merged']);
    assert.equal(kernel.calls().filter(c => c.event === 'review').length, 1);
    assert.ok(existsSync(path.join(kernel.workspace, 'src', 'core.ts')));
  });
});
