import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { policyFor, requestPlan, startFlowKernel, task, SUPERVISOR, WORKER } from '../src/flow.js';
import { kernelFeatures } from '../src/kernel.js';

// Positions that would keep everybody from leading and from being given work are stored but not
// enforced (docs/kernel-contract/README.md "Organization": no release can enforce them yet): creating a
// session, changing its supervisor and planning do what they do without them. What they do once they are
// enforced (409 SUPERVISOR_NOT_PERMITTED, ORG_NO_WORKERS) is covered by the unit tests in
// crates/kernel/src/orchestrator/plan_gate_tests.rs, as no request can switch the enforcement on.
const skip = kernelFeatures().includes('world') ? false : 'AO_KERNEL_FEATURES does not list world';

describe('positions that are not enforced', { skip }, () => {
  it('change nothing for creating a session, changing its supervisor, planning and planning again', { timeout: 120_000 }, async t => {
    const kernel = await startFlowKernel(t, { script: { plan: { markdown: '## 第一版方案', tasks: [task('first', 'src/first.ts')] } } });
    const events = await kernel.ws<any>();
    const put = async (change: (body: any) => void) => {
      const org = (await kernel.api<any>('GET /api/org')).body;
      const only = (value: any, keys: string[]) => Object.fromEntries(keys.map(key => [key, value[key]]));
      const body: any = {
        ...only(org, ['revision', 'enforced', 'rules', 'departments']),
        positions: org.positions.map((p: any) => only(p, ['id', 'name', 'rank', 'badge', 'grants', 'duties', 'payMultiplierPct', 'sortOrder'])),
        members: [],
      };
      change(body);
      const saved = await kernel.api<any>('PUT /api/org', { body });
      assert.equal(saved.status, 200, JSON.stringify(saved.body));
      return saved.body;
    };
    const saved = await put(body => {
      const position = body.positions[4];
      Object.assign(position.grants, { canSupervise: false, autoDispatch: false, roles: [] });
      body.rules.subtreeDispatch = true;
      body.members = [SUPERVISOR, WORKER].map(agentId => ({ agentId, positionId: position.id, departmentId: null, reportsTo: null, personalDuty: '', limits: {} }));
    });
    assert.equal(saved.enforced, false);
    assert.ok(saved.diagnostics.length > 0, 'the check does find something wrong with it');

    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) })).status, 200);
    const created = await kernel.api<any>('POST /api/sessions', { body: { workspacePath: kernel.workspace, supervisorAgentId: WORKER } });
    assert.equal(created.status, 201, JSON.stringify(created.body));
    assert.equal(created.body.session.session.supervisorAgentId, WORKER);
    const id = created.body.session.session.id;
    const changed = await kernel.api<any>('PATCH /api/sessions/{id}', { params: { id }, body: { supervisorAgentId: SUPERVISOR } });
    assert.equal(changed.status, 200, JSON.stringify(changed.body));
    assert.equal(changed.body.session.supervisorAgentId, SUPERVISOR);
    assert.equal((await kernel.api<any>('POST /api/sessions', { body: {} })).status, 201, 'the default supervisor');
    const rehearsal = await kernel.api<any>('POST /api/routing-policy/simulate', { body: {} });
    assert.equal(rehearsal.status, 200, JSON.stringify(rehearsal.body));

    const card = await requestPlan(kernel, events, id);
    assert.deepEqual((card.message.planPayload.proposedTasks as any[]).map(p => [p.id, p.agentId]), [['first', WORKER]]);
    assert.equal(kernel.calls().filter(c => c.event === 'plan').length, 1);
    kernel.setScript({ plan: { markdown: '## 第二版方案', tasks: [task('second', 'src/second.ts')] } });
    const { planId } = card.message.planPayload;
    const revised = await kernel.api<any>('POST /api/sessions/{id}/plan/revise', { params: { id }, body: { planId, messageId: card.message.id, feedback: '请改为写入 src/second.ts' } });
    assert.deepEqual([revised.status, revised.body], [200, { ok: true }]);
    await events.waitFor('MESSAGE_UPDATED', e => e.message.type === 'PLAN_APPROVAL_CARD' && e.message.planPayload?.status === 'PENDING' &&
      e.message.planPayload.proposedTasks.some((p: { id: string }) => p.id === 'second'), 60_000);
    const detail = await kernel.api<any>('GET /api/sessions/{id}', { params: { id } });
    assert.ok(!detail.body.session.messages.some((m: any) => m.senderName === '组织架构'), 'nobody was refused');
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});
