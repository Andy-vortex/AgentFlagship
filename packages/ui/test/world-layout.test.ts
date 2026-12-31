// The office's layout in the store: merging by revision, the queue of changes (one at a time, the newest of a piece,
// retries, refusals, a layout changed elsewhere), and another world dropping what waits.
import assert from 'node:assert/strict';
import { after, afterEach, test } from 'node:test';
import type { WorldLayout, WorldLayoutResponse, WorldSnapshot } from '@agent-office/shared';
import { createHttpWorldAdapter, setWorldAdapter, type WorldApiError, type WorldResult } from '../src/world/api.ts';
import { createFixtureWorld } from '../src/world/fixture.ts';
import { createLayoutQueue, LAYOUT_RETRY_MS, replayLayout, type LayoutChange, type LayoutSaveState } from '../src/world/layoutQueue.ts';
import { applySnapshot, applyWorldEvent, initialWorldData, selectLayout } from '../src/world/model.ts';
import { useWorldStore } from '../src/world/store.ts';
import { installFakeClock } from './fixtures/fakeClock.ts';

const clock = installFakeClock();
afterEach(() => clock.reset());
after(() => clock.restore());

const store = () => useWorldStore.getState();
const layout = (revision: number, over: Partial<WorldLayout> = {}): WorldLayout => ({ level: 0, placements: [], decor: {}, revision, ...over });
const place = (ownedId: string, col: number): LayoutChange => ({ kind: 'place', ownedId, itemId: 'furniture.plant', col, row: 10, rotation: 0 });
const snapshot = (over: Partial<WorldSnapshot> = {}): WorldSnapshot => ({
  world: { displayName: 'x', revision: 1, updatedAt: 0, economyStartedAt: 5 }, members: [], balances: { treasury: 0, members: {} }, inventory: [],
  catalogVersion: 'v', ledgerHead: 0, layout: layout(0), quarantined: 0, milestones: [], memberStats: {}, ...over,
});

test('layout model: the higher revision wins between snapshots, events and answers; another world starts over', () => {
  let d = applySnapshot(initialWorldData(), snapshot({ layout: layout(3), quarantined: 2 }));
  assert.deepEqual([d.layout?.revision, d.quarantined], [3, 2]);
  d = applyWorldEvent(d, { type: 'WORLD_LAYOUT_UPDATED', layout: layout(5) });
  assert.equal(applyWorldEvent(d, { type: 'WORLD_LAYOUT_UPDATED', layout: layout(4) }), d, 'late: nothing changes');
  assert.equal(applySnapshot(d, snapshot({ layout: layout(4) })).layout?.revision, 5, 'a snapshot taken before the change');
  assert.equal(applySnapshot(d, snapshot({ layout: layout(6) })).layout?.revision, 6);
  const other = snapshot({ layout: layout(1) });
  other.world.economyStartedAt = 9;
  assert.equal(applySnapshot(d, other).layout?.revision, 1, 'a reset world has its own revisions');
  const old = snapshot();
  delete (old as Partial<WorldSnapshot>).layout;
  delete (old as Partial<WorldSnapshot>).quarantined;
  const kept = applySnapshot(initialWorldData(), old);
  assert.deepEqual([kept.layout, kept.quarantined], [null, 0], 'a kernel without the layout routes');
});

test('layout model: waiting changes are laid on top of the kernel\'s layout, which is not touched', () => {
  const sofa = { ownedId: 's', itemId: 'furniture.sofa', col: 4, row: 4, rotation: 0 as const };
  const base = layout(2, { placements: [sofa], decor: { floor: { ownedId: 'f', itemId: 'decor.floor', assetKey: 'k' } } });
  const shown = replayLayout(base, [place('p', 1), place('s', 7), { kind: 'chooseDecor', slot: 'wall', ownedId: 'w', itemId: 'decor.wall', assetKey: 'kw' }, { kind: 'clearDecor', slot: 'floor' }]);
  assert.deepEqual(shown.placements.map((p) => [p.ownedId, p.col]), [['s', 7], ['p', 1]]);
  assert.deepEqual(Object.keys(shown.decor), ['wall']);
  assert.deepEqual(replayLayout(base, [{ kind: 'putAway', ownedId: 's', itemId: 'furniture.sofa' }]).placements, []);
  assert.deepEqual([base.placements, Object.keys(base.decor)], [[sofa], ['floor']]);
  const data = { layout: base, layoutSave: { changes: [place('p', 1)], failed: false, retrying: false, refused: [] } };
  assert.equal(selectLayout(data), selectLayout(data), 'the same object while nothing changes');
  assert.equal(selectLayout({ ...data, layoutSave: { ...data.layoutSave, changes: [] } }), base);
});

/** The queue against a hand-driven kernel: each request waits for answer(). */
function queue(retryMs: readonly number[] = []) {
  const sent: Array<{ change: LayoutChange; revision: number }> = [];
  const waiting: Array<(r: WorldResult<WorldLayoutResponse>) => void> = [];
  let state: LayoutSaveState = { changes: [], failed: false, retrying: false, refused: [] };
  const kernel = { revision: 0, reloads: 0, standing: [] as string[], onReload: () => {}, reads: true, holds: false };
  const q = createLayoutQueue({
    send: (change, revision) => { sent.push({ change, revision }); return new Promise((r) => waiting.push(r)); },
    revision: () => kernel.revision,
    stands: (ownedId) => kernel.standing.includes(ownedId),
    holds: () => kernel.holds,
    publish: (next, answered) => { state = next; if (answered) kernel.revision = answered.revision; },
    reload: async () => { kernel.reloads += 1; kernel.onReload(); return kernel.reads; },
  }, { retryMs });
  const settle = async () => { for (let i = 0; i < 10; i++) await Promise.resolve(); };
  const answer = async (r: WorldResult<WorldLayoutResponse>) => { waiting.shift()!(r); await settle(); };
  const ok = () => answer({ ok: true, value: { layout: layout(kernel.revision + 1) } });
  const refuse = (error: WorldApiError) => answer({ ok: false, error });
  return { q, sent, kernel, ok, refuse, settle, state: () => state };
}

const CONFLICT: WorldApiError = { kind: 'world', status: 409, code: 'LAYOUT_CONFLICT', message: '刚在别处改过' };

test('layout queue: one request at a time with the newest revision; only the newest waiting change of a piece goes out', async () => {
  const k = queue();
  const outcomes = [k.q.commit(place('p', 1)), k.q.commit(place('p', 2)), k.q.commit(place('q', 5)), k.q.commit(place('p', 3))];
  assert.equal(k.sent.length, 1);
  assert.deepEqual(k.state().changes, [place('p', 1), place('q', 5), place('p', 3)], 'the one on its way stays, the older waiting one is replaced');
  await k.ok();
  await k.ok();
  await k.ok();
  assert.deepEqual(k.sent.map((s) => [s.change.kind === 'place' && s.change.col, s.revision]), [[1, 0], [5, 1], [3, 2]]);
  assert.deepEqual(await Promise.all(outcomes), [{ ok: true }, { ok: false, reason: 'replaced' }, { ok: true }, { ok: true }]);
  assert.deepEqual(k.state(), { changes: [], failed: false, retrying: false, refused: [] });
});

test('layout queue: no answer keeps the change and retries by itself a few times, then on request', async () => {
  const k = queue([1]);
  const outcome = k.q.commit(place('p', 1));
  await k.refuse({ kind: 'network', message: 'down' });
  assert.deepEqual([k.state().failed, k.state().retrying, k.state().changes.length], [true, true, 1]);
  assert.equal(k.sent.length, 1);
  await clock.advance(1);
  assert.equal(k.sent.length, 2);
  await k.refuse({ kind: 'http', status: 503, message: 'busy' });
  assert.deepEqual([k.state().failed, k.state().retrying, k.state().changes.length], [true, false, 1], 'the automatic tries are used up');
  assert.equal(k.sent.length, 2);
  k.q.retry();
  assert.equal(k.sent.length, 3);
  await k.ok();
  assert.deepEqual(await outcome, { ok: true });
  assert.equal(k.state().failed, false);
});

test('layout queue: no answer: the world is read again and what it says counts', async () => {
  const lost = { kind: 'network', message: 'down' } as const;
  // Stored after all: done, and not sent twice.
  const a = queue();
  const first = a.q.commit(place('p', 1));
  a.kernel.onReload = () => { a.kernel.revision = 1; a.kernel.holds = true; };
  await a.refuse(lost);
  assert.deepEqual([a.sent.length, a.state()], [1, { changes: [], failed: false, retrying: false, refused: [] }]);
  assert.deepEqual(await first, { ok: true });
  // Another page was faster: never written over it, and named like a refusal.
  const b = queue();
  b.kernel.standing = ['p'];
  b.kernel.onReload = () => { b.kernel.revision = 1; };
  const [second, third] = [b.q.commit(place('p', 1)), b.q.commit(place('q', 1))];
  await b.refuse(lost);
  assert.deepEqual(b.state().refused.map((r) => [r.conflict, r.moving]), [[true, true], [true, undefined]]);
  assert.deepEqual([(await second).ok, (await third).ok, b.sent.length], [false, false, 1]);
  // Not stored yet: it says so, and goes on trying. Not to be read: it does not claim to know.
  for (const reads of [true, false]) {
    const c = queue([1]);
    c.kernel.reads = reads;
    const last = c.q.commit(place('p', 1));
    await c.refuse(lost);
    assert.deepEqual([c.state().failed, c.state().checked, c.state().changes.length], [true, reads || undefined, 1]);
    assert.equal(c.sent.length, 1);
    await clock.advance(1);
    assert.equal(c.sent.length, 2);
    await c.ok();
    assert.deepEqual([await last, c.state().checked], [{ ok: true }, undefined]);
  }
});

test('layout queue: a change without an answer is not replaced by a newer one of the same piece: its own end is found out first', async () => {
  const lost = { kind: 'network', message: 'down' } as const;
  for (const stored of [true, false]) {
    const k = queue();
    k.kernel.standing = ['p'];
    const first = k.q.commit(place('p', 1));
    await k.refuse(lost);
    const [second, third] = [k.q.commit(place('p', 2)), k.q.commit(place('p', 3))];
    assert.deepEqual(k.state().changes, [place('p', 1), place('p', 3)], 'one that was never sent is replaced as before');
    assert.deepEqual([k.sent.length, k.sent[1].change], [2, place('p', 1)]);
    if (stored) await k.ok(); else await k.refuse({ kind: 'world', status: 409, code: 'PLACEMENT_LIMIT', message: '' });
    await k.ok();
    const revision = stored ? 1 : 0;
    assert.deepEqual([k.sent.length, k.sent[2]], [3, { change: place('p', 3), revision }], 'with the revision the first one left');
    assert.deepEqual([(await first).ok, await second, await third], [stored, { ok: false, reason: 'replaced' }, { ok: true }]);
    assert.equal(k.state().refused.length, stored ? 0 : 1);
  }
});

test('layout queue: 「再试一次」 starts a fresh round of automatic tries', async () => {
  const k = queue([1]);
  const outcome = k.q.commit(place('p', 1));
  await k.refuse({ kind: 'network', message: 'down' });
  await clock.advance(1);
  assert.equal(k.sent.length, 2);
  await k.refuse({ kind: 'network', message: 'down' });
  assert.equal(k.state().retrying, false, 'used up');
  k.q.retry();
  await k.refuse({ kind: 'network', message: 'down' });
  assert.equal(k.state().retrying, true, 'and it goes on by itself again');
  await clock.advance(1);
  assert.equal(k.sent.length, 4);
  await k.ok();
  assert.deepEqual(await outcome, { ok: true });
});

test('layout queue: a refused move is told apart from a piece that was not put out', async () => {
  const k = queue();
  k.kernel.standing = ['p'];
  k.kernel.onReload = () => { k.kernel.revision = 8; k.kernel.standing = ['q']; }; // what the other page left
  const done = [k.q.commit(place('p', 1)), k.q.commit(place('q', 5))];
  await k.refuse(CONFLICT);
  assert.deepEqual(k.state().refused.map((r) => ['ownedId' in r.change && r.change.ownedId, r.moving]), [['p', true], ['q', undefined]]);
  await Promise.all(done);
});

test('layout queue: changed elsewhere: every waiting change (place, putAway, decor) is dropped and named once, the world is read again', async () => {
  const k = queue();
  k.kernel.onReload = () => { if (k.kernel.reloads === 2) k.kernel.revision = 8; }; // the first snapshot was already on its way
  const putAway: LayoutChange = { kind: 'putAway', ownedId: 'r', itemId: 'x' };
  const chooseDecor: LayoutChange = { kind: 'chooseDecor', slot: 'floor', ownedId: 'f', itemId: 'd.f', assetKey: 'k' };
  const clearDecor: LayoutChange = { kind: 'clearDecor', slot: 'wall' };
  const outcomes = [k.q.commit(place('p', 1)), k.q.commit(place('p', 2)), k.q.commit(place('q', 5)), k.q.commit(putAway), k.q.commit(chooseDecor), k.q.commit(clearDecor)];
  await k.refuse(CONFLICT);
  assert.equal(k.kernel.reloads, 2, 'read until the layout is newer than the one the change named');
  assert.deepEqual(k.state().refused.map((r) => [r.change, r.conflict]), [
    [place('p', 2), true],
    [place('q', 5), true],
    [putAway, true],
    [chooseDecor, true],
    [clearDecor, true],
  ]);
  assert.deepEqual(k.state().changes, [], 'all waiting changes were decided on the old layout and are dropped');
  assert.deepEqual((await Promise.all(outcomes)).map((o) => o.ok), [false, false, false, false, false, false]);
  k.q.dismissRefused();
  assert.deepEqual(k.state().refused, []);
});

test('layout queue: rapid clicks across place, putAway, chooseDecor and clearDecor chain revisions without self-conflict', async () => {
  const k = queue();
  const putAway: LayoutChange = { kind: 'putAway', ownedId: 'p', itemId: 'furniture.plant' };
  const chooseDecor: LayoutChange = { kind: 'chooseDecor', slot: 'floor', ownedId: 'f', itemId: 'decor.floor-wood', assetKey: 'decor.floor.wood' };
  const clearDecor: LayoutChange = { kind: 'clearDecor', slot: 'floor' };
  const outcomes = [k.q.commit(place('p', 1)), k.q.commit(putAway), k.q.commit(chooseDecor), k.q.commit(clearDecor)];
  // Only the first request is in flight; note putAway replaces nothing (place('p',1) is already sending),
  // while clearDecor replaces the unsent chooseDecor on the same slot 'floor'.
  await k.ok();
  await k.ok();
  await k.ok();
  assert.deepEqual(k.sent.map((s) => [s.change.kind, s.revision]), [['place', 0], ['putAway', 1], ['clearDecor', 2]]);
  assert.deepEqual(await Promise.all(outcomes), [{ ok: true }, { ok: true }, { ok: false, reason: 'replaced' }, { ok: true }]);
});

test('layout queue: a clear refusal drops that change only; a kernel without the routes is not asked again', async () => {
  const k = queue([1]);
  const bad = k.q.commit(place('p', 1), { quiet: true });
  const good = k.q.commit(place('q', 5));
  await k.refuse({ kind: 'world', status: 409, code: 'PLACEMENT_OUT_OF_ROOM', message: '放不下' });
  assert.deepEqual(k.state().refused, [], 'quiet: only the caller is told');
  await k.ok();
  assert.deepEqual([(await bad).ok, (await good).ok, k.kernel.reloads], [false, true, 1]);
  const none = k.q.commit(place('p', 1));
  await k.refuse({ kind: 'unavailable', status: 501, message: 'no route' });
  assert.deepEqual([k.state().changes.length, k.state().failed, k.state().refused.length], [0, false, 1]);
  assert.equal((await none).ok, false);
});

test('layout queue: a change committed while the world is read again waits for it, and is sent once', async () => {
  const k = queue();
  let arrived = () => {};
  const read = new Promise<boolean>((r) => { arrived = () => r(true); });
  const q = createLayoutQueue({
    send: async (change, revision) => { k.sent.push({ change, revision }); return k.sent.length === 1 ? { ok: false, error: { kind: 'world', status: 404, code: 'OWNED_ITEM_NOT_FOUND', message: '' } } : { ok: true, value: { layout: layout(1) } }; },
    revision: () => 0, stands: () => false, holds: () => false, publish: () => {}, reload: () => read,
  });
  void q.commit(place('p', 1));
  await k.settle();
  const later = q.commit(place('q', 2));
  await k.settle();
  assert.equal(k.sent.length, 1);
  arrived();
  assert.deepEqual(await later, { ok: true });
  assert.equal(k.sent.length, 2);
});

test('layout queue: reset drops everything; the answer of the old world changes nothing', async () => {
  const k = queue();
  const outcomes = [k.q.commit(place('p', 1)), k.q.commit(place('q', 2))];
  k.q.reset();
  assert.deepEqual(await Promise.all(outcomes), [{ ok: false, reason: 'dropped' }, { ok: false, reason: 'dropped' }]);
  await k.ok();
  assert.equal(k.kernel.revision, 0);
  assert.equal(k.sent.length, 1);
});

// ---- the store against the fake kernel ----

async function install() {
  store().reset();
  const fx = createFixtureWorld({ seed: false, agents: ['a'], now: () => 1000 });
  setWorldAdapter({ ...createHttpWorldAdapter(fx.fetch), subscribe: fx.subscribe });
  fx.paySalaries('run', Array.from({ length: 30 }, (_, i) => ({ taskId: 't' + i, agentId: 'a', baseTier: 3 as const })));
  await store().load();
  await store().loadCatalog();
  const buy = async (itemId: string) => {
    const r = await store().purchase(itemId, { kind: 'treasury' });
    assert.ok(r.ok);
    return r.response.owned.id;
  };
  return { fx, buy };
}

test('layout store: a placement shows at once and is stored; decor too; the fake kernel holds the same', async () => {
  const { fx, buy } = await install();
  const plant = await buy('furniture.plant');
  const wood = await buy('decor.floor-wood');
  const placed = store().placeFurniture(plant, { col: 0, row: 10, rotation: 90 });
  assert.deepEqual(selectLayout(store())?.placements, [{ ownedId: plant, itemId: 'furniture.plant', col: 0, row: 10, rotation: 90 }]);
  assert.deepEqual(store().layout?.placements, []);
  const chosen = store().chooseDecor('floor', wood);
  assert.equal(selectLayout(store())?.decor.floor?.assetKey, 'decor.floor.wood');
  assert.deepEqual([await placed, await chosen], [{ ok: true }, { ok: true }]);
  assert.deepEqual(store().layout, fx.snapshot().layout);
  assert.equal(store().layout?.revision, 2);
  await store().putAwayFurniture(plant);
  await store().clearDecor('floor');
  assert.deepEqual(store().layout, { level: 0, placements: [], decor: {}, revision: 4 });
  const money = store().balances;
  assert.deepEqual(money, fx.snapshot().balances, 'arranging costs nothing');
});

test('layout store: rearranged in another tab: the newest picture shows, the change is named, the next one works', async () => {
  const { fx, buy } = await install();
  const [mine, theirs] = [await buy('furniture.plant'), await buy('furniture.plant')];
  // The other tab's change commits while its event has not reached this page.
  const other = createHttpWorldAdapter(fx.fetch);
  const silent = createHttpWorldAdapter(fx.fetch);
  setWorldAdapter(silent);
  await store().load();
  await other.placeFurniture(theirs, { col: 1, row: 10, rotation: 0, revision: 0 });
  const outcome = await store().placeFurniture(mine, { col: 0, row: 10, rotation: 0 });
  assert.equal(!outcome.ok && outcome.reason === 'refused' && outcome.conflict, true);
  assert.deepEqual(selectLayout(store())?.placements.map((p) => p.ownedId), [theirs]);
  assert.deepEqual(store().layoutSave.refused.map((r) => [r.conflict, r.change.kind === 'place' && r.change.ownedId]), [[true, mine]]);
  assert.equal(store().layoutSave.refused[0].moving, undefined);
  assert.deepEqual(await store().placeFurniture(mine, { col: 0, row: 10, rotation: 0 }), { ok: true });
  assert.deepEqual(store().layoutSave.refused, [], 'the next change clears the notice');
  assert.equal(store().layout?.placements.length, 2);
  // The same with a piece that stands already: it was being moved.
  await other.putAwayFurniture(theirs, fx.snapshot().layout.revision);
  await store().placeFurniture(mine, { col: 0, row: 11, rotation: 0 });
  assert.equal(store().layoutSave.refused[0].moving, true);
});

test('layout store: late putAway, chooseDecor and clearDecor receive 409 and refresh to the kernel\'s layout', async () => {
  const { fx, buy } = await install();
  const [plant, wood] = [await buy('furniture.plant'), await buy('decor.floor-wood')];
  const other = createHttpWorldAdapter(fx.fetch);
  const silent = createHttpWorldAdapter(fx.fetch);
  setWorldAdapter(silent);
  await store().load();
  // Put plant out and sync store to rev 1.
  assert.deepEqual(await store().placeFurniture(plant, { col: 0, row: 10, rotation: 0 }), { ok: true });
  // Another tab moves plant to (1, 10) -> rev 2 (unheard here).
  assert.equal((await other.placeFurniture(plant, { col: 1, row: 10, rotation: 90, revision: 1 })).ok, true);
  // Stale putAway from this tab must be refused with 409, and screen refreshes to plant at (1, 10).
  const putAwayOutcome = await store().putAwayFurniture(plant);
  assert.equal(!putAwayOutcome.ok && putAwayOutcome.reason === 'refused' && putAwayOutcome.conflict, true);
  assert.deepEqual(selectLayout(store())?.placements.map((p) => [p.ownedId, p.col, p.rotation]), [[plant, 1, 90]]);
  assert.equal(store().layout?.revision, 2);
  assert.equal(store().layoutSave.refused[0].change.kind, 'putAway');

  // Another tab moves plant to (2, 10) -> rev 3; stale chooseDecor must be 409 and keep no floor decor.
  assert.equal((await other.placeFurniture(plant, { col: 2, row: 10, rotation: 0, revision: 2 })).ok, true);
  const chooseOutcome = await store().chooseDecor('floor', wood);
  assert.equal(!chooseOutcome.ok && chooseOutcome.reason === 'refused' && chooseOutcome.conflict, true);
  assert.equal(selectLayout(store())?.decor.floor, undefined);
  assert.equal(store().layout?.revision, 3);
  assert.equal(store().layoutSave.refused[0].change.kind, 'chooseDecor');

  // Choose wood cleanly (rev 4), then another tab moves plant (rev 5); stale clearDecor must be 409 and keep wood.
  assert.deepEqual(await store().chooseDecor('floor', wood), { ok: true });
  assert.equal((await other.placeFurniture(plant, { col: 3, row: 10, rotation: 0, revision: 4 })).ok, true);
  const clearOutcome = await store().clearDecor('floor');
  assert.equal(!clearOutcome.ok && clearOutcome.reason === 'refused' && clearOutcome.conflict, true);
  assert.equal(selectLayout(store())?.decor.floor?.ownedId, wood);
  assert.equal(store().layout?.revision, 5);
  assert.equal(store().layoutSave.refused[0].change.kind, 'clearDecor');
});

test('layout store: rapid clicks in sequence (place -> putAway, chooseDecor -> clearDecor) never self-conflict', async () => {
  const { buy } = await install();
  const [plant, wood] = [await buy('furniture.plant'), await buy('decor.floor-wood')];
  const [p1, p2, p3, p4] = [
    store().placeFurniture(plant, { col: 0, row: 10, rotation: 0 }),
    store().putAwayFurniture(plant),
    store().chooseDecor('floor', wood),
    store().clearDecor('floor'),
  ];
  // p3 is replaced by p4 on the same target ('decor:floor') while p1 is in flight; none conflicts.
  const results = await Promise.all([p1, p2, p3, p4]);
  assert.deepEqual(results, [{ ok: true }, { ok: true }, { ok: false, reason: 'replaced' }, { ok: true }]);
  assert.deepEqual(store().layoutSave.refused, []);
  // Two distinct targets back-to-back: place + chooseDecor both succeed in order.
  const [q1, q2] = [store().placeFurniture(plant, { col: 1, row: 10, rotation: 0 }), store().chooseDecor('floor', wood)];
  assert.deepEqual(await Promise.all([q1, q2]), [{ ok: true }, { ok: true }]);
  assert.equal(store().layout?.placements.length, 1);
  assert.equal(store().layout?.decor.floor?.ownedId, wood);
});

test('layout store: a lost answer is asked again after a reconnect; nothing is placed twice', async () => {
  const { fx, buy } = await install();
  const plant = await buy('furniture.plant');
  store().connectionChanged('connected');
  fx.failNext('placeFurniture', 'after');
  fx.failNext('getWorld', 'before'); // nor can the world be read again
  const placed = store().placeFurniture(plant, { col: 0, row: 10, rotation: 0 });
  let ended: unknown = null;
  void placed.then((outcome) => { ended = outcome; });
  await clock.flush();
  assert.deepEqual([store().layoutSave.failed, ended], [true, null], 'nobody can know yet');
  assert.equal(selectLayout(store())?.placements.length, 1);
  store().connectionChanged('disconnected');
  store().connectionChanged('connected');
  await store().load();
  await clock.flush(); // virtual clock has not advanced at all (well before LAYOUT_RETRY_MS[0] = 2000 ms)
  assert.equal(store().layoutSave.failed, false);
  assert.deepEqual(ended, { ok: true });
  assert.equal(fx.snapshot().layout.revision, 1);
  assert.equal(store().layoutSave.retrying, false);
  await clock.advance(LAYOUT_RETRY_MS[0]);
  assert.equal(fx.snapshot().layout.revision, 1, 'no extra retry fires after reconnect settled it');
});

test('layout store: a lost answer is cleared up by reading the world again, without another request', async () => {
  const { fx, buy } = await install();
  const plant = await buy('furniture.plant');
  const writes = () => fx.requests.filter((r) => r.method !== 'GET').length;
  fx.failNext('placeFurniture', 'after');
  const before = writes();
  assert.deepEqual(await store().placeFurniture(plant, { col: 0, row: 10, rotation: 0 }), { ok: true });
  assert.deepEqual([writes() - before, store().layout?.placements.length, store().layoutSave.failed], [1, 1, false]);
  fx.failNext('putAwayFurniture', 'after');
  assert.deepEqual(await store().putAwayFurniture(plant), { ok: true });
  assert.deepEqual([writes() - before, store().layout?.placements.length], [2, 0]);
});

test('layout store: without a layout, or for a thing nobody owns, nothing is sent', async () => {
  const { fx } = await install();
  const asked = fx.requests.length;
  assert.equal((await store().placeFurniture('own_00000000000000ff', { col: 0, row: 0, rotation: 0 })).ok, false);
  useWorldStore.setState({ layout: null });
  assert.equal((await store().clearDecor('floor')).ok, false);
  store().reset();
  assert.equal((await store().clearDecor('floor')).ok, false);
  assert.equal(fx.requests.length, asked);
});

test('layout store: another world drops what waits for the old one', async () => {
  const { fx, buy } = await install();
  const plant = await buy('furniture.plant');
  fx.failNext('placeFurniture', 'before');
  const placed = store().placeFurniture(plant, { col: 0, row: 10, rotation: 0 });
  await clock.flush();
  assert.equal(store().layoutSave.failed, true);
  const reset = createFixtureWorld({ seed: false, agents: ['a'], now: () => 2000 });
  setWorldAdapter(createHttpWorldAdapter(reset.fetch));
  await store().load();
  assert.deepEqual(await placed, { ok: false, reason: 'dropped' });
  assert.deepEqual([store().layoutSave.changes, store().layoutSave.failed, store().layout?.revision], [[], false, 0]);
  assert.equal(reset.requests.some((r) => r.method === 'PUT'), false);
});
