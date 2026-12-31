// Review round 3 of block B15 (probes in logs/u-review3): a stale snapshot must not undo a newer equip (N2);
// a purchase whose answer was lost but which the ledger shows is settled, so the next purchase of a stackable
// item is a new one (N3); a stored intent dated in the future is not trusted (N6).
import assert from 'node:assert/strict';
import { afterEach, test } from 'node:test';
import type { WorldSnapshot } from '@agent-office/shared';
import { createHttpWorldAdapter, setWorldAdapter, type WorldAdapter, type WorldFetch } from '../src/world/api.ts';
import { createFixtureWorld } from '../src/world/fixture.ts';
import { applySnapshot, initialWorldData } from '../src/world/model.ts';
import { PURCHASE_INTENTS_KEY, purchaseIntentKey, useWorldStore } from '../src/world/store.ts';
import { readIntents } from '../src/world/purchaseIntents.ts';

const store = () => useWorldStore.getState();
const ME = { kind: 'member' as const, agentId: 'claude' };
const TREASURY = { kind: 'treasury' as const };
const flush = async () => { for (let i = 0; i < 6; i++) await new Promise<void>((r) => setImmediate(r)); };
type Fixture = ReturnType<typeof createFixtureWorld>;

afterEach(() => { delete (globalThis as { sessionStorage?: unknown }).sessionStorage; });

// ---- N2 ----

test('N2: a snapshot taken before an equip landed does not undo it (probe-equip-race)', async () => {
  store().reset();
  const fx = createFixtureWorld({ now: () => 1000 });
  const http = createHttpWorldAdapter(fx.fetch);
  let holdNext = false;
  let release: (() => void) | null = null;
  let gate = false;
  let snapshotTaken!: () => void;
  const snapshotTakenPromise = new Promise<void>((r) => { snapshotTaken = r; });
  let releaseSnapshot!: () => void;
  let snapshotDelivered!: () => void;
  const snapshotDeliveredPromise = new Promise<void>((r) => { snapshotDelivered = r; });
  const adapter: WorldAdapter = {
    ...http,
    async getWorld() {
      const r = await http.getWorld(); // taken now
      if (!holdNext) return r;
      holdNext = false;
      snapshotTaken();
      await new Promise<void>((res) => { releaseSnapshot = res; }); // delivered late, only after equip lands
      setImmediate(snapshotDelivered);
      return r;
    },
    async equip(a, s, o) {
      if (gate) { gate = false; await new Promise<void>(res => { release = res; }); }
      return http.equip(a, s, o);
    },
  };
  setWorldAdapter(adapter); // no events: only answers and snapshots
  await store().load(); await store().loadCatalog();
  const cap = await store().purchase('apparel.head.cap-blue', ME);
  const gl = await store().purchase('apparel.face.glasses-round', ME);
  assert.ok(cap.ok && gl.ok);
  gate = true;
  const b = store().equip('claude', 'face', gl.response.owned.id);
  holdNext = true;
  fx.failNext('equip', 'before');
  await store().equip('claude', 'head', cap.response.owned.id); // refused: rereads (snapshot taken now, held)
  await snapshotTakenPromise;
  (release as unknown as () => void)();
  assert.ok((await b).ok);
  releaseSnapshot();
  await snapshotDeliveredPromise;
  await flush();
  assert.equal(store().members.claude.equipment.face?.itemId, 'apparel.face.glasses-round', 'the late snapshot kept the newer profile');
  assert.equal(fx.snapshot().members.find(m => m.agentId === 'claude')?.equipment.face?.itemId, 'apparel.face.glasses-round');
});

function snap(over: Partial<WorldSnapshot> & { revision?: number; started?: number; head?: number }): WorldSnapshot {
  return {
    world: { displayName: 'w', revision: 1, updatedAt: 1, economyStartedAt: over.started ?? 100 },
    members: [{ agentId: 'a', displayName: null, characterKey: null, tonePreset: 'default', toneText: '', catchphrase: '', equipment: {}, revision: over.revision ?? 1, updatedAt: null, known: true }],
    balances: { treasury: 10, members: {} },
    inventory: [],
    catalogVersion: 'v',
    ledgerHead: over.head ?? 0,
    layout: { level: 0, placements: [], decor: {}, revision: 0 }, quarantined: 0, milestones: [], memberStats: {},
  };
}

test('N2: per member the higher revision wins; a different world (kernel reset) is taken as it is', () => {
  let data = applySnapshot(initialWorldData(), snap({ revision: 5, head: 7 }));
  data = { ...data, balances: { treasury: 99, members: {} }, ledgerHead: 9 };
  const stale = applySnapshot(data, snap({ revision: 3, head: 4 }));
  assert.equal(stale.members.a.revision, 5, 'older profile ignored');
  assert.equal(stale.balances.treasury, 99, 'older balances ignored');
  assert.equal(stale.ledgerHead, 9);
  const newer = applySnapshot(data, snap({ revision: 6, head: 12 }));
  assert.equal(newer.members.a.revision, 6);
  assert.equal(newer.ledgerHead, 12);
  const reset = applySnapshot(data, snap({ revision: 0, head: 0, started: 200 }));
  assert.equal(reset.members.a.revision, 0, 'another world: its own revisions count');
  assert.equal(reset.ledgerHead, 0);
  assert.equal(reset.balances.treasury, 10);
});

// ---- N3 ----

async function install(options: { events?: boolean } = {}): Promise<{ fx: Fixture; garble: () => void; waitLedger: () => Promise<void> }> {
  store().reset();
  const fx = createFixtureWorld({ now: () => 1000 });
  fx.paySalaries('rich', Array.from({ length: 50 }, (_, i) => ({ taskId: 'r' + i, agentId: 'claude', baseTier: 3 as const })));
  let garbled = false;
  const fetch: WorldFetch = async (path, init) => {
    const res = await fx.fetch(path, init);
    if (garbled && path === '/api/world/purchases') { garbled = false; return new Response('oops', { status: 502 }); }
    return res;
  };
  const http = createHttpWorldAdapter(fetch);
  const ledgerReads: Promise<unknown>[] = [];
  const tracked: WorldAdapter = {
    ...http,
    getLedger(query) {
      const pending = http.getLedger(query);
      ledgerReads.push(pending);
      return pending;
    },
  };
  setWorldAdapter(options.events === false ? tracked : { ...tracked, subscribe: fx.subscribe });
  await store().load(); await store().loadCatalog();
  return {
    fx,
    garble: () => { garbled = true; },
    waitLedger: async () => {
      assert.ok(ledgerReads.length > 0, 'background ledger reread must be triggered');
      await Promise.all(ledgerReads);
      await flush();
    },
  };
}

const plants = (fx: Fixture) => fx.snapshot().inventory.filter(o => o.itemId === 'furniture.plant').length;

test('N3: the live event already showed the lost purchase: it counts as bought, and the next one is a new purchase (probe R1)', async () => {
  const { fx, garble } = await install();
  garble();
  const first = await store().purchase('furniture.plant', TREASURY);
  assert.ok(first.ok, 'the ledger entry with this request id arrived: bought');
  assert.equal(store().purchases[purchaseIntentKey('furniture.plant', TREASURY)], undefined, 'intent settled');
  const second = await store().purchase('furniture.plant', TREASURY);
  assert.ok(second.ok && !second.duplicate, 'a deliberate second purchase is a new one');
  assert.equal(plants(fx), 2);
});

test('N3: without events, the reread ledger settles the intent and the shop hears it once (with the item for the banner)', async () => {
  const { fx, garble, waitLedger } = await install({ events: false });
  garble();
  const first = await store().purchase('furniture.plant', TREASURY);
  assert.ok(!first.ok && first.unknown, 'unknown at first');
  await waitLedger();
  assert.equal(store().purchases[purchaseIntentKey('furniture.plant', TREASURY)], undefined, 'settled from the ledger');
  const last = store().lastPurchase;
  assert.ok(last && last.outcome.ok && last.outcome.confirmedLater, 'the shop is told it was bought');
  const second = await store().purchase('furniture.plant', TREASURY);
  assert.ok(second.ok && !second.duplicate);
  assert.equal(plants(fx), 2);
});

test('N3: an intent kept from a reload is settled when a ledger page shows its request id', async () => {
  const data = new Map<string, string>();
  Object.defineProperty(globalThis, 'sessionStorage', { configurable: true, writable: true, value: { getItem: (k: string) => data.get(k) ?? null, setItem: (k: string, v: string) => { data.set(k, v); }, removeItem: (k: string) => { data.delete(k); } } });
  const { fx } = await install({ events: false });
  // The purchase went through on the previous page; its answer was lost before the reload.
  const done = await fx.fetch('/api/world/purchases', { method: 'POST', body: JSON.stringify({ itemId: 'furniture.plant', payer: TREASURY, requestId: 'lost-answer-0001' }) });
  assert.equal(done.status, 200);
  data.set(PURCHASE_INTENTS_KEY, JSON.stringify([{ itemId: 'furniture.plant', payer: TREASURY, requestId: 'lost-answer-0001', at: Date.now() }]));
  store().reset();
  setWorldAdapter(createHttpWorldAdapter(fx.fetch));
  await store().load();
  assert.ok(store().purchases[purchaseIntentKey('furniture.plant', TREASURY)], 'kept from the reload');
  await store().loadLedger({ account: 'treasury' });
  assert.equal(store().purchases[purchaseIntentKey('furniture.plant', TREASURY)], undefined, 'settled by the page');
  assert.equal(JSON.parse(data.get(PURCHASE_INTENTS_KEY) ?? '[]').length, 0);
});

// ---- N6 ----

test('N6: an intent dated in the future is not trusted', () => {
  const data = new Map<string, string>();
  Object.defineProperty(globalThis, 'sessionStorage', { configurable: true, writable: true, value: { getItem: (k: string) => data.get(k) ?? null, setItem: () => {}, removeItem: () => {} } });
  const now = 1_000_000_000;
  data.set(PURCHASE_INTENTS_KEY, JSON.stringify([
    { itemId: 'furniture.plant', payer: TREASURY, requestId: 'future-request-1', at: now + 60 * 60 * 1000 },
    { itemId: 'furniture.sofa', payer: TREASURY, requestId: 'clock-skew-req-1', at: now + 30 * 1000 },
    { itemId: 'furniture.books', payer: TREASURY, requestId: 'past-request-001', at: now - 1000 },
  ]));
  assert.deepEqual(readIntents(now).map(i => i.requestId), ['clock-skew-req-1', 'past-request-001'], 'a minute of clock skew is allowed, an hour is not');
});
