import assert from 'node:assert/strict';
import { readFileSync, writeFileSync } from 'node:fs';
import { DatabaseSync } from 'node:sqlite';
import { describe, it, type TestContext } from 'node:test';
import { startFlowKernel, type FlowKernel } from '../src/flow.js';
import { kernelFeatures, startKernel, type EventSocket, type Kernel } from '../src/kernel.js';
import { startMcp } from '../src/mcp.js';
import { dbPath } from '../src/world-db.js';

// The organization over HTTP: GET and PUT /api/org, GET /api/org/presets, the export file (GET
// /api/org/export, POST /api/org/check and /api/org/import) and ORG_UPDATED, against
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

const switchOff = (kernel: Kernel, options: { token?: string | null; headers?: Record<string, string> } = {}) => kernel.api<any>('POST /api/org/switch-off', options);

/** Damage by hand: only while no kernel runs on the file. */
function damage(home: string, sql: string): void {
  const db = new DatabaseSync(dbPath(home));
  try { db.exec(sql); } finally { db.close(); }
}

/** The switch, and every other thing stored of the organization. Only while no kernel runs on the file. */
function rows(home: string): { enforced: unknown; rest: unknown } {
  const db = new DatabaseSync(dbPath(home), { readOnly: true });
  try {
    const all = (table: string) => db.prepare(`SELECT * FROM ${table} ORDER BY 1`).all().map(row => ({ ...row }));
    const [{ enforced, revision: _, updated_at: __, ...settings }] = all('org_settings') as Array<Record<string, unknown>>;
    return { enforced, rest: [settings, all('org_positions'), all('org_departments'), all('org_members')] };
  } finally { db.close(); }
}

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

  it('changes a stored salary multiplier only with a row that says from what to what', async t => {
    const w = await open(t);
    const ANEW = 'pos_0123456789abcdef';
    const start = requestOf(await get(w.kernel));
    const director = start.positions.findIndex((p: any) => p.id === 'pos.director');
    const name = start.positions[director].name;
    start.positions[director].payMultiplierPct = 150;
    const without = await put(w.kernel, start);
    assert.deepEqual([without.status, without.body.code, without.body.payDifferences],
      [409, 'ORG_PAY_NOT_CONFIRMED', [{ positionId: 'pos.director', name, stored: 100, requested: 150 }]]);
    const before = (await put(w.kernel, { ...start, payChanges: [{ positionId: 'pos.director', from: 100, to: 150 }] })).body;
    assert.deepEqual([before.revision, before.positions[director].payMultiplierPct], [2, 150], JSON.stringify(before));

    const change = (edit: (body: any) => void) => { const body = requestOf(before); edit(body); return body; };
    const to = (id: string, called: string, pct: number) => (b: any) => Object.assign(b.positions[director], { id, name: called, payMultiplierPct: pct });
    const refused: Array<[string, any, unknown[]]> = [
      ['no list', change(to('pos.director', name, 100)), []],
      ['a from that is not stored', change(to('pos.director', name, 100)), [{ positionId: 'pos.director', from: 200, to: 100 }]],
      ['another to than asked for', change(to('pos.director', name, 100)), [{ positionId: 'pos.director', from: 150, to: 120 }]],
      ['deleted and made anew under its name', change(to(ANEW, ` ${name} `, 100)), []],
    ];
    for (const [what, body, payChanges] of refused) {
      const answer = await put(w.kernel, payChanges.length ? { ...body, payChanges } : body);
      assert.deepEqual([answer.status, answer.body.code, answer.body.payDifferences],
        [409, 'ORG_PAY_NOT_CONFIRMED', [{ positionId: body.positions[director].id, name, stored: 150, requested: 100 }]], what);
      assert.deepEqual(await get(w.kernel), before, what);
    }

    // No list: the multiplier is what it was, here for one made anew too, and a new position has any.
    const kept = change(to(ANEW, name, 150));
    kept.positions.push({ ...structuredClone(kept.positions[4]), id: 'pos_00000000000000aa', name: '顾问', payMultiplierPct: 300, sortOrder: 9 });
    const saved = await put(w.kernel, kept);
    assert.equal(saved.status, 200, JSON.stringify(saved.body));
    const less = requestOf(saved.body);
    less.positions[director].payMultiplierPct = 100;
    const agreed = await put(w.kernel, { ...less, payChanges: [{ positionId: ANEW, from: 150, to: 100 }] });
    assert.equal(agreed.status, 200, JSON.stringify(agreed.body));
    await w.events.waitFor('ORG_UPDATED', e => e.org.revision === 4);
    assert.deepEqual(orgEvents(w).map(e => e.org), [before, saved.body, agreed.body], 'a refusal sends nothing');
  });

  it('cannot be enforced while no position is applied, whatever the request acknowledges', async t => {
    const w = await open(t);
    const before = await get(w.kernel);
    const acknowledge = before.diagnostics
      .filter((d: any) => d.severity === 'error')
      .map((d: any) => ({ code: d.code, digest: d.digest }));
    assert.ok(acknowledge.every((a: any) => typeof a.digest === 'string' && a.digest.length > 0), JSON.stringify(before.diagnostics));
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

  it('exports a file that another office checks first and imports only when told to', async t => {
    const here = await open(t);
    const body = requestOf(await get(here.kernel));
    body.positions[4].name = 'cafe\u0301';
    body.positions[4].grants.canReview = true;
    body.departments = [{ id: 'dept_0123456789abcdef', name: '前端部', sortOrder: 0 }];
    body.members = [{ agentId: MEMBER, positionId: 'pos.staff', departmentId: 'dept_0123456789abcdef', reportsTo: '~user', personalDuty: '组件优先', limits: { maxTasksPerRun: 2 } }];
    const mine = (await put(here.kernel, body)).body;
    assert.equal(mine.positions[4].name, 'caf\u00e9');
    const exported = await here.kernel.api<any>('GET /api/org/export');
    assert.equal(exported.status, 200);
    assert.deepEqual(Object.keys(exported.body), ['format', 'rules', 'positions', 'departments', 'members']);
    const alone = (await here.kernel.api<any>('GET /api/org/export', { query: { members: 'false' } })).body;
    assert.deepEqual({ ...alone, members: exported.body.members }, exported.body);
    assert.ok(!('members' in alone));
    const file = JSON.stringify(exported.body);
    for (const secret of [here.kernel.token, here.kernel.root, here.kernel.home, here.kernel.workspace]) {
      assert.ok(!file.includes(JSON.stringify(secret).slice(1, -1)), 'nothing of this computer');
    }

    const there = await open(t);
    const before = await get(there.kernel);
    const checked = await there.kernel.api<any>('POST /api/org/check', { body: { file } });
    assert.equal(checked.status, 200, JSON.stringify(checked.body));
    assert.equal(checked.body.revision, before.revision);
    assert.deepEqual(checked.body.changes.map((c: any) => [c.subject, c.change, c.id]),
      [['position', 'changed', 'pos.staff'], ['department', 'added', 'dept_0123456789abcdef'], ['member', 'added', MEMBER]]);
    assert.deepEqual(checked.body.changes[0].fields, [
      { field: 'name', before: '员工', after: 'caf\u00e9', wider: false },
      { field: 'grants.canReview', before: false, after: true, wider: true },
    ]);
    assert.deepEqual(await get(there.kernel), before, 'the check stores nothing');

    const old = await there.kernel.api<any>('POST /api/org/import', { body: { revision: 7, file } });
    assert.deepEqual([old.status, old.body.code], [409, 'REVISION_CONFLICT']);
    const imported = await there.kernel.api<any>('POST /api/org/import', { body: { revision: 1, file } });
    assert.equal(imported.status, 200, JSON.stringify(imported.body));
    assert.deepEqual([imported.body.revision, imported.body.enforced], [2, false]);
    assert.deepEqual({ ...requestOf(imported.body), revision: 0 }, { ...requestOf(mine), revision: 0 });
    assert.deepEqual(await get(there.kernel), imported.body);
    // Events arrive in order: the check and the refused import sent none.
    await there.events.waitFor('ORG_UPDATED');
    assert.deepEqual(orgEvents(there).map(e => e.org), [imported.body]);
  });

  it('changes a salary multiplier only in the rows an import accepts by name', async t => {
    const w = await open(t);
    const body = requestOf(await get(w.kernel));
    const extra = { ...structuredClone(body.positions[4]), id: 'pos_0123456789abcdef', name: '前端工程师', payMultiplierPct: 150, sortOrder: 5 };
    body.positions.push(extra);
    body.members = [{ agentId: MEMBER, positionId: 'pos.staff', departmentId: null, reportsTo: null, personalDuty: '', limits: {} }];
    const before = (await put(w.kernel, body)).body;
    const { body: file } = await w.kernel.api<any>('GET /api/org/export');
    file.positions[4].payMultiplierPct = 200;
    file.positions[4].name = '组员';
    file.positions.push({ ...structuredClone(extra), id: 'pos_00000000000000aa', name: '测试', payMultiplierPct: 300, sortOrder: 6 });
    file.members = [
      { ...file.members[0], positionId: extra.id, personalDuty: '看管接口' },
      { ...file.members[0], agentId: 'nobody-here', positionId: extra.id },
    ];
    const text = JSON.stringify(file);
    const checked = await w.kernel.api<any>('POST /api/org/check', { body: { file: text } });
    assert.equal(checked.status, 200, JSON.stringify(checked.body));
    assert.deepEqual(checked.body.pay.map((r: any) => [r.subject, r.change, r.id, r.before, r.after]), [
      ['position', 'changed', 'pos.staff', 100, 200], ['position', 'added', 'pos_00000000000000aa', 100, 300],
      ['member', 'changed', MEMBER, 100, 150], ['member', 'added', 'nobody-here', 100, 150],
    ]);
    assert.deepEqual(checked.body.pay.slice(0, 2).map((r: any) => [r.name, r.nowName, r.stay, r.leave]),
      [['组员', '员工', [], [MEMBER]], ['测试', null, [], []]], 'who holds the position now');
    const told = checked.body.changes.flatMap((c: any) => c.fields.map((f: any) => f.field));
    assert.ok(!told.includes('payMultiplierPct') && !told.includes('positionId'), 'told once');

    const send = (revision: number, acceptPay?: unknown) =>
      w.kernel.api<any>('POST /api/org/import', { body: { revision, file: text, ...(acceptPay === undefined ? {} : { acceptPay }) } });
    for (const row of [{ subject: 'position', id: extra.id }, { subject: 'position', id: 'pos.gm' }, { subject: 'member', id: 'claude' }]) {
      const refused = await send(before.revision, [{ subject: 'position', id: 'pos.staff' }, row]);
      assert.deepEqual([refused.status, refused.body.code, refused.body.path], [400, 'INVALID_ORG', 'acceptPay[1]'], JSON.stringify(refused.body));
    }
    const stale = await send(before.revision - 1, [{ subject: 'position', id: 'pos.staff' }]);
    assert.deepEqual([stale.status, stale.body.code], [409, 'REVISION_CONFLICT']);
    assert.deepEqual(await get(w.kernel), before, 'nothing changed');

    const pays = (org: any) => Object.fromEntries(org.positions.map((p: any) => [p.name, p.payMultiplierPct]));
    const holds = (org: any) => org.members.map((m: any) => [m.agentId, m.positionId, m.personalDuty]);
    const none = await send(before.revision);
    assert.equal(none.status, 200, JSON.stringify(none.body));
    assert.deepEqual([pays(none.body).组员, pays(none.body).测试], [100, 100], 'the name is the file\'s, the multiplier is not');
    assert.deepEqual(holds(none.body), [[MEMBER, 'pos.staff', '看管接口'], ['nobody-here', null, '']]);
    const one = await send(none.body.revision, [{ subject: 'member', id: MEMBER }]);
    assert.deepEqual([pays(one.body), holds(one.body)[1]], [pays(none.body), holds(none.body)[1]], 'only that row');
    assert.deepEqual(holds(one.body)[0], [MEMBER, extra.id, '看管接口']);
    // The rows that are left stay unticked: it comes to what is stored, so nothing is stored or sent.
    const nothing = await send(one.body.revision);
    assert.deepEqual([nothing.status, nothing.body], [200, one.body]);
    const staff = await send(one.body.revision, [{ subject: 'position', id: 'pos.staff' }]);
    assert.equal(staff.body.revision, one.body.revision + 1);
    await w.events.waitFor('ORG_UPDATED', e => e.org.revision === staff.body.revision);
    assert.deepEqual(orgEvents(w).map(e => e.org), [before, none.body, one.body, staff.body]);
  });

  it('refuses a file that is not what it should be, at the check and at the import; nothing changes', async t => {
    const w = await open(t);
    const before = await get(w.kernel);
    const { body: good } = await w.kernel.api<any>('GET /api/org/export');
    const change = (edit: (file: any) => void) => { const file = structuredClone(good); edit(file); return JSON.stringify(file); };
    const files: Array<[string, string]> = [
      ['', '{"format":'],
      ['', '['.repeat(50_000) + ']'.repeat(50_000)],
      ['', change(f => { f.enforced = true; })],
      ['', JSON.stringify(good) + ' '.repeat(2 * 1024 * 1024)],
      ['format', change(f => { f.format = 'agentflagship-org-v2'; })],
      ['positions[0].grants', JSON.stringify(good).replace('"canReview":true', '"canReview":false,"canReview":true')],
      ['positions[0]', change(f => { f.positions[0].grants.canApprovePlans = true; })],
      ['positions[1].name', change(f => { f.positions[1].name = 'x'.repeat(100_000); })],
      ['members', change(f => { f.members = Array.from({ length: 501 }, (_, i) => ({ agentId: `m${i}`, positionId: null, departmentId: null, reportsTo: null, personalDuty: '', limits: {} })); })],
    ];
    for (const [field, file] of files) {
      const checked = await w.kernel.api<any>('POST /api/org/check', { body: { file } });
      assert.deepEqual([checked.status, checked.body.code, checked.body.path], [400, 'INVALID_ORG', field], JSON.stringify(checked.body));
      const imported = await w.kernel.api<any>('POST /api/org/import', { body: { revision: 1, file } });
      assert.deepEqual([imported.status, imported.body], [400, checked.body]);
    }
    // Every fault at once, by row and name.
    const twins = change(f => { f.positions[1].name = f.positions[0].name; f.positions[2].rank = 0; f.positions[3].name = f.positions[0].name; });
    const told = await w.kernel.api<any>('POST /api/org/check', { body: { file: twins } });
    const name = good.positions[0].name;
    assert.deepEqual(told.body.problems, [
      { path: 'positions[2].rank', message: '应在 1 到 9 之间' },
      { path: 'positions[1].name', message: `第 2 个职位「${name}」和第 1 个职位重名了` },
      { path: 'positions[3].name', message: `第 4 个职位「${name}」和第 1 个职位重名了` },
    ]);
    assert.equal(told.body.path, 'positions[2].rank');
    const file = JSON.stringify(good);
    for (const token of [null, 'not-the-token']) {
      assert.equal((await w.kernel.api('POST /api/org/import', { body: { revision: 1, file }, token })).status, 401);
    }
    assert.equal((await w.kernel.api<any>('GET /api/org/export', { query: { members: 'no' } })).status, 400);
    assert.deepEqual(await get(w.kernel), before);
    assert.deepEqual(orgEvents(w), []);
  });

  it('has its limits switched off, when it cannot be read, by the holder of the session token and by nobody else', async t => {
    let kernel = await startFlowKernel(t);
    const restart = async (sql?: string): Promise<FlowKernel> => {
      await kernel.stop();
      if (sql) damage(kernel.home, sql);
      return kernel = await startFlowKernel(t, { reuse: { root: kernel.root, home: kernel.home, workspace: kernel.workspace } });
    };

    // One that can be read is switched off as every other change is made, with its revision.
    const body = requestOf(await get(kernel));
    body.members = [{ agentId: MEMBER, positionId: 'pos.staff', departmentId: null, reportsTo: null, personalDuty: '', limits: { maxTasksPerRun: 2 } }];
    assert.equal((await put(kernel, body)).status, 200);
    const whole = await get(kernel);
    const early = await switchOff(kernel);
    assert.deepEqual([early.status, early.body.code], [409, 'REVISION_CONFLICT']);
    assert.deepEqual(await get(kernel), whole);

    await restart("UPDATE org_settings SET enforced = 1; UPDATE org_positions SET grants_json = '{}' WHERE id = 'pos.staff'");
    const unreadable = await kernel.api<any>('GET /api/org');
    assert.deepEqual([unreadable.status, unreadable.body.code], [409, 'ORG_UNREADABLE']);
    assert.match(unreadable.body.error, /职位“员工”的权限读不懂/);

    // The same door as PUT /api/org. A member's process and the MCP server have no session token.
    for (const token of [null, 'not-the-token']) {
      for (const refused of [await switchOff(kernel, { token }), await put(kernel, body, { token })]) assert.equal(refused.status, 401);
    }
    assert.equal((await switchOff(kernel, { headers: { Origin: 'https://example.invalid' } })).status, 403);
    const mcp = startMcp(kernel);
    t.after(() => mcp.kill());
    const tools = (await mcp.request('tools/list', {})).result?.tools ?? [];
    assert.ok(tools.length > 0);
    assert.deepEqual(tools.filter(tool => /org|position|limit|switch|enforce/i.test(tool.name)), []);
    for (const name of ['switch_off', 'POST /api/org/switch-off']) {
      const answer = await mcp.request('tools/call', { name, arguments: {} }) as { error?: unknown; result?: { isError?: boolean } };
      assert.ok(answer.error !== undefined || answer.result?.isError === true, JSON.stringify(answer));
    }
    await mcp.kill();
    await kernel.stop();
    const before = rows(kernel.home);
    assert.equal(before.enforced, 1, 'neither a refused request nor a start turns it off');

    await restart();
    for (const time of ['first', 'again']) assert.equal((await switchOff(kernel)).status, 204, time);
    const after = await kernel.api<any>('GET /api/org');
    assert.deepEqual([after.status, after.body.code, after.body.limits], [409, 'ORG_UNREADABLE', 'off'], 'the damage is still there to be seen');
    await kernel.stop();
    assert.deepEqual(rows(kernel.home), { ...before, enforced: 0 }, 'the switch and nothing else');

    // A settings row that is gone comes back switched off, and then there is something to read.
    await restart(`UPDATE org_positions SET grants_json = (SELECT grants_json FROM org_positions WHERE id = 'pos.manager') WHERE id = 'pos.staff'; DELETE FROM org_settings`);
    assert.deepEqual([(await kernel.api<any>('GET /api/org')).body.code, (await switchOff(kernel)).status], ['ORG_UNREADABLE', 204]);
    const mended = await get(kernel);
    assert.equal(mended.enforced, false);
    assert.deepEqual(mended.members, whole.members);
    assert.equal('switchedOff' in whole, false);
    assert.deepEqual([mended.switchedOff.repaired, mended.switchedOff.rulesLost], [false, ['subtreeDispatch', 'reviewerOutranks']]);
    const late = await switchOff(kernel);
    assert.deepEqual([late.status, late.body.code], [409, 'REVISION_CONFLICT']);
    assert.deepEqual(await get(kernel), mended);
    await kernel.stop();
    assert.equal(rows(kernel.home).enforced, 0, 'stored as off, not only told so');
  });

  it('has its limits switched off, while it can be read but not saved because a position is gone, by the user alone', async t => {
    let kernel = await startFlowKernel(t);
    const body = requestOf(await get(kernel));
    body.members = [{ agentId: MEMBER, positionId: 'pos.staff', departmentId: null, reportsTo: null, personalDuty: '', limits: {} }];
    assert.equal((await put(kernel, body)).status, 200);
    await kernel.stop();
    damage(kernel.home, "PRAGMA foreign_keys = OFF; UPDATE org_settings SET enforced = 1; UPDATE org_members SET position_id = 'pos.gone'");
    const before = rows(kernel.home);
    kernel = await startFlowKernel(t, { reuse: { root: kernel.root, home: kernel.home, workspace: kernel.workspace } });

    const lost = await get(kernel);
    assert.equal(lost.members[0].positionId, 'pos.gone');
    assert.deepEqual(lost.diagnostics.find((d: any) => d.code === 'POSITION_LOST')?.agentIds, [MEMBER]);
    const unsaved = await put(kernel, { ...requestOf(lost), enforced: false });
    assert.deepEqual([unsaved.status, unsaved.body.path], [400, 'members[0].positionId']);

    for (const token of [null, 'not-the-token']) assert.equal((await switchOff(kernel, { token })).status, 401);
    assert.equal((await switchOff(kernel, { headers: { Origin: 'https://example.invalid' } })).status, 403);
    const mcp = startMcp(kernel);
    t.after(() => mcp.kill());
    for (const name of ['switch_off', 'POST /api/org/switch-off']) {
      const answer = await mcp.request('tools/call', { name, arguments: {} }) as { error?: unknown; result?: { isError?: boolean } };
      assert.ok(answer.error !== undefined || answer.result?.isError === true, JSON.stringify(answer));
    }
    await mcp.kill();
    await kernel.stop();
    assert.deepEqual(rows(kernel.home), before, 'none of them did');
    assert.equal(before.enforced, 1);

    kernel = await startFlowKernel(t, { reuse: { root: kernel.root, home: kernel.home, workspace: kernel.workspace } });
    assert.equal((await switchOff(kernel)).status, 204);
    assert.equal((await get(kernel)).revision, lost.revision + 1);
    await kernel.stop();
    assert.deepEqual(rows(kernel.home), { ...before, enforced: 0 }, 'the switch and nothing else');
  });

  it('never says that its limits are off while the switch still says on, and mends the switch only when that is asked for', async t => {
    let kernel = await startFlowKernel(t);
    const again = async (): Promise<FlowKernel> => kernel = await startFlowKernel(t, { reuse: { root: kernel.root, home: kernel.home, workspace: kernel.workspace } });
    const before = await get(kernel);
    await kernel.stop();
    const held = rows(kernel.home);
    const enforced = (): unknown => {
      const db = new DatabaseSync(dbPath(kernel.home), { readOnly: true });
      try { return db.prepare('SELECT enforced FROM org_settings').get()!.enforced; } finally { db.close(); }
    };
    damage(kernel.home, 'UPDATE org_settings SET enforced = 1; ALTER TABLE org_settings DROP COLUMN revision');
    await again();
    assert.equal((await kernel.api<any>('GET /api/org')).body.code, 'ORG_UNREADABLE');
    for (const time of ['first', 'again']) {
      const answer = await switchOff(kernel);
      assert.deepEqual([answer.status, answer.body.code], [409, 'ORG_SWITCH_DAMAGED'], time);
      assert.match(answer.body.error, /^限制没有关掉，仍在生效：/);
    }
    const repair = (options: { token?: string | null; repair?: string } = {}) =>
      kernel.api<any>('POST /api/org/switch-off', { query: { repair: options.repair ?? 'true' }, ...('token' in options ? { token: options.token } : {}) });
    for (const token of [null, 'not-the-token']) assert.equal((await repair({ token })).status, 401);
    assert.equal((await repair({ repair: 'yes' })).status, 400);
    assert.equal((await repair({ repair: 'false' })).body.code, 'ORG_SWITCH_DAMAGED');
    await kernel.stop();
    assert.equal(enforced(), 1, 'none of them did, and neither did a start');

    await again();
    assert.equal((await repair()).status, 204);
    const mended = await get(kernel);
    assert.equal(mended.enforced, false);
    assert.deepEqual([mended.rules, mended.positions, mended.members], [before.rules, before.positions, before.members]);
    assert.deepEqual([mended.switchedOff.repaired, mended.switchedOff.rulesLost], [true, []], 'both could be read');
    assert.equal((await put(kernel, requestOf(mended))).status, 200, 'and it can be saved again');
    await kernel.stop();
    assert.deepEqual(rows(kernel.home), { ...held, enforced: 0 });

    // The switch is gone again later: that click is over, and there is a way out as before.
    damage(kernel.home, 'DROP TABLE org_settings');
    await again();
    assert.equal((await kernel.api<any>('GET /api/org')).body.code, 'ORG_UNREADABLE');
    assert.equal((await switchOff(kernel)).body.code, 'ORG_SWITCH_DAMAGED');
    assert.equal((await repair()).status, 204);
    assert.equal((await get(kernel)).enforced, false);
  });

  it('mends a switch whose page in the file is broken, and it stays off', async t => {
    let kernel = await startFlowKernel(t);
    const again = async (): Promise<FlowKernel> => kernel = await startFlowKernel(t, { reuse: { root: kernel.root, home: kernel.home, workspace: kernel.workspace } });
    const before = await get(kernel);
    await kernel.stop();
    damage(kernel.home, 'UPDATE org_settings SET enforced = 1; PRAGMA wal_checkpoint(TRUNCATE)');
    const db = new DatabaseSync(dbPath(kernel.home), { readOnly: true });
    const page = Number(db.prepare("SELECT rootpage FROM sqlite_schema WHERE name = 'org_settings'").get()!.rootpage);
    const size = Number(db.prepare('PRAGMA page_size').get()!.page_size);
    db.close();
    const file = readFileSync(dbPath(kernel.home));
    file.fill(0xff, (page - 1) * size, page * size);
    writeFileSync(dbPath(kernel.home), file);
    await again();
    assert.equal((await kernel.api<any>('GET /api/org')).body.code, 'ORG_UNREADABLE');
    assert.equal((await switchOff(kernel)).body.code, 'ORG_SWITCH_DAMAGED');
    assert.equal((await kernel.api<any>('POST /api/org/switch-off', { query: { repair: 'true' } })).status, 204);
    for (const time of ['at once', 'after a start']) {
      const org = await get(kernel);
      assert.deepEqual([org.enforced, org.positions], [false, before.positions], time);
      assert.deepEqual([org.switchedOff.repaired, org.switchedOff.rulesLost], [true, ['subtreeDispatch', 'reviewerOutranks']], time);
      await kernel.stop();
      await again();
    }
  });

  it('says how the limits are, and lets them go off, while a page of a member cannot be read', async t => {
    let kernel = await startFlowKernel(t);
    await kernel.stop();
    const db = new DatabaseSync(dbPath(kernel.home));
    const { page_size: size } = db.prepare('PRAGMA page_size').get() as { page_size: number };
    db.exec(`INSERT INTO providers (id, name, type, base_url, api_key, updated_at) VALUES ('p', 'P', 'openai-compatible', 'http://127.0.0.1:9', '', 1);
      INSERT INTO custom_agents (id, name, display_name, provider_id, model_id, system_prompt, created_at) VALUES ('mine', 'mine', 'M', 'p', 'm', '${'Q'.repeat(40_000)}', 1);
      UPDATE org_settings SET enforced = 1; PRAGMA wal_checkpoint(TRUNCATE)`);
    db.close();
    // The pages that carry on the long text, and none of a table.
    const file = readFileSync(dbPath(kernel.home));
    for (let at = 0; at < file.length; at += size) if (file.subarray(at + 4, at + 64).every(byte => byte === 0x51)) file.fill(0xff, at, at + 4);
    writeFileSync(dbPath(kernel.home), file);
    kernel = await startFlowKernel(t, { reuse: { root: kernel.root, home: kernel.home, workspace: kernel.workspace } });
    const told = async () => {
      const got = await kernel.api<any>('GET /api/org');
      assert.deepEqual([got.status, got.body.code], [409, 'ORG_NEEDS_UNREADABLE']);
      assert.match(got.body.error, /自建成员的资料.*读不出来.*错误码 SQLITE_CORRUPT/);
      return got.body;
    };
    assert.equal('switchedOff' in await told(), false);
    assert.equal((await switchOff(kernel)).body.code, 'ORG_SWITCH_NOT_REACHED');
    assert.equal((await kernel.api<any>('POST /api/org/switch-off', { query: { repair: 'true' } })).status, 204);
    const after = await told();
    assert.deepEqual([after.limits, after.switchedOff.repaired], ['off', true]);
  });

  it('never takes two members for one whose ids differ in case, and says which one to change', async t => {
    const w = { kernel: await startFlowKernel(t) };
    const made = await w.kernel.api<any>('POST /api/providers', { body: { name: 'P', type: 'openai-compatible', baseUrl: 'http://127.0.0.1:9', apiKey: 'sk-stub-not-a-real-key', models: ['m'], selectedModel: 'm' } });
    assert.equal(made.status, 200, JSON.stringify(made.body));
    const own = MEMBER.toUpperCase();
    // No such member can be made any more; there may be one from before.
    for (const id of [own, MEMBER]) {
      const agent = await w.kernel.api<any>('POST /api/custom-agents', { body: { id, name: 'api member', displayName: 'API', providerId: made.body.provider.id, modelId: 'm' } });
      assert.deepEqual([agent.status, agent.body.code], [400, 'INVALID_CUSTOM_AGENT'], JSON.stringify(agent.body));
    }
    await w.kernel.stop();
    damage(w.kernel.home, `INSERT INTO custom_agents (id, name, display_name, provider_id, model_id, created_at) VALUES ('${own}', 'api member', 'API', '${made.body.provider.id}', 'm', 1)`);
    w.kernel = await startFlowKernel(t, { reuse: { root: w.kernel.root, home: w.kernel.home, workspace: w.kernel.workspace } });
    const body = requestOf(await get(w.kernel));
    const seat = (agentId: string, positionId: string | null, reportsTo: string | null = null) => ({ agentId, positionId, departmentId: null, reportsTo, personalDuty: '', limits: {} });
    body.members = [seat(own, 'pos.staff'), seat('claude', null, own)];
    const saved = await put(w.kernel, body);
    assert.deepEqual([saved.status, saved.body.renamedMembers], [200, undefined]);
    assert.deepEqual(saved.body.members.map((m: any) => [m.agentId, m.positionId, m.reportsTo, m.known]), [[own, 'pos.staff', null, true], ['claude', null, own, true]]);
    const clash = saved.body.diagnostics.find((d: any) => d.code === 'MEMBER_ID_CLASH');
    assert.deepEqual([clash?.severity, clash?.agentIds], ['error', [MEMBER, own]]);
    assert.ok(clash.message.includes(`请改“${own}”`), clash.message);
    // A file keeps them apart too, and brings nothing else along.
    const { body: file } = await w.kernel.api<any>('GET /api/org/export');
    const checked = await w.kernel.api<any>('POST /api/org/check', { body: { file: JSON.stringify(file) } });
    assert.deepEqual([checked.status, checked.body.changes, checked.body.renamedMembers], [200, [], undefined]);
    // Without the other one, there is one member again.
    assert.equal((await w.kernel.api('DELETE /api/custom-agents/{id}', { params: { id: own } })).status, 200);
    const after = await get(w.kernel);
    assert.deepEqual([after.diagnostics.some((d: any) => d.code === 'MEMBER_ID_CLASH'), after.members.map((m: any) => m.agentId).sort()], [false, ['claude', MEMBER].sort()]);
  });
});
