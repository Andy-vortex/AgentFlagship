// The organization data layer (src/org/{api,store,badges,fakeServer}.ts), blocks R12 and R15.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import type { OrgServerEvent, OrgSnapshot, PutOrgRequest } from '@agent-office/shared';
import { ORG_BADGES } from '@agent-office/shared/org';
import { describeFailure } from '../src/api/errors.ts';
import { contrastRatio, hexToRgb } from '../src/office3d/logic/contrast.ts';
import { ORG_SERVED, createHttpOrgAdapter, createUnservedOrgAdapter, orgFixtureMode, setOrgAdapter } from '../src/org/api.ts';
import { ORG_BADGE_COLOR, ORG_BADGE_NAME } from '../src/org/badges.ts';
import { createFakeOrg } from '../src/org/fakeServer.ts';
import { routeOrgEvent, useOrgStore } from '../src/org/store.ts';

const store = () => useOrgStore.getState();

function requestOf(org: OrgSnapshot, patch: Partial<PutOrgRequest> = {}): PutOrgRequest {
  return { revision: org.revision, enforced: org.enforced, rules: org.rules, positions: org.positions, departments: org.departments, members: org.members, ...patch };
}

async function ready(mode: 'fresh' | 'demo' = 'fresh') {
  const fake = createFakeOrg({ mode });
  store().reset();
  setOrgAdapter(createHttpOrgAdapter(fake.fetch, true));
  await store().load();
  assert.equal(store().status, 'ready');
  return fake;
}

test('org: ORG_SERVED says exactly what the contract says and the kernel serves', () => {
  const contract = readFileSync(new URL('../../../docs/kernel-contract/openapi.yaml', import.meta.url), 'utf8');
  assert.equal(ORG_SERVED, /^ {2}"\/api\/org":/m.test(contract));
});

test('org: not served means no request, status unavailable, and a save that says so', async () => {
  store().reset();
  setOrgAdapter(createUnservedOrgAdapter());
  await store().load();
  assert.equal(store().status, 'unavailable');
  assert.equal(store().org, null);
  assert.deepEqual(await store().save(requestOf(createFakeOrg().snapshot())), { ok: false, reason: 'unavailable' });
});

test('org: a save refused for a multiplier nobody agreed to is sent once and never again with a yes of its own', async () => {
  const fake = createFakeOrg({ mode: 'demo' });
  const sent: string[] = [];
  store().reset();
  setOrgAdapter(createHttpOrgAdapter((path, init) => {
    sent.push(`${init?.method ?? 'GET'} ${path}`);
    return fake.fetch(path, init);
  }, true));
  await store().load();
  const org = store().org!;
  const [{ id, payMultiplierPct }] = org.positions;
  sent.length = 0;
  const outcome = await store().save(requestOf(org, { positions: org.positions.map((p) => (p.id === id ? { ...p, payMultiplierPct: payMultiplierPct + 20 } : p)) }));
  assert.equal(outcome.ok === false && outcome.reason, 'payNotConfirmed');
  assert.deepEqual(sent, ['PUT /api/org', 'GET /api/org'], 'one save, and what is stored now read again');
  assert.equal(store().org!.positions.find((p) => p.id === id)!.payMultiplierPct, payMultiplierPct);
});

test('org: a kernel without the route is unavailable, any other failure is an error and never "saved"', async () => {
  const answer = (status: number, body: unknown) => () => Promise.resolve(new Response(JSON.stringify(body), { status }));
  for (const [status, body, want] of [
    [404, { error: '接口不存在', code: 'NOT_FOUND' }, 'unavailable'],
    [501, {}, 'unavailable'],
    [500, { error: 'boom' }, 'error'],
    [403, { error: 'no', code: 'FORBIDDEN' }, 'error'],
  ] as const) {
    store().reset();
    setOrgAdapter(createHttpOrgAdapter(answer(status, body), true));
    await store().load();
    assert.equal(store().status, want, String(status));
    assert.equal((await store().save(requestOf(createFakeOrg().snapshot()))).ok, false);
  }
  store().reset();
  setOrgAdapter(createHttpOrgAdapter(() => Promise.reject(new TypeError('Failed to fetch')), true));
  await store().load();
  assert.equal(store().status, 'error');
});

test('org: a save shows only after the answer, a conflict loads the newest, a failed refresh keeps the page', async () => {
  const fake = await ready();
  const before = store().org!;
  const pending = store().save(requestOf(before, { rules: { subtreeDispatch: true, reviewerOutranks: false } }));
  assert.equal(store().org, before, 'nothing optimistic');
  assert.equal((await pending).ok, true);
  assert.equal(store().org!.rules.subtreeDispatch, true);

  // Somebody else saves behind this page's back.
  const mine = store().org!;
  await fake.fetch('/api/org', { method: 'PUT', body: JSON.stringify(requestOf(mine, { rules: { subtreeDispatch: true, reviewerOutranks: true } })) });
  assert.deepEqual(await store().save(requestOf(mine)), { ok: false, reason: 'conflict' });
  assert.equal(store().org!.rules.reviewerOutranks, true);
  assert.equal(store().org!.revision, fake.snapshot().revision);

  setOrgAdapter(createHttpOrgAdapter(() => Promise.reject(new TypeError('x')), true));
  await store().load();
  assert.equal(store().status, 'ready');
  assert.ok(store().error);
});

test('org: enforcing with an unacknowledged error finding is refused with the findings', async () => {
  await ready();
  let org = store().org!;
  const nobody = { ...org.positions[4] }; // staff: no supervising, no reviewing
  const members = ['claude', 'codex', 'gemini'].map((agentId) => ({
    agentId, positionId: nobody.id, departmentId: null, reportsTo: null, personalDuty: '', limits: {},
  }));
  const both = await store().save(requestOf(org, { enforced: true, members }));
  assert.equal(!both.ok && both.reason === 'failed' && both.path, 'enforced', 'as in the kernel: never together with another change');
  assert.equal((await store().save(requestOf(org, { members }))).ok, true);
  org = store().org!;
  const refused = await store().save(requestOf(org, { enforced: true }));
  assert.equal(refused.ok, false);
  assert.equal(!refused.ok && refused.reason, 'notReady');
  const errors = !refused.ok && refused.reason === 'notReady' ? refused.diagnostics.filter((d) => d.severity === 'error') : [];
  assert.deepEqual(errors.map((d) => d.code), ['NO_SUPERVISOR_ELIGIBLE', 'NO_REVIEWER_PATH']);
  assert.equal(errors.every((d) => typeof d.digest === 'string' && d.digest.length > 0), true);
  assert.equal(store().org!.enforced, false);
  const done = await store().save(requestOf(org, { enforced: true, acknowledge: errors.map((d) => ({ code: d.code, digest: d.digest! })) }));
  assert.equal(done.ok, true);
  assert.equal(store().org!.enforced, true);
});

test('org: ORG_UPDATED replaces the snapshot, an older or malformed one does not, other events pass', async () => {
  await ready();
  const held = store().org!;
  const event = (org: OrgSnapshot): OrgServerEvent => ({ type: 'ORG_UPDATED', org });
  assert.equal(routeOrgEvent(event({ ...held, revision: held.revision + 2, enforced: true })), true);
  assert.equal(store().org!.enforced, true);
  assert.equal(routeOrgEvent(event({ ...held, enforced: false })), true);
  assert.equal(store().org!.enforced, true, 'an older revision is dropped');
  assert.equal(routeOrgEvent({ type: 'ORG_UPDATED' }), true);
  assert.equal(routeOrgEvent({ type: 'AGENTS_UPDATED' }), false);
  // The office store cannot be loaded under node (see world-events.test.ts): the hand-over is read from its source.
  assert.match(readFileSync(new URL('../src/store/useOfficeStore.ts', import.meta.url), 'utf8'), /if \(routeOrgEvent\(event\)\) return;/);
});

test('org: the fake service only on the page switch, by its exact words', () => {
  assert.equal(orgFixtureMode({ __AO_ORG_FIXTURE__: 'demo' }), 'demo');
  assert.equal(orgFixtureMode({ __AO_ORG_FIXTURE__: 'fresh' }), 'fresh');
  assert.equal(orgFixtureMode({ __AO_ORG_FIXTURE__: 'titles' }), 'titles');
  assert.equal(orgFixtureMode({ __AO_ORG_FIXTURE__: 'refusing' }), 'refusing');
  for (const v of [true, 1, 'yes', undefined]) assert.equal(orgFixtureMode({ __AO_ORG_FIXTURE__: v }), null);
  assert.equal(orgFixtureMode(undefined), null);
});

test('org: every badge has a name and a colour with 3:1 on both themes\' surfaces', () => {
  const css = readFileSync(new URL('../src/index.css', import.meta.url), 'utf8');
  const surfaces = [...css.matchAll(/--ao-bg-surface:\s*(#[0-9a-f]{6});/g)].map((m) => m[1]);
  assert.equal(surfaces.length, 2);
  assert.deepEqual(Object.keys(ORG_BADGE_COLOR), [...ORG_BADGES]);
  for (const badge of ORG_BADGES) {
    assert.ok(ORG_BADGE_NAME[badge]);
    for (const surface of surfaces) {
      const ratio = contrastRatio(hexToRgb(ORG_BADGE_COLOR[badge]), hexToRgb(surface));
      assert.ok(ratio >= 3, `${badge} on ${surface}: ${ratio.toFixed(2)}`);
    }
  }
});

test('org: damaged data is shown with its place, and only the user\'s click turns its limits off', async () => {
  const fake = createFakeOrg({ mode: 'demo' });
  const sent: string[] = [];
  let state: 'fine' | 'on' | 'off' = 'fine';
  let answer = 204;
  const damaged = (limits?: string) => new Response(JSON.stringify({ error: '组织架构的数据读不出来：职位“员工”的权限读不懂。', code: 'ORG_UNREADABLE', limits }), { status: 409 });
  setOrgAdapter(createHttpOrgAdapter((path, init) => {
    sent.push(`${init?.method ?? 'GET'} ${path}`);
    if (path === '/api/org/switch-off') {
      if (answer === 204) state = 'off';
      return Promise.resolve(answer === 204 ? new Response(null, { status: 204 }) : new Response(JSON.stringify({ error: '坏了' }), { status: answer }));
    }
    return state === 'fine' ? fake.fetch(path, init) : Promise.resolve(damaged(state));
  }, true));
  store().reset();
  await store().load();
  const held = store().org!;
  assert.deepEqual([store().status, store().unreadable], ['ready', null]);

  // A save that meets the damage takes the page that is not true any more away.
  state = 'on';
  const outcome = await store().save(requestOf(held));
  assert.equal(outcome.ok, false);
  assert.deepEqual([store().status, store().org, store().unreadable], ['error', null, 'on']);
  assert.match(store().error!.serverMessage!, /职位“员工”的权限读不懂/);
  await store().load();
  assert.equal(store().unreadable, 'on');
  assert.equal(sent.includes('POST /api/org/switch-off'), false, 'never by itself');
  // An answer that does not say it is taken for the worse, so the way out is there.
  const silent = await createHttpOrgAdapter(() => Promise.resolve(damaged()), true).getOrg();
  assert.equal(!silent.ok && silent.error.kind === 'failed' && silent.error.limits, 'on');

  answer = 500;
  assert.equal((await store().switchOff())?.serverMessage, '坏了');
  assert.equal(store().unreadable, 'on', 'nothing says it is off before it is');
  answer = 204;
  assert.equal(await store().switchOff(), null);
  assert.equal(store().unreadable, 'off');
  state = 'fine';
  await store().load();
  assert.deepEqual([store().status, store().unreadable, store().org!.revision], ['ready', null, held.revision]);
});

test('org: the page for damaged data says in words whether limits hold, and asks before it turns them off', () => {
  const page = readFileSync(new URL('../src/components/org/UnreadableOrg.tsx', import.meta.url), 'utf8');
  assert.match(page, /on \? ORG_TEXT\.unreadableOn : ORG_TEXT\.unreadableOff/);
  assert.match(page, /on \? Lock : LockOpen/, 'an icon of its own for each, not a colour');
  assert.equal(page.match(/switchOff\(apart\)/g)?.length, 1);
  assert.match(page, /const confirm = async \(\) => \{\s+setBusy\(true\);\s+const error = await switchOff\(apart\);/);
  assert.match(page, /onConfirm=\{\(\) => void confirm\(\)\}/);
  assert.equal(page.includes('useEffect'), false, 'nothing happens by looking at it');
});

test('org: data that was not reached this once is no damaged data, and what is on screen stays', async () => {
  const fake = createFakeOrg({ mode: 'demo' });
  let busy = true;
  setOrgAdapter(createHttpOrgAdapter((path, init) => busy
    ? Promise.resolve(new Response(JSON.stringify({ error: '没有读到', code: 'ORG_NOT_READ' }), { status: 409 }))
    : fake.fetch(path, init), true));
  store().reset();
  await store().load();
  assert.deepEqual([store().status, store().org, store().unreadable], ['error', null, null], 'no page that says it is damaged');
  assert.match(describeFailure('loadOrg', store().error!).headline, /这一刻没有读到/);
  busy = false;
  await store().load();
  const held = store().org;
  busy = true;
  await store().load();
  assert.deepEqual([store().status, store().org, store().unreadable], ['ready', held, null]);
});
