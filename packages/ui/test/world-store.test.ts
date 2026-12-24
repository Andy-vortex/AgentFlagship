import assert from 'node:assert/strict';
import test from 'node:test';
import type { WorldSnapshot } from '@agent-office/shared';
import type { WorldAdapter, WorldResult } from '../src/world/api.ts';
import type { FixtureWorldOptions } from '../src/world/fixture.ts';
import type { LedgerAnnouncement } from '../src/world/store.ts';
import { createHttpWorldAdapter, setWorldAdapter } from '../src/world/api.ts';
import { createFixtureWorld } from '../src/world/fixture.ts';
import { purchaseIntentKey, subscribeLedgerAppended, subscribeWorldLooks, useWorldStore } from '../src/world/store.ts';
import { routeWorldEvent } from '../src/world/events.ts';

const store = () => useWorldStore.getState();
const A = { kind: 'member' as const, agentId: 'a' };

function install(options: FixtureWorldOptions = {}, override: Partial<WorldAdapter> = {}) {
  store().reset();
  const fx = createFixtureWorld({ seed: false, agents: ['a', 'b'], now: () => 1000, ...options });
  const api = createHttpWorldAdapter(fx.fetch);
  setWorldAdapter({ ...api, subscribe: fx.subscribe, ...override });
  return { fx, api };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((r) => { resolve = r; });
  return { promise, resolve };
}

function listen() {
  const seen: LedgerAnnouncement[] = [];
  const stop = subscribeLedgerAppended((a) => seen.push(a));
  return { seen, stop };
}

// ---- loading and unavailability ---------------------------------------------------------

test('store: load fetches the snapshot once even when asked twice', async () => {
  const { fx } = install();
  fx.paySalaries('run-1', [{ taskId: 't', agentId: 'a', baseTier: 3 }]);
  assert.equal(store().status, 'idle');
  const p1 = store().load();
  const p2 = store().load();
  assert.equal(p1, p2);
  assert.equal(store().status, 'loading');
  await p1;
  assert.equal(fx.requests.filter((r) => r.path === '/api/world').length, 1);
  assert.equal(store().status, 'ready');
  assert.equal(store().world?.displayName, '我的办公室');
  assert.deepEqual(store().balances, { treasury: 60, members: { a: 240 } });
  assert.deepEqual(Object.keys(store().members).sort(), ['a', 'b']);
});

test('store: a kernel without world routes (404) makes the world unavailable, quietly', async () => {
  const { fx } = install();
  fx.setUnavailable(404);
  await store().load();
  assert.equal(store().status, 'unavailable');
  assert.equal(store().error?.kind, 'unavailable');
  const before = fx.requests.length;
  routeWorldEvent({ type: 'WORLD_PROFILE_UPDATED', world: { displayName: 'x', revision: 9, updatedAt: 0, economyStartedAt: 0 } } as never);
  assert.equal(store().world, null, 'events are ignored');
  const rename = await store().renameWorld('新名字');
  assert.equal(!rename.ok && rename.error.kind, 'unavailable');
  const buy = await store().purchase('apparel.head.cap-blue', A);
  assert.equal(!buy.ok && buy.error.kind, 'unavailable');
  assert.equal((await store().equip('a', 'head', 'own_0000000000000001')).ok, false);
  assert.equal((await store().updateMemberProfile('a', { catchphrase: 'x' })).ok, false);
  await store().loadLedger();
  await store().loadCatalog();
  assert.equal(fx.requests.length, before, 'nothing else is asked of an old kernel');
});

test('store: 501 is unavailable too; a later reconnect to a kernel with world routes recovers', async () => {
  const { fx } = install();
  fx.setUnavailable(501);
  store().connectionChanged('connected');
  await store().load();
  assert.equal(store().status, 'unavailable');
  fx.setUnavailable(null);
  store().connectionChanged('disconnected');
  store().connectionChanged('connecting');
  store().connectionChanged('connected');
  assert.equal(store().status, 'unavailable', 'no flash of a loading state');
  await store().load();
  assert.equal(store().status, 'ready');
});

test('store: a failed first load is an error; a failed refresh keeps the data on screen', async () => {
  const { fx } = install();
  fx.failNext('getWorld', 'before');
  await store().load();
  assert.equal(store().status, 'error');
  assert.equal(store().error?.kind, 'network');
  await store().load();
  assert.equal(store().status, 'ready');
  assert.equal(store().error, null);
  fx.setCorrupt(true);
  await store().load();
  assert.equal(store().status, 'ready');
  const err = store().error;
  assert.equal(err?.kind === 'world' ? err.code : null, 'WORLD_LEDGER_CORRUPT');
  assert.ok(store().world);
});

test('store: the catalog loads once and reloads when the snapshot names another version', async () => {
  let version = 'fixture.1';
  const { fx, api } = install({}, {
    getWorld: async () => {
      const r = await api.getWorld();
      return r.ok ? { ok: true, value: { ...r.value, catalogVersion: version } } : r;
    },
  });
  await store().load();
  await store().loadCatalog();
  await store().loadCatalog();
  assert.equal(fx.requests.filter((r) => r.path === '/api/world/catalog').length, 1);
  assert.equal(store().catalog?.currency.name, '金币');
  version = 'fixture.2';
  await store().load();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(fx.requests.filter((r) => r.path === '/api/world/catalog').length, 2);
});

// ---- events against snapshots -------------------------------------------------------------

test('store: an event that arrives before the snapshot answer is applied over it', async () => {
  const gate = deferred<WorldResult<WorldSnapshot>>();
  const { fx, api } = install({ eventDelivery: 'manual' }, { getWorld: () => gate.promise });
  const old = await api.getWorld(); // the snapshot as the kernel read it
  const loading = store().load();
  await api.updateWorldProfile({ displayName: '后改的' });
  fx.paySalaries('run-1', [{ taskId: 't', agentId: 'a', baseTier: 2 }]);
  fx.flushEvents();
  assert.equal(store().pending.length, 2);
  gate.resolve(old);
  await loading;
  assert.equal(store().world?.displayName, '后改的');
  assert.deepEqual(store().balances, { treasury: 40, members: { a: 160 } });
});

test('store: the same event delivered twice, and after the snapshot that holds it, counts once', async () => {
  const { fx } = install({ eventDelivery: 'manual' });
  await store().load();
  await store().loadLedger();
  const { seen, stop } = listen();
  fx.paySalaries('run-1', [{ taskId: 't', agentId: 'a', baseTier: 1 }]);
  const event = fx.emitted[0];
  routeWorldEvent(event);
  routeWorldEvent(event);
  await store().load();
  routeWorldEvent(event);
  stop();
  assert.deepEqual(store().balances, { treasury: 20, members: { a: 80 } });
  assert.equal(store().ledgers.all.entries.length, 1);
  assert.equal(seen.length, 1, 'announced once');
});

test('store: a reconnect refetches the snapshot and the ledger page; missed entries are not announced', async () => {
  const { fx } = install({ eventDelivery: 'manual' });
  store().connectionChanged('connected');
  await store().load();
  await store().loadLedger();
  const { seen, stop } = listen();
  store().connectionChanged('disconnected');
  fx.paySalaries('run-1', [{ taskId: 't', agentId: 'b', baseTier: 3 }]);
  await createHttpWorldAdapter(fx.fetch).updateMemberProfile('b', { displayName: '小王' });
  fx.emitted.length = 0; // these events never reach this client
  store().connectionChanged('connecting');
  store().connectionChanged('connected');
  await store().load();
  await new Promise((r) => setTimeout(r, 0));
  stop();
  assert.equal(store().members.b.displayName, '小王');
  assert.deepEqual(store().balances, { treasury: 60, members: { b: 240 } });
  assert.deepEqual(store().ledgers.all.entries.map((e) => e.id), [1]);
  assert.equal(seen.length, 0);
});

test('store: the first connection does not count as a reconnect', async () => {
  const { fx } = install();
  await store().load();
  store().connectionChanged('disconnected');
  store().connectionChanged('connecting');
  store().connectionChanged('connected');
  store().connectionChanged('connected');
  assert.equal(fx.requests.length, 1, 'only the first load');
  store().connectionChanged('disconnected');
  store().connectionChanged('connected');
  await store().load();
  assert.equal(fx.requests.length, 2, 'a real reconnect refetches');
});

// ---- profile writes -----------------------------------------------------------------------

test('store rename: optimistic at once, the kernel copy after', async () => {
  install();
  await store().load();
  const p = store().renameWorld('  小屋  ');
  assert.equal(store().world?.displayName, '小屋');
  assert.equal(store().world?.revision, 1);
  assert.deepEqual(await p, { ok: true });
  assert.deepEqual([store().world?.displayName, store().world?.revision], ['小屋', 2]);
});

test('store rename: a refused name rolls back; a network failure rolls back', async () => {
  const { fx } = install();
  await store().load();
  const bad = await store().renameWorld('x'.repeat(30));
  assert.equal(!bad.ok && bad.error.kind === 'world' && bad.error.code, 'INVALID_WORLD_PROFILE');
  assert.equal(store().world?.displayName, '我的办公室');
  fx.failNext('updateWorldProfile', 'before');
  const lost = await store().renameWorld('小屋');
  assert.equal(!lost.ok && lost.error.kind, 'network');
  assert.equal(store().world?.displayName, '我的办公室');
});

test('store rename: a revision conflict keeps the draft and loads the newer baseline', async () => {
  const { fx, api } = install({ eventDelivery: 'manual' });
  await store().load();
  await api.updateWorldProfile({ displayName: '别人改的' }); // its event is not delivered
  const r = await store().renameWorld('我改的');
  assert.equal(r.ok, false);
  assert.ok(!r.ok && r.conflict);
  assert.equal(!r.ok && r.draft, '我改的');
  assert.deepEqual([store().world?.displayName, store().world?.revision], ['别人改的', 2]);
  assert.equal(fx.requests.filter((q) => q.path === '/api/world').length, 2);
  const sent = fx.requests.find((q) => q.method === 'PATCH' && (q.body as { displayName: string }).displayName === '我改的');
  assert.equal((sent?.body as { revision: number }).revision, 1);
});

test('store member profile: optimistic, sends the revision, conflict and rollback', async () => {
  const { api } = install({ eventDelivery: 'manual' });
  await store().load();
  const p = store().updateMemberProfile('a', { displayName: ' 小林 ', catchphrase: '好' });
  assert.equal(store().members.a.displayName, '小林');
  assert.deepEqual(await p, { ok: true });
  assert.equal(store().members.a.revision, 1);
  const bad = await store().updateMemberProfile('a', { toneText: 'x'.repeat(61) });
  assert.equal(!bad.ok && bad.error.kind === 'world' && bad.error.code, 'INVALID_MEMBER_PROFILE');
  assert.equal(store().members.a.toneText, '');
  await api.updateMemberProfile('a', { catchphrase: '别人的' });
  const conflict = await store().updateMemberProfile('a', { catchphrase: '我的' });
  assert.ok(!conflict.ok && conflict.conflict);
  assert.deepEqual(!conflict.ok && conflict.draft, { catchphrase: '我的' });
  assert.equal(store().members.a.catchphrase, '别人的');
  const ghost = await store().updateMemberProfile('ghost', { catchphrase: 'x' });
  assert.equal(!ghost.ok && ghost.error.kind === 'world' && ghost.error.code, 'MEMBER_NOT_FOUND');
});

test('store member profile: a habit goes out trimmed; one over the limit is refused here, no request sent', async () => {
  const sent: unknown[] = [];
  const { api } = install({}, {});
  setWorldAdapter({ ...api, updateMemberProfile: (id, body) => { sent.push(body.habit); return api.updateMemberProfile(id, body); } });
  await store().load();
  const long = await store().updateMemberProfile('a', { habit: '泡'.repeat(21) });
  assert.equal(!long.ok && long.error.kind === 'world' && long.error.code, 'INVALID_MEMBER_PROFILE');
  assert.deepEqual(sent, []);
  assert.deepEqual(await store().updateMemberProfile('a', { habit: ' 爱泡茶 ' }), { ok: true });
  assert.deepEqual(sent, ['爱泡茶']);
  assert.equal(store().members.a.habit, '爱泡茶');
});

test('store member profile: an event newer than the optimistic copy is not rolled back over', async () => {
  const { fx, api } = install({ eventDelivery: 'manual' });
  await store().load();
  fx.failNext('updateMemberProfile', 'before');
  const p = store().updateMemberProfile('a', { catchphrase: '我的' });
  await api.updateMemberProfile('a', { catchphrase: '别处来的' });
  fx.flushEvents();
  const r = await p;
  assert.equal(r.ok, false);
  assert.equal(store().members.a.catchphrase, '别处来的');
});

// ---- equipment ----------------------------------------------------------------------------

test('store equip: optimistic with the catalog asset key, rollback on refusal, unequip', async () => {
  const { fx } = install();
  fx.paySalaries('run-1', [{ taskId: 't1', agentId: 'a', baseTier: 3 }, { taskId: 't2', agentId: 'b', baseTier: 3 }]);
  await store().load();
  await store().loadCatalog();
  const cap = await store().purchase('apparel.head.cap-blue', A);
  assert.ok(cap.ok);
  const ownedId = cap.ok ? cap.response.owned.id : '';
  const p = store().equip('a', 'head', ownedId);
  assert.equal(store().members.a.equipment.head?.assetKey, 'head.cap.blue', 'drawn before the answer');
  const r = await p;
  assert.ok(r.ok);
  assert.equal(store().members.a.equipment.head?.ownedId, ownedId);
  const wrong = await store().equip('b', 'head', ownedId);
  assert.equal(!wrong.ok && wrong.error.kind === 'world' && wrong.error.code, 'NOT_OWNER');
  assert.equal(store().members.b.equipment.head, undefined);
  fx.failNext('unequip', 'before');
  const lost = await store().unequip('a', 'head');
  assert.equal(!lost.ok && lost.error.kind, 'network');
  assert.equal(store().members.a.equipment.head?.ownedId, ownedId, 'rolled back');
  assert.ok((await store().unequip('a', 'head')).ok);
  assert.equal(store().members.a.equipment.head, undefined);
});

// ---- purchases ------------------------------------------------------------------------------

test('store purchase: balances change only with the kernel answer; one request for a double click', async () => {
  const { fx } = install({ eventDelivery: 'manual' });
  fx.paySalaries('run-1', [{ taskId: 't', agentId: 'a', baseTier: 3 }]);
  await store().load();
  await store().loadLedger();
  const p1 = store().purchase('apparel.head.cap-blue', A);
  const p2 = store().purchase('apparel.head.cap-blue', A);
  assert.equal(p1, p2);
  assert.equal(store().balances.members.a, 240, 'nothing is deducted in advance');
  assert.equal(store().purchases[purchaseIntentKey('apparel.head.cap-blue', A)]?.inFlight, true);
  const r = await p1;
  assert.ok(r.ok && !r.duplicate);
  assert.equal(fx.requests.filter((q) => q.method === 'POST').length, 1);
  assert.equal(store().balances.members.a, 180);
  assert.equal(store().inventory.length, 1);
  assert.equal(store().ledgers.all.entries[0].kind, 'purchase');
  assert.equal(store().purchases[purchaseIntentKey('apparel.head.cap-blue', A)], undefined);
  // The event for the same purchase arrives afterwards: nothing doubles.
  fx.flushEvents();
  assert.equal(store().inventory.length, 1);
  assert.equal(store().ledgers.all.entries.filter((e) => e.kind === 'purchase').length, 1);
  assert.equal(store().balances.members.a, 180);
});

test('store purchase: a refusal is final and the next attempt gets a new request id', async () => {
  const { fx } = install();
  await store().load();
  const r = await store().purchase('apparel.head.cap-blue', A);
  assert.equal(!r.ok && r.error.kind === 'world' && r.error.code, 'INSUFFICIENT_FUNDS');
  assert.equal(!r.ok && r.retryable, false);
  assert.equal(store().purchases[purchaseIntentKey('apparel.head.cap-blue', A)], undefined);
  await store().purchase('apparel.head.cap-blue', A);
  const ids = fx.requests.filter((q) => q.method === 'POST').map((q) => (q.body as { requestId: string }).requestId);
  assert.equal(ids.length, 2);
  assert.notEqual(ids[0], ids[1]);
});

test('store purchase: a network failure keeps the request id; the retry uses it', async () => {
  const { fx } = install();
  fx.paySalaries('run-1', [{ taskId: 't', agentId: 'a', baseTier: 3 }]);
  await store().load();
  fx.failNext('purchase', 'before');
  const first = await store().purchase('apparel.head.cap-blue', A);
  assert.ok(!first.ok && first.retryable);
  const intent = store().purchases[purchaseIntentKey('apparel.head.cap-blue', A)];
  assert.deepEqual([intent?.inFlight, intent?.requestId], [false, !first.ok && first.requestId]);
  const second = await store().purchase('apparel.head.cap-blue', A);
  assert.ok(second.ok && !second.duplicate);
  const ids = fx.requests.filter((q) => q.method === 'POST').map((q) => (q.body as { requestId: string }).requestId);
  assert.equal(ids[0], ids[1]);
  assert.equal(store().balances.members.a, 180);
});

test('store purchase: lost answer after the commit, the live event shows it: bought, nothing counts twice', async () => {
  const { fx } = install();
  fx.paySalaries('run-1', [{ taskId: 't', agentId: 'a', baseTier: 3 }]);
  await store().load();
  await store().loadLedger();
  const { seen, stop } = listen();
  fx.failNext('purchase', 'after');
  const first = await store().purchase('apparel.head.cap-blue', A);
  // The commit's event came over the socket anyway, with this purchase's request id (B15 review round 3, N3).
  assert.ok(first.ok && first.confirmedLater, 'the ledger shows it: bought');
  assert.equal(store().balances.members.a, 180);
  assert.equal(store().purchases[purchaseIntentKey('apparel.head.cap-blue', A)], undefined);
  fx.paySalaries('run-2', [{ taskId: 't', agentId: 'a', baseTier: 1 }]);
  stop();
  assert.equal(store().balances.members.a, 260);
  assert.equal(store().inventory.length, 1);
  assert.equal(store().ledgers.all.entries.filter((e) => e.kind === 'purchase').length, 1);
  assert.deepEqual(seen.map((a) => a.entries.map((e) => e.kind)), [['purchase'], ['salary']], 'each entry announced once');
});

test('store purchase: lost answer after the commit, nothing seen yet: the retry is a duplicate and nothing counts twice', async () => {
  // Events held back and the ledger reread failing: the result stays unknown until the retry.
  const { fx } = install({ eventDelivery: 'manual' });
  fx.paySalaries('run-1', [{ taskId: 't', agentId: 'a', baseTier: 3 }]);
  await store().load();
  fx.failNext('purchase', 'after');
  fx.failNext('getLedger', 'before');
  const first = await store().purchase('apparel.head.cap-blue', A);
  assert.ok(!first.ok && first.retryable && first.unknown);
  await store().load();
  // Someone pays a salary meanwhile, so the duplicate answer's balances are now old.
  fx.paySalaries('run-2', [{ taskId: 't', agentId: 'a', baseTier: 1 }]);
  await store().load();
  assert.equal(store().balances.members.a, 260);
  const retry = await store().purchase('apparel.head.cap-blue', A);
  assert.ok(retry.ok && retry.duplicate, 'a duplicate is a success');
  assert.equal(store().balances.members.a, 260, 'the duplicate answer does not roll balances back');
  assert.equal(store().inventory.length, 1);
  assert.equal(store().purchases[purchaseIntentKey('apparel.head.cap-blue', A)], undefined);
});

test('store purchase: treasury purchases, and a locked item comes back as ITEM_LOCKED', async () => {
  const { fx } = install();
  fx.paySalaries('run-1', Array.from({ length: 30 }, (_, i) => ({ taskId: 't' + i, agentId: 'a', baseTier: 3 as const })));
  await store().load();
  const T = { kind: 'treasury' as const };
  const locked = await store().purchase('room.expansion-2', T);
  assert.equal(!locked.ok && locked.error.kind === 'world' && locked.error.code, 'ITEM_LOCKED');
  const sofa = await store().purchase('furniture.sofa', T);
  assert.ok(sofa.ok);
  assert.equal(store().balances.treasury, 1800 - 600);
  assert.equal(store().inventory[0].owner, 'treasury');
});

// ---- ledger --------------------------------------------------------------------------------

test('store ledger: pages, live entries on top of matching views, errors kept per view', async () => {
  const { fx } = install();
  fx.paySalaries('run-1', [1, 2, 3, 4, 5].map((i) => ({ taskId: 't' + i, agentId: i % 2 ? 'a' : 'b', baseTier: 1 as const })));
  await store().load();
  await store().loadLedger({ limit: 2 });
  assert.deepEqual(store().ledgers.all.entries.map((e) => e.id), [5, 4]);
  await store().loadMoreLedger({ limit: 2 });
  await store().loadMoreLedger({ limit: 2 });
  assert.deepEqual([store().ledgers.all.entries.map((e) => e.id), store().ledgers.all.nextBefore], [[5, 4, 3, 2, 1], null]);
  await store().loadMoreLedger({ limit: 2 });
  await store().loadLedger({ agentId: 'b' });
  assert.deepEqual(store().ledgers['agent:b'].entries.map((e) => e.id), [4, 2]);
  fx.paySalaries('run-2', [{ taskId: 'x', agentId: 'a', baseTier: 1 }]);
  assert.deepEqual(store().ledgers.all.entries[0].id, 6);
  assert.deepEqual(store().ledgers['agent:b'].entries.map((e) => e.id), [4, 2]);
  fx.failNext('getLedger', 'before');
  await store().loadLedger({ account: 'treasury' });
  assert.equal(store().ledgers.treasury.status, 'error');
  assert.equal(store().ledgers.all.status, 'ready');
});

// ---- announcements -------------------------------------------------------------------------

test('store announcements: one salary event with several entries is one announcement', async () => {
  const { fx } = install();
  await store().load();
  const { seen, stop } = listen();
  fx.paySalaries('run-1', [{ taskId: 't1', agentId: 'a', baseTier: 3 }, { taskId: 't2', agentId: 'b', baseTier: 1 }]);
  stop();
  assert.equal(seen.length, 1);
  assert.deepEqual(seen[0].entries.map((e) => [e.agentId, e.memberDelta, e.treasuryDelta]), [['a', 240, 60], ['b', 80, 20]]);
  assert.equal(seen[0].source, 'event');
});

// ---- contract rulings of world/types 55e62c3 ------------------------------------------------

test('store text rule: refused locally like the kernel (no request), trimmed text goes out', async () => {
  const { fx } = install();
  await store().load();
  const before = fx.requests.length;
  const blank = await store().renameWorld('   ');
  assert.equal(!blank.ok && blank.error.kind === 'world' && blank.error.code, 'INVALID_WORLD_PROFILE');
  assert.equal(!blank.ok && blank.error.message, '不能为空');
  assert.equal(!blank.ok && blank.draft, '   ');
  const long = await store().updateMemberProfile('a', { catchphrase: 'x'.repeat(21) });
  assert.equal(!long.ok && long.error.kind === 'world' && long.error.code, 'INVALID_MEMBER_PROFILE');
  const lines = await store().updateMemberProfile('a', { displayName: '小\n林' });
  assert.equal(!lines.ok && lines.error.message, '不能包含换行或不可见的控制字符');
  assert.equal(fx.requests.length, before, 'nothing sent');
  assert.equal(store().members.a.catchphrase, '', 'nothing shown either');
  assert.ok((await store().renameWorld('  ' + 'x'.repeat(24) + '  ')).ok, '24 characters after trimming is fine');
  assert.ok((await store().updateMemberProfile('a', { displayName: ' 小林 ', toneText: ' 温和 ', catchphrase: '  ' })).ok);
  const sent = fx.requests.filter((q) => q.method === 'PATCH').map((q) => q.body);
  assert.deepEqual(sent, [
    { displayName: 'x'.repeat(24), revision: 1 },
    { displayName: '小林', toneText: '温和', catchphrase: '', revision: 0 },
  ]);
  assert.deepEqual([store().world?.displayName, store().members.a.displayName, store().members.a.toneText], ['x'.repeat(24), '小林', '温和']);
});

test('store equip: the kernel bumps the revision; an older copy arriving afterwards is ignored', async () => {
  const { fx } = install({ eventDelivery: 'manual' });
  fx.paySalaries('run-1', [{ taskId: 't', agentId: 'a', baseTier: 3 }]);
  await store().load();
  await store().loadCatalog();
  const cap = await store().purchase('apparel.head.cap-blue', A);
  const ownedId = cap.ok ? cap.response.owned.id : '';
  assert.ok((await store().equip('a', 'head', ownedId)).ok);
  assert.equal(store().members.a.revision, 1);
  assert.ok((await store().unequip('a', 'head')).ok);
  assert.equal(store().members.a.revision, 2);
  fx.flushEvents(); // the equip event (revision 1) and the unequip event (revision 2), late
  assert.equal(store().members.a.equipment.head, undefined, 'the late equip event does not put the cap back');
  assert.equal(store().members.a.revision, 2);
});

test('store reconnect: ledger views refetch only when the snapshot ledgerHead is past what is held', async () => {
  const { fx } = install({ eventDelivery: 'manual' });
  fx.paySalaries('run-1', [{ taskId: 't', agentId: 'a', baseTier: 1 }]);
  store().connectionChanged('connected');
  await store().load();
  await store().loadLedger();
  const ledgerCalls = () => fx.requests.filter((q) => q.path.startsWith('/api/world/ledger')).length;
  assert.equal(ledgerCalls(), 1);
  // Reconnect with nothing new: the snapshot's ledgerHead (1) is what the view already holds.
  store().connectionChanged('disconnected');
  store().connectionChanged('connected');
  await store().load();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(ledgerCalls(), 1, 'not behind: no ledger request');
  assert.equal(store().ledgerHead, 1);
  // Reconnect after a missed payroll: ledgerHead 2 > 1, the view is behind.
  store().connectionChanged('disconnected');
  fx.paySalaries('run-2', [{ taskId: 't', agentId: 'b', baseTier: 1 }]);
  store().connectionChanged('connected');
  await store().load();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(ledgerCalls(), 2);
  assert.deepEqual(store().ledgers.all.entries.map((e) => e.id), [2, 1]);
  assert.equal(store().ledgerHead, 2);
  // The missed events, delivered late after all, change nothing.
  const balances = store().balances;
  fx.flushEvents();
  assert.equal(store().balances, balances);
});

test('store looks: profiles and catalog go to the 3D look registry now and on every change', async () => {
  const { fx } = install();
  fx.paySalaries('run-1', [{ taskId: 't', agentId: 'a', baseTier: 3 }]);
  const calls: Array<{ ids: string[]; catalog: number | undefined }> = [];
  const look = (profiles: Array<{ agentId: string }>, catalog?: unknown[]) => { calls.push({ ids: profiles.map((p) => p.agentId).sort(), catalog: catalog?.length }); };
  const early = subscribeWorldLooks(look);
  assert.equal(calls.length, 0, 'nothing before the world loads');
  await store().load();
  assert.deepEqual(calls.at(-1), { ids: ['a', 'b'], catalog: undefined });
  await store().loadCatalog();
  assert.ok((calls.at(-1)?.catalog ?? 0) > 0);
  const n = calls.length;
  await store().updateMemberProfile('a', { characterKey: 'character.male-b' });
  assert.ok(calls.length > n, 'a profile change is passed on');
  const m = calls.length;
  await store().loadLedger();
  assert.equal(calls.length, m, 'ledger changes are not');
  early();
  const late: unknown[] = [];
  const stop = subscribeWorldLooks((p) => late.push(p));
  assert.equal(late.length, 1, 'a late subscriber gets the current profiles at once');
  stop();
});
