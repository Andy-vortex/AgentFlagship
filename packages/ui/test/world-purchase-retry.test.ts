// Review fixes of block B15 (review probe P1, P2): a purchase whose result is unknown keeps its request id
// (so a retry can never charge twice), across a page reload too; and two equips in flight that both fail
// leave the look as the kernel has it.
import assert from 'node:assert/strict';
import { afterEach, test } from 'node:test';
import type { WorldCatalogItem } from '@agent-office/shared';
import { createHttpWorldAdapter, setWorldAdapter, type WorldFetch } from '../src/world/api.ts';
import { createFixtureWorld, FIXTURE_CATALOG } from '../src/world/fixture.ts';
import { PURCHASE_INTENTS_KEY, purchaseIntentKey, useWorldStore } from '../src/world/store.ts';
import { purchaseFailure } from '../src/components/world/shopModel.ts';

const store = () => useWorldStore.getState();
const ME = { kind: 'member' as const, agentId: 'claude' };
const TREASURY = { kind: 'treasury' as const };

type Fixture = ReturnType<typeof createFixtureWorld>;
type Tamper = (path: string, res: Response) => Response | null;

/** The fake kernel behind the real client; `tamper` may replace one answer after the kernel ran (committed). */
/**
 * blind: the page sees nothing that would tell it a lost purchase went through (no events, the ledger does
 * not answer), so its result stays unknown until it is retried (review round 3, N3 settles it otherwise).
 */
async function install(options: { blind?: boolean } = {}): Promise<{ fx: Fixture; tamper: (t: Tamper | null) => void }> {
  store().reset();
  const fx = createFixtureWorld({ now: () => 1000 });
  fx.paySalaries('run-rich', Array.from({ length: 60 }, (_, i) => ({ taskId: 'r' + i, agentId: 'claude', baseTier: 3 as const })));
  let current: Tamper | null = null;
  const fetch: WorldFetch = async (path, init) => {
    if (options.blind && path.startsWith('/api/world/ledger')) return new Response(JSON.stringify({ error: 'unavailable' }), { status: 503 });
    const res = await fx.fetch(path, init);
    const replaced = current?.(path, res) ?? null;
    if (replaced) current = null;
    return replaced ?? res;
  };
  const http = createHttpWorldAdapter(fetch);
  setWorldAdapter(options.blind ? http : { ...http, subscribe: fx.subscribe });
  await store().load();
  await store().loadCatalog();
  return { fx, tamper: (t) => { current = t; } };
}

const purchaseIds = (fx: Fixture) => fx.requests.filter(r => r.path === '/api/world/purchases').map(r => (r.body as { requestId: string }).requestId);
const plants = (fx: Fixture) => fx.snapshot().inventory.filter(o => o.itemId === 'furniture.plant').length;
const snapshotsAfter = (fx: Fixture, n: number) => fx.requests.slice(n).filter(r => r.method === 'GET' && r.path === '/api/world').length;

/** A sessionStorage for the test (node has none): survives store().reset(), like a reloaded page. */
function fakeSessionStorage() {
  const data = new Map<string, string>();
  const storage = {
    getItem: (k: string) => data.get(k) ?? null,
    setItem: (k: string, v: string) => { data.set(k, String(v)); },
    removeItem: (k: string) => { data.delete(k); },
  };
  Object.defineProperty(globalThis, 'sessionStorage', { configurable: true, writable: true, value: storage });
  return data;
}

afterEach(() => {
  delete (globalThis as { sessionStorage?: unknown }).sessionStorage;
});

test('P1: a 5xx after the kernel committed is an unknown result: same request id on retry, charged once', async () => {
  const { fx, tamper } = await install({ blind: true });
  const treasury = fx.snapshot().balances.treasury;
  tamper((path) => (path === '/api/world/purchases' ? new Response(JSON.stringify({ error: 'boom' }), { status: 502 }) : null));
  const sent = fx.requests.length;
  const first = await store().purchase('furniture.plant', TREASURY);
  assert.equal(first.ok, false);
  if (!first.ok) {
    assert.equal(first.retryable, true, 'kept for a retry');
    assert.equal(first.unknown, true);
    const text = purchaseFailure(first.error, { item: FIXTURE_CATALOG.items.find(i => i.id === 'furniture.plant') as WorldCatalogItem, data: store(), payer: TREASURY, currency: '金币', unknown: true });
    assert.doesNotMatch(text.headline, /购买失败/);
    assert.match(text.headline, /不确定/);
    assert.match(text.detail ?? '', /不会重复扣钱/);
  }
  await new Promise(r => setTimeout(r, 0));
  assert.ok(snapshotsAfter(fx, sent) >= 1, 'the world snapshot is read again at once');
  const again = await store().purchase('furniture.plant', TREASURY);
  assert.ok(again.ok && again.duplicate, 'the kernel recognised the same purchase');
  const ids = purchaseIds(fx);
  assert.equal(ids.length, 2);
  assert.equal(ids[0], ids[1], 'same request id');
  assert.equal(plants(fx), 1, 'one plant');
  assert.equal(fx.snapshot().balances.treasury, treasury - 100, 'charged once');
});

test('P1: 200 with a body that cannot be read: same request id on retry, charged once', async () => {
  const { fx, tamper } = await install({ blind: true });
  const treasury = fx.snapshot().balances.treasury;
  tamper((path) => (path === '/api/world/purchases' ? new Response('<html>proxy</html>', { status: 200 }) : null));
  const first = await store().purchase('furniture.plant', TREASURY);
  assert.ok(!first.ok && first.retryable);
  assert.ok((await store().purchase('furniture.plant', TREASURY)).ok);
  const ids = purchaseIds(fx);
  assert.equal(ids[0], ids[1]);
  assert.equal(plants(fx), 1);
  assert.equal(fx.snapshot().balances.treasury, treasury - 100);
});

test('P1 seen: the live event shows the lost purchase, so it counts as bought at once, charged once (round 3, N3)', async () => {
  const { fx, tamper } = await install();
  const treasury = fx.snapshot().balances.treasury;
  tamper((path) => (path === '/api/world/purchases' ? new Response(JSON.stringify({ error: 'boom' }), { status: 502 }) : null));
  const first = await store().purchase('furniture.plant', TREASURY);
  assert.ok(first.ok && first.confirmedLater);
  assert.equal(store().purchases[purchaseIntentKey('furniture.plant', TREASURY)], undefined);
  assert.equal(purchaseIds(fx).length, 1);
  assert.equal(plants(fx), 1);
  assert.equal(fx.snapshot().balances.treasury, treasury - 100);
});

test('unknown results: network, 408, 429 and a 4xx without a world code keep the id; a clear refusal drops it', async () => {
  const { fx, tamper } = await install({ blind: true });
  for (const status of [408, 429, 400]) {
    tamper((path) => (path === '/api/world/purchases' ? new Response(JSON.stringify({ error: 'x' }), { status }) : null));
    const r = await store().purchase('apparel.head.cap-blue', ME);
    assert.ok(!r.ok && r.retryable, 'status ' + status);
  }
  const kept = store().purchases[purchaseIntentKey('apparel.head.cap-blue', ME)].requestId;
  assert.ok(kept);
  // The kernel's clear "no" (a 4xx with a world code): the next purchase is a new one, with a new id.
  const refused = await store().purchase('room.expansion-2', TREASURY);
  assert.ok(!refused.ok && !refused.retryable && !refused.unknown);
  assert.equal(store().purchases[purchaseIntentKey('room.expansion-2', TREASURY)], undefined);
  const refusedAgain = await store().purchase('room.expansion-2', TREASURY);
  assert.ok(!refusedAgain.ok);
  const ids = purchaseIds(fx);
  assert.notEqual(ids.at(-1), ids.at(-2), 'a new id after a clear refusal');
  // A clear answer for the kept one ends it.
  const done = await store().purchase('apparel.head.cap-blue', ME);
  assert.ok(done.ok);
  assert.equal(purchaseIds(fx).at(-1), kept);
  assert.equal(store().purchases[purchaseIntentKey('apparel.head.cap-blue', ME)], undefined);
});

test('a reloaded page (store rebuilt) still retries an unknown purchase with its first id; only safe fields are stored', async () => {
  const storage = fakeSessionStorage();
  const { fx, tamper } = await install({ blind: true });
  tamper((path) => (path === '/api/world/purchases' ? new Response('garbled', { status: 200 }) : null));
  assert.ok(!(await store().purchase('furniture.plant', TREASURY)).ok);
  const stored = JSON.parse(storage.get(PURCHASE_INTENTS_KEY) ?? '[]') as Array<Record<string, unknown>>;
  assert.equal(stored.length, 1);
  assert.deepEqual(Object.keys(stored[0]).sort(), ['at', 'itemId', 'payer', 'requestId']);
  // Reload: a fresh store reads the intents back.
  const keep = fx;
  store().reset();
  // Still blind after the reload (no events, no ledger): the intent is all it knows.
  setWorldAdapter(createHttpWorldAdapter(async (p, i) => (p.startsWith('/api/world/ledger') ? new Response('{}', { status: 503 }) : keep.fetch(p, i))));
  await store().load();
  assert.ok(store().purchases[purchaseIntentKey('furniture.plant', TREASURY)], 'intent read back');
  const again = await store().purchase('furniture.plant', TREASURY);
  assert.ok(again.ok && again.duplicate);
  const ids = purchaseIds(keep);
  assert.equal(ids[0], ids[1]);
  assert.equal(plants(keep), 1);
  assert.equal(JSON.parse(storage.get(PURCHASE_INTENTS_KEY) ?? '[]').length, 0, 'cleared after a clear answer');
});

test('stored intents are untrusted: malformed entries are dropped; no sessionStorage still works', async () => {
  const storage = fakeSessionStorage();
  storage.set(PURCHASE_INTENTS_KEY, JSON.stringify([
    { itemId: 'furniture.plant', payer: { kind: 'treasury' }, requestId: 'short', at: Date.now() },
    { itemId: '../x', payer: { kind: 'treasury' }, requestId: 'abcdefgh12345678', at: Date.now() },
    { itemId: 'furniture.plant', payer: { kind: 'member', agentId: 42 }, requestId: 'abcdefgh12345678', at: Date.now() },
    { itemId: 'furniture.plant', payer: { kind: 'treasury' }, requestId: 'abcdefgh12345678', at: 'x' },
    'nonsense',
    { itemId: 'furniture.sofa', payer: { kind: 'treasury' }, requestId: 'good-request-id-1', at: Date.now(), extra: '<script>' },
  ]));
  store().reset();
  assert.deepEqual(Object.keys(store().purchases), [purchaseIntentKey('furniture.sofa', TREASURY)]);
  assert.equal(store().purchases[purchaseIntentKey('furniture.sofa', TREASURY)].requestId, 'good-request-id-1');
  storage.set(PURCHASE_INTENTS_KEY, '{not json');
  store().reset();
  assert.deepEqual(store().purchases, {});
  // A storage that throws (private mode, quota): memory only, no error.
  Object.defineProperty(globalThis, 'sessionStorage', {
    configurable: true, writable: true,
    value: { getItem: () => { throw new Error('denied'); }, setItem: () => { throw new Error('denied'); }, removeItem: () => { throw new Error('denied'); } },
  });
  const { tamper } = await install({ blind: true });
  tamper((path) => (path === '/api/world/purchases' ? new Response('garbled', { status: 200 }) : null));
  assert.ok(!(await store().purchase('furniture.plant', TREASURY)).ok);
  assert.ok(store().purchases[purchaseIntentKey('furniture.plant', TREASURY)]);
});

test('the last purchase result waits in the store until the shop shows it', async () => {
  await install();
  assert.equal(store().lastPurchase, null);
  const r = await store().purchase('apparel.head.cap-blue', ME);
  assert.ok(r.ok);
  const last = store().lastPurchase;
  assert.ok(last && last.itemId === 'apparel.head.cap-blue' && last.outcome.ok);
  store().clearLastPurchase(last.seq);
  assert.equal(store().lastPurchase, null);
});

// ---- P2: equips in flight ----

async function twoItems(fx: Fixture) {
  const cap = await store().purchase('apparel.head.cap-blue', ME);
  const glasses = await store().purchase('apparel.face.glasses-round', ME);
  assert.ok(cap.ok && glasses.ok);
  void fx;
  return { cap: cap.response.owned.id, glasses: glasses.response.owned.id };
}

const worn = () => store().members.claude?.equipment ?? {};
const settle = () => new Promise(r => setTimeout(r, 0));

test('P2: two equips in flight, both refused: nothing stays on', async () => {
  const { fx } = await install();
  const { cap, glasses } = await twoItems(fx);
  fx.failNext('equip', 'before');
  fx.failNext('equip', 'before');
  const [a, b] = await Promise.all([store().equip('claude', 'head', cap), store().equip('claude', 'face', glasses)]);
  assert.ok(!a.ok && !b.ok);
  await settle();
  assert.equal(worn().head, undefined, 'head back');
  assert.equal(worn().face, undefined, 'face back');
});

/** Equips held until released by slot; the face slot is refused by the kernel (NOT_OWNER), the others go through. */
function gateEquips(fx: Fixture) {
  const api = createHttpWorldAdapter(fx.fetch);
  const gates = new Map<string, () => void>();
  setWorldAdapter({
    ...api, subscribe: fx.subscribe,
    equip: async (agentId, slot, ownedId) => {
      await new Promise<void>(r => gates.set(slot, r));
      if (slot === 'face') return { ok: false as const, error: { kind: 'world' as const, status: 409, code: 'NOT_OWNER' as const, message: 'x' } };
      return api.equip(agentId, slot, ownedId);
    },
  });
  return (slot: string) => gates.get(slot)?.();
}

test('P2: A succeeds, then B fails: A stays on, B goes', async () => {
  const { fx } = await install();
  const { cap, glasses } = await twoItems(fx);
  const release = gateEquips(fx);
  const a = store().equip('claude', 'head', cap);
  const b = store().equip('claude', 'face', glasses);
  await settle();
  assert.deepEqual([worn().head?.ownedId, worn().face?.ownedId], [cap, glasses], 'both optimistic');
  release('head');
  assert.ok((await a).ok);
  assert.equal(worn().face?.ownedId, glasses, 'B still in flight');
  release('face');
  assert.ok(!(await b).ok);
  await settle();
  assert.equal(worn().head?.ownedId, cap);
  assert.equal(worn().face, undefined);
});

test('P2: B fails first, then A succeeds: A stays on, B goes', async () => {
  const { fx } = await install();
  const { cap, glasses } = await twoItems(fx);
  const release = gateEquips(fx);
  const a = store().equip('claude', 'head', cap);
  const b = store().equip('claude', 'face', glasses);
  await settle();
  release('face');
  assert.ok(!(await b).ok);
  assert.equal(worn().head?.ownedId, cap, 'A still shows while on its way');
  assert.equal(worn().face, undefined);
  release('head');
  assert.ok((await a).ok);
  await settle();
  assert.equal(worn().head?.ownedId, cap);
  assert.equal(worn().face, undefined);
});

test('P2: an unequip refused while an equip of another slot is on its way: only that slot goes back', async () => {
  const { fx } = await install();
  const { cap, glasses } = await twoItems(fx);
  assert.ok((await store().equip('claude', 'head', cap)).ok);
  fx.failNext('unequip', 'before');
  const off = store().unequip('claude', 'head');
  const on = store().equip('claude', 'face', glasses);
  assert.equal(worn().head, undefined, 'optimistic: off');
  assert.ok(!(await off).ok);
  assert.ok((await on).ok);
  await settle();
  assert.equal(worn().head?.ownedId, cap, 'the refused unequip is undone');
  assert.equal(worn().face?.ownedId, glasses);
});
