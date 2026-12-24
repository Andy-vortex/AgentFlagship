import assert from 'node:assert/strict';
import { describe, it, type TestContext } from 'node:test';
import { kernelFeatures, startKernel, type EventSocket, type Kernel } from '../src/kernel.js';

// The organization over HTTP: GET and PUT /api/org, GET /api/org/presets and ORG_UPDATED, against
// docs/kernel-contract/README.md "Organization". Every response and event is checked against
// openapi.yaml and ws/server-events.schema.json by the launcher. The rules one by one are unit
// tests of crates/kernel/src/org. Rust kernel only, so skipped like org-migration.test.ts.
const skip = kernelFeatures().includes('world') ? false : 'AO_KERNEL_FEATURES does not list world';

/** A member every kernel under test has: the suite puts a stub `codex` first on PATH. */
const MEMBER = 'codex';

interface World { kernel: Kernel; events: EventSocket<any> }

async function open(t: TestContext): Promise<World> {
  const kernel = await startKernel(t);
  return { kernel, events: await kernel.ws<any>() };
}

async function get(kernel: Kernel): Promise<any> {
  const got = await kernel.api<any>('GET /api/org');
  assert.equal(got.status, 200, JSON.stringify(got.body));
  return got.body;
}

/** The body that would store `org` unchanged. */
function requestOf(org: any): any {
  const only = (value: any, keys: string[]) => Object.fromEntries(keys.map(key => [key, value[key]]));
  return structuredClone({
    revision: org.revision, enforced: org.enforced, rules: org.rules,
    positions: org.positions.map((p: any) => only(p, ['id', 'name', 'rank', 'badge', 'grants', 'duties', 'payMultiplierPct', 'sortOrder'])),
    departments: org.departments.map((d: any) => only(d, ['id', 'name', 'sortOrder'])),
    members: org.members.map((m: any) => only(m, ['agentId', 'positionId', 'departmentId', 'reportsTo', 'personalDuty', 'limits'])),
  });
}

const put = (kernel: Kernel, body: unknown, options: { token?: string | null } = {}) => kernel.api<any>('PUT /api/org', { body, ...options });

const orgEvents = (w: World) => w.events.events.filter(e => e.type === 'ORG_UPDATED');

describe('the organization', { skip }, () => {
  it('starts with the presets, is saved as a whole, announced once and still there after a restart', async t => {
    const w = await open(t);
    const fresh = await get(w.kernel);
    assert.deepEqual([fresh.enforced, fresh.revision, fresh.members, fresh.departments], [false, 1, [], []]);
    assert.deepEqual(fresh.positions.map((p: any) => p.name), ['董事长', '总经理', '总监', '部门经理', '员工']);

    const body = requestOf(fresh);
    assert.equal((await put(w.kernel, body)).body.revision, 1, 'nothing changed');
    body.departments = [{ id: 'dept_0123456789abcdef', name: ' 前端部 ', sortOrder: 0 }];
    body.positions.push({ ...structuredClone(body.positions[4]), id: 'pos_0123456789abcdef', name: '前端工程师', sortOrder: 5 });
    body.members = [
      { agentId: MEMBER, positionId: 'pos_0123456789abcdef', departmentId: 'dept_0123456789abcdef', reportsTo: '~user', personalDuty: '组件优先', limits: { maxTasksPerRun: 2 } },
      { agentId: 'nobody-here', positionId: 'pos.staff', departmentId: null, reportsTo: MEMBER, personalDuty: '', limits: {} },
    ];
    const saved = await put(w.kernel, body);
    assert.equal(saved.status, 200, JSON.stringify(saved.body));
    assert.deepEqual([saved.body.revision, saved.body.enforced], [2, false]);
    const [member, gone] = saved.body.members;
    assert.deepEqual([member.positionName, member.departmentName, member.rank, member.known], ['前端工程师', '前端部', 5, true]);
    assert.deepEqual([gone.agentId, gone.known], ['nobody-here', false]);
    assert.deepEqual(saved.body.diagnostics.find((d: any) => d.code === 'UNKNOWN_MEMBER')?.agentIds, ['nobody-here']);
    await w.events.waitFor('ORG_UPDATED', e => e.org.revision === 2);

    // A later change is announced after everything the requests before it caused.
    const next = requestOf(saved.body);
    next.rules.subtreeDispatch = true;
    const third = (await put(w.kernel, next)).body;
    await w.events.waitFor('ORG_UPDATED', e => e.org.revision === 3);
    assert.deepEqual(orgEvents(w).map(e => e.org), [saved.body, third], 'one event per change, with what the response says');

    await w.kernel.stop();
    const again = await startKernel(t, { reuse: { root: w.kernel.root, home: w.kernel.home, workspace: w.kernel.workspace } });
    assert.deepEqual(await get(again), third);
  });

  it('gives every position a badge shape of its own and keeps it while others come and go, also over a restart', async t => {
    const w = await open(t);
    const shapes = (org: any) => Object.fromEntries(org.positions.map((p: any) => [p.id, p.badgeShape]));
    const own = (n: number) => `pos_${n.toString(16).padStart(16, '0')}`;
    const fresh = await get(w.kernel);
    const presets = { 'pos.chairman': 0, 'pos.gm': 1, 'pos.director': 2, 'pos.manager': 3, 'pos.staff': 4 };
    assert.deepEqual(shapes(fresh), presets);

    // As many as there may be: 27 more.
    let body = requestOf(fresh);
    for (let i = 0; i < 27; i++) body.positions.push({ ...structuredClone(body.positions[4]), id: own(i), name: `职位${i}`, sortOrder: 5 + i });
    body.members = [{ agentId: MEMBER, positionId: own(3), departmentId: null, reportsTo: null, personalDuty: '', limits: {} }];
    const full = await put(w.kernel, body);
    assert.equal(full.status, 200, JSON.stringify(full.body));
    const given = shapes(full.body);
    assert.equal(new Set(Object.values(given)).size, 32, JSON.stringify(given));
    assert.equal(full.body.members[0].badgeShape, given[own(3)]);

    // Two go, one comes, the rest change places, names and colours: only the new one gets a freed number.
    body = requestOf(full.body);
    body.positions = body.positions.filter((p: any) => ![own(0), own(5), 'pos.gm'].includes(p.id)).reverse()
      .map((p: any, i: number) => ({ ...p, sortOrder: i, badge: 'red', name: `新${p.name}` }));
    body.positions.unshift({ ...structuredClone(body.positions[0]), id: own(99), name: '后来的', sortOrder: 40 });
    const changed = await put(w.kernel, body);
    assert.equal(changed.status, 200, JSON.stringify(changed.body));
    const { [own(0)]: freed, [own(5)]: _, 'pos.gm': __, ...left } = given;
    assert.deepEqual(shapes(changed.body), { ...left, [own(99)]: freed });

    const refused = await put(w.kernel, { ...requestOf(changed.body), positions: [{ ...requestOf(changed.body).positions[0], badgeShape: 5 }] });
    assert.equal(refused.status, 400, 'the kernel hands the numbers out, a request does not');

    await w.kernel.stop();
    const again = await startKernel(t, { reuse: { root: w.kernel.root, home: w.kernel.home, workspace: w.kernel.workspace } });
    assert.deepEqual(shapes(await get(again)), shapes(changed.body));
  });

  it('refuses with the field, an old revision, and anybody without the session token; nothing changes', async t => {
    const w = await open(t);
    const before = await get(w.kernel);
    const change = (edit: (body: any) => void) => { const body = requestOf(before); edit(body); return body; };
    const invalid: Array<[string, any]> = [
      ['positions[1].name', change(b => { b.positions[1].name = '员工'; b.positions[4].name = '组员'; b.positions[0].name = '员工'; })],
      ['positions[0].grants.maxAttempts', change(b => { b.positions[0].grants.maxAttempts = 7; })],
      ['positions[0]', change(b => { b.positions[0].grants.canApprovePlans = true; })],
      ['members[0].reportsTo', change(b => { b.members = [{ agentId: MEMBER, positionId: null, departmentId: null, reportsTo: MEMBER, personalDuty: '', limits: {} }]; })],
      ['revision', change(b => { delete b.revision; })],
      ['', change(b => { b.approve = true; })],
    ];
    for (const [field, body] of invalid) {
      const answer = await put(w.kernel, body);
      assert.deepEqual([answer.status, answer.body.code, answer.body.path], [400, 'INVALID_ORG', field], JSON.stringify(answer.body));
    }
    const renamed = change(b => { b.positions[0].name = '老板'; });
    const old = await put(w.kernel, { ...renamed, revision: 9 });
    assert.deepEqual([old.status, old.body.code], [409, 'REVISION_CONFLICT']);
    for (const token of [null, 'not-the-token']) assert.equal((await put(w.kernel, renamed, { token })).status, 401);
    assert.deepEqual(await get(w.kernel), before);
    // Events arrive in order: one a refusal had sent would be before the one of this change.
    const saved = await put(w.kernel, renamed);
    await w.events.waitFor('ORG_UPDATED');
    assert.deepEqual(orgEvents(w).map(e => e.org), [saved.body]);
  });

  it('cannot be enforced while no position is applied, whatever the request acknowledges', async t => {
    const w = await open(t);
    const before = await get(w.kernel);
    const acknowledge = ['NO_SUPERVISOR_ELIGIBLE', 'CURRENT_SUPERVISOR_NOT_ELIGIBLE', 'NO_REVIEWER_PATH', 'REVIEWER_RANK_UNSATISFIABLE'];
    const answer = await put(w.kernel, { ...requestOf(before), enforced: true, acknowledge });
    assert.deepEqual([answer.status, answer.body.code], [409, 'ORG_NOT_READY']);
    assert.deepEqual(answer.body.diagnostics, before.diagnostics);
    assert.deepEqual(await get(w.kernel), before);
  });

  it('offers three templates that save as they are, without the switch', async t => {
    const w = await open(t);
    const got = await w.kernel.api<any>('GET /api/org/presets');
    assert.equal(got.status, 200);
    assert.deepEqual(got.body.presets.map((p: any) => p.key), ['small', 'standard', 'strict']);
    for (const preset of got.body.presets) {
      assert.ok(!('enforced' in preset.document) && !('members' in preset.document), preset.key);
      const org = await get(w.kernel);
      const { rules, positions, departments } = preset.document;
      const saved = await put(w.kernel, { ...requestOf(org), rules, positions, departments });
      assert.equal(saved.status, 200, JSON.stringify(saved.body));
      assert.deepEqual([saved.body.enforced, requestOf(saved.body).positions, saved.body.rules], [false, positions, rules]);
    }
  });
});
