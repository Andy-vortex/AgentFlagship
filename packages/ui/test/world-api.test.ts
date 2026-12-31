import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import * as shared from '@agent-office/shared/world';
import {
  WORLD_ERROR_CODES,
  WORLD_ROUTES,
  createHttpWorldAdapter,
  describeWorldFailure,
  worldKernelError,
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

test('world api: routes and codes are the shared constants themselves, not a copy', () => {
  assert.equal(WORLD_ROUTES, shared.WORLD_ROUTES);
  assert.equal(WORLD_ERROR_CODES, shared.WORLD_ERROR_CODES);
  for (const file of ['api.ts', 'fixture.ts', 'store.ts', 'model.ts', 'events.ts']) {
    const source = readFileSync(new URL('../src/world/' + file, import.meta.url), 'utf8');
    assert.doesNotMatch(source, /'\/api\/world[^']*'/, file + ' spells a world route by hand');
    assert.doesNotMatch(source, /export const WORLD_(ROUTES|ERROR_CODES)\b/, file + ' defines its own copy');
  }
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
  await api.placeFurniture('own_0000000000000002', { col: 1, row: 2, rotation: 90, revision: 4 });
  await api.putAwayFurniture('own_0000000000000002', 5);
  await api.chooseDecor('floor', 'own_0000000000000003', 6);
  await api.clearDecor('floor', 7);
  assert.deepEqual(calls.map((c) => c.method + ' ' + c.path), [
    'GET /api/world',
    'PATCH /api/world/profile',
    'GET /api/world/catalog',
    'PATCH /api/world/members/a%2Fb%20c',
    'PUT /api/world/members/claude/equipment/head',
    'DELETE /api/world/members/claude/equipment/face',
    'GET /api/world/ledger?agentId=claude&before=40&limit=20',
    'POST /api/world/purchases',
    'PUT /api/world/layout/placements/own_0000000000000002',
    'DELETE /api/world/layout/placements/own_0000000000000002?revision=5',
    'PUT /api/world/layout/decor/floor',
    'DELETE /api/world/layout/decor/floor?revision=7',
  ]);
  assert.deepEqual(calls[1].body, { displayName: '小屋', revision: 3 });
  assert.deepEqual(calls[4].body, { ownedId: 'own_0000000000000001' });
  assert.equal(calls[5].body, undefined);
  assert.deepEqual(calls[8].body, { col: 1, row: 2, rotation: 90, revision: 4 });
  assert.equal(calls[9].body, undefined);
  assert.deepEqual(calls[10].body, { ownedId: 'own_0000000000000003', revision: 6 });
  assert.equal(calls[11].body, undefined);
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

test('world api: failures read with the office copy table (api/errors.ts)', () => {
  const funds = describeWorldFailure('purchaseItem', { kind: 'world', status: 409, code: 'INSUFFICIENT_FUNDS', message: '余额 70，价格 120' });
  assert.equal(funds.headline, '购买失败：余额不够：余额 70，价格 120');
  assert.ok(funds.known && funds.hint.length > 0);
  const conflict = describeWorldFailure('updateMemberProfile', { kind: 'world', status: 409, code: 'REVISION_CONFLICT', message: 'x' });
  assert.equal(conflict.headline, '保存成员资料失败：资料刚被改过，已载入最新版本');
  assert.equal(describeWorldFailure('loadWorld', { kind: 'network', message: 'Failed to fetch' }).headline, '加载小世界失败：连不上本地服务');
  assert.equal(describeWorldFailure('loadWorld', { kind: 'network', message: '仅可访问已连接的本地服务' }).headline, '加载小世界失败：还没有连上本地服务');
  assert.equal(describeWorldFailure('loadLedger', { kind: 'unavailable', status: 404, message: 'x' }).headline, '加载账本失败：当前本地服务没有小世界功能');
  assert.equal(worldKernelError({ kind: 'http', status: 500, message: 'boom' }).status, 500);
  for (const code of WORLD_ERROR_CODES) {
    const ui = describeWorldFailure('equipItem', { kind: 'world', status: 409, code, message: 'x' });
    assert.ok(ui.known, code + ' has copy in api/errors.ts');
    assert.match(ui.headline, /^换装失败：[\u4e00-\u9fff]/, code);
  }
});
