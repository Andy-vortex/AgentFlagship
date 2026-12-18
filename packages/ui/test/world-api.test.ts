import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import {
  WORLD_ERROR_CODES,
  WORLD_ROUTES,
  createHttpWorldAdapter,
  isWorldErrorCode,
  ledgerSearch,
  newRequestId,
  worldErrorCode,
  type WorldFetch,
} from '../src/world/api.ts';

function recorder(respond: (path: string, init?: RequestInit) => Response | Promise<Response>) {
  const calls: Array<{ path: string; method: string; body: unknown }> = [];
  const fetch: WorldFetch = async (path, init) => {
    calls.push({ path, method: init?.method ?? 'GET', body: typeof init?.body === 'string' ? JSON.parse(init.body) : undefined });
    return respond(path, init);
  };
  return { calls, fetch };
}

const json = (status: number, body: unknown) =>
  new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });

test('world api: the mirrored routes and codes match packages/shared/src/world.ts word for word', () => {
  // typecheck already pins them through `typeof`; this catches a drift even when only the tests run.
  const source = readFileSync(new URL('../../shared/src/world.ts', import.meta.url), 'utf8');
  for (const [name, route] of Object.entries(WORLD_ROUTES)) {
    assert.ok(source.includes(`${name}: { method: '${route.method}', path: '${route.path}' }`), name);
  }
  const block = source.slice(source.indexOf('export const WORLD_ERROR_CODES'), source.indexOf('] as const;'));
  assert.deepEqual([...block.matchAll(/'([A-Z_]+)'/g)].map((m) => m[1]), [...WORLD_ERROR_CODES]);
});

test('world api: each operation hits its route with its method, path parameters encoded', async () => {
  const { calls, fetch } = recorder(() => json(200, {}));
  const api = createHttpWorldAdapter(fetch);
  await api.getWorld();
  await api.updateWorldProfile({ displayName: '小屋', revision: 3 });
  await api.getCatalog();
  await api.updateMemberProfile('a/b c', { catchphrase: '好' });
  await api.equip('claude', 'head', 'own_0000000000000001');
  await api.unequip('claude', 'face');
  await api.getLedger({ agentId: 'claude', before: 40, limit: 20 });
  await api.purchase({ itemId: 'apparel.head.cap-blue', payer: { kind: 'treasury' }, requestId: 'abcdefgh' });
  assert.deepEqual(calls.map((c) => c.method + ' ' + c.path), [
    'GET /api/world',
    'PATCH /api/world/profile',
    'GET /api/world/catalog',
    'PATCH /api/world/members/a%2Fb%20c',
    'PUT /api/world/members/claude/equipment/head',
    'DELETE /api/world/members/claude/equipment/face',
    'GET /api/world/ledger?agentId=claude&before=40&limit=20',
    'POST /api/world/purchases',
  ]);
  assert.deepEqual(calls[1].body, { displayName: '小屋', revision: 3 });
  assert.deepEqual(calls[4].body, { ownedId: 'own_0000000000000001' });
  assert.equal(calls[5].body, undefined);
});

test('world api: ledger query string carries only the fields given', () => {
  assert.equal(ledgerSearch({}), '');
  assert.equal(ledgerSearch({ account: 'treasury' }), '?account=treasury');
  assert.equal(ledgerSearch({ before: 5 }), '?before=5');
});

test('world api: a contract code comes back as a world error with its status', async () => {
  const api = createHttpWorldAdapter(async () => json(409, { error: '余额 70，价格 120', code: 'INSUFFICIENT_FUNDS' }));
  const r = await api.purchase({ itemId: 'apparel.head.cap-blue', payer: { kind: 'treasury' }, requestId: 'abcdefgh' });
  assert.deepEqual(r, { ok: false, error: { kind: 'world', status: 409, code: 'INSUFFICIENT_FUNDS', message: '余额 70，价格 120' } });
  assert.equal(r.ok ? null : worldErrorCode(r.error), 'INSUFFICIENT_FUNDS');
});

test('world api: a 404 with a world code is that code, not "unavailable"', async () => {
  const api = createHttpWorldAdapter(async () => json(404, { error: '没有这个成员', code: 'MEMBER_NOT_FOUND' }));
  const r = await api.updateMemberProfile('ghost', {});
  assert.equal(!r.ok && r.error.kind, 'world');
});

test('world api: an old kernel (plain 404, or 501) reads as unavailable', async () => {
  for (const res of [() => new Response('404 Not Found', { status: 404 }), () => json(404, { error: 'Not Found' }), () => json(501, { error: 'x' })]) {
    const r = await createHttpWorldAdapter(async () => res()).getWorld();
    assert.equal(!r.ok && r.error.kind, 'unavailable');
  }
});

test('world api: other failures are http errors; an unknown code is kept as text', async () => {
  const r1 = await createHttpWorldAdapter(async () => json(500, { error: 'boom', code: 'SOMETHING_NEW' })).getWorld();
  assert.deepEqual(!r1.ok && r1.error, { kind: 'http', status: 500, code: 'SOMETHING_NEW', message: 'boom' });
  const r2 = await createHttpWorldAdapter(async () => new Response('denied', { status: 403 })).getWorld();
  assert.deepEqual(!r2.ok && r2.error, { kind: 'http', status: 403, message: 'HTTP 403' });
  const r3 = await createHttpWorldAdapter(async () => new Response('not json', { status: 200 })).getWorld();
  assert.equal(!r3.ok && r3.error.kind, 'http');
});

test('world api: a rejected fetch is a network error and never throws', async () => {
  const r = await createHttpWorldAdapter(async () => { throw new TypeError('Failed to fetch'); }).getWorld();
  assert.deepEqual(!r.ok && r.error, { kind: 'network', message: 'Failed to fetch' });
});

test('world api: the default fetch refuses to run without a kernel session, as a network error', async () => {
  const r = await createHttpWorldAdapter().getWorld();
  assert.equal(!r.ok && r.error.kind, 'network');
});

test('world api: request ids fit the contract and differ', () => {
  const ids = new Set(Array.from({ length: 50 }, newRequestId));
  assert.equal(ids.size, 50);
  for (const id of ids) assert.match(id, /^[A-Za-z0-9_-]{8,64}$/);
  assert.equal(isWorldErrorCode('ALREADY_OWNED'), true);
  assert.equal(isWorldErrorCode('NOPE'), false);
  assert.equal(isWorldErrorCode(undefined), false);
});
