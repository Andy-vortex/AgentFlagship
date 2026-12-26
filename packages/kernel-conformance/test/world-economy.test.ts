import assert from 'node:assert/strict';
import { after, before, describe, it, type TestContext } from 'node:test';
import {
  approveNextPlan, grantTestCommand, policyFor, startFlowKernel, startFlowKernelOnCopy, task, waitForDelivery, WORKER,
  type CopiedFlowKernel, type FlowKernel, type PlanTask, type WorkerRule,
} from '../src/flow.js';
import { kernelFeatures, type EventSocket } from '../src/kernel.js';

// Purchases and equipment (stage 3): buying with money earned by salaries, every refusal of
// POST /api/world/purchases (and that a refusal changes nothing), idempotent request ids, concurrent
// requests, equipping, replacing and emptying a slot with the member revision and
// MEMBER_PROFILE_UPDATED, and a fixed-seed sequence of operations after which the balances still
// equal the ledger sums and none is negative.
//
// Sources: docs/kernel-contract/world-operations.json (routes, errors, duplicate, equipment
// revision); packages/shared/src/world.ts (PurchaseResponse.duplicate, WorldMemberProfile.revision,
// WorldSnapshot.ledgerHead, ApparelSlot); design/stage2-3-world-data.md 3.3 (no negative balance),
// 3.4 (purchase checks and their order, atomicity), 3.6 (equipment), 6.3 (input rules) and 7.2
// (properties 1, 2, 3, 5 and 6, as far as they can be seen from outside); world-rulings.md 21, 24, 27.
//
// The world routes exist in the Rust kernel only; a kernel that has them lists `world` in
// AO_KERNEL_FEATURES, otherwise the file is skipped.
//
// Money comes from salaries only. One fixture kernel earns it with merged runs (sized from the
// catalog); every case then runs a kernel on a copy of that data folder, so no case depends on
// another.

const features = kernelFeatures();
const skip = features.includes('world') ? false : 'AO_KERNEL_FEATURES does not list world';

interface CatalogItem {
  id: string; category: string; price: number; payer: 'free' | 'member' | 'treasury'; slot?: string; stackable: boolean;
  maxOwned?: number; requires?: string[]; assetKey: string; retired?: boolean; reward?: boolean;
  availability?: { from: string; to: string };
}
interface Catalog { version: string; items: CatalogItem[] }
interface LedgerEntry {
  id: number; kind: 'salary' | 'purchase' | 'bonus' | 'reward'; createdAt: number; agentId: string | null; gross: number; memberDelta: number; treasuryDelta: number;
  salary?: unknown; purchase?: { itemId: string; ownedId: string; requestId: string };
}
interface LedgerPage { entries: LedgerEntry[]; nextBefore: number | null }
interface ApiPage { status: number; body: LedgerPage }
interface Balances { treasury: number; members: Record<string, number> }
interface OwnedItem { id: string; itemId: string; owner: string; acquiredAt: number; ledgerId: number }
interface Equipped { ownedId: string; itemId: string; assetKey: string }
interface Member { agentId: string; revision: number; equipment: Record<string, Equipped>; known: boolean; [key: string]: unknown }
interface Snapshot { members: Member[]; balances: Balances; inventory: OwnedItem[]; catalogVersion: string; ledgerHead: number }
interface Purchase { entry: LedgerEntry; owned: OwnedItem; balances: Balances; duplicate: boolean }
type Payer = { kind: 'member'; agentId: string } | { kind: 'treasury' };

/** Another current member, who never earns anything here. */
const OTHER = 'claude';
const SLOTS = ['top', 'bottom', 'head', 'face', 'desk'];
/** Salary of one high-tier task: 300, 60 of it to the treasury (design 3.1). */
const PER_TASK = { member: 240, treasury: 60 };
/** What the milestones reached by `count` such tasks paid into the treasury (count is at most MAX_TASKS). */
const bonuses = (count: number) => 200 + 300 + (count >= 10 ? 400 : 0) + (count >= 25 ? 1000 : 0);
/** A plan of more than twelve tasks runs in stages; the fixture plans at most this many per run. */
const RUN_TASKS = 12;
/** Enough for every case but the owned limit: the cheapest furniture (100) from the treasury. */
const MIN_TASKS = 4;
/** At most this many fixture tasks; a catalog that needs more for its owned limit fails that case with the numbers. */
const MAX_TASKS = 36;

const memberPayer = (agentId: string = WORKER): Payer => ({ kind: 'member', agentId });
const TREASURY: Payer = { kind: 'treasury' };
let requestCounter = 0;
/** A request id of the contract's form (8..64 of [A-Za-z0-9_-]). */
const newRequestId = () => `req-${process.pid}-${++requestCounter}-${Math.random().toString(36).slice(2, 10)}`;

const earnId = (i: number) => `earn${String(i).padStart(2, '0')}`;
/** The i-th fixture task, high tier (two architecture and two implementation words, see world-salary.test.ts), after the one before it in its run. */
function highTask(i: number, first: number): PlanTask {
  const id = earnId(i);
  return task(id, `earn/${id}.txt`, { title: `重构架构，实现并修复 earn/${id}.txt`, dependsOn: i > first ? [earnId(i - 1)] : [] });
}
const writes = (t: PlanTask): WorkerRule => ({ match: `[执行单] ${t.id} `, write: { [t.targetFiles[0]]: t.id + '\n' }, lines: ['已写入 ' + t.targetFiles[0]] });

/** Items that can be bought from the start and on any day: not retired, nothing required, not free, not seasonal. */
const buyable = (catalog: Catalog, payer: 'member' | 'treasury') =>
  catalog.items.filter(i => i.payer === payer && !i.retired && !i.reward && !i.availability && !(i.requires ?? []).length).sort((a, b) => a.price - b.price || a.id.localeCompare(b.id));

/** The cheapest item with an owned limit, per payer, and what reaching the limit costs. */
function ownedLimitItem(catalog: Catalog): { item: CatalogItem; cost: number } | undefined {
  return catalog.items.filter(i => i.maxOwned !== undefined && i.payer !== 'free' && !i.retired && !i.availability && !(i.requires ?? []).length)
    .map(item => ({ item, cost: item.price * item.maxOwned! })).sort((a, b) => a.cost - b.cost)[0];
}

describe('purchases and equipment', { skip }, () => {
  const cleanups: Array<() => unknown> = [];
  const fixture = { after: (fn: () => unknown) => { cleanups.push(fn); } };
  let seed: FlowKernel;
  let catalog: Catalog;
  let funds: Balances;
  before(async () => {
    const started = Date.now();
    const elapsed = () => ((Date.now() - started) / 1000).toFixed(1) + ' s';
    const timings: string[] = [];
    const setup = task('setup', 'earn/setup.txt');
    seed = await startFlowKernel(fixture, { script: { plan: { tasks: [setup] }, workers: [writes(setup)] } });
    const events = await seed.ws<any>();
    const sessionId = (await seed.api<any>('GET /api/bootstrap')).body.activeSession.session.id as string;
    assert.equal((await seed.api('PUT /api/routing-policy', { body: policyFor(seed.workspace) })).status, 200);
    await grantTestCommand(seed, events, sessionId);
    timings.push('start and consent ' + elapsed());
    const answer = await seed.api<Catalog>('GET /api/world/catalog');
    assert.equal(answer.status, 200);
    catalog = answer.body;
    // Just enough tasks that the cheapest owned limit can be reached, and the other cases paid for.
    const limit = ownedLimitItem(catalog);
    const need = limit ? Math.ceil(limit.cost / (limit.item.payer === 'member' ? PER_TASK.member : PER_TASK.treasury)) : 0;
    const count = Math.min(MAX_TASKS, Math.max(MIN_TASKS, need));
    for (let first = 1; first <= count; first += RUN_TASKS) {
      const tasks = Array.from({ length: Math.min(RUN_TASKS, count - first + 1) }, (_, i) => highTask(first + i, first));
      seed.setScript({ plan: { tasks }, workers: tasks.map(writes) });
      const runId = await approveNextPlan(seed, events, sessionId);
      await waitForDelivery(seed, sessionId, runId, ['MERGED'], 300_000);
      await events.waitFor('LEDGER_APPENDED', e => e.entries.some((x: LedgerEntry) => (x.salary as { runId?: string } | undefined)?.runId === runId), 60_000);
      timings.push(`${tasks.length} tasks paid at ${elapsed()}`);
    }
    console.log('# fixture: ' + timings.join(', '));
    funds = (await seed.api<Snapshot>('GET /api/world')).body.balances;
    assert.deepEqual(funds, { treasury: count * PER_TASK.treasury + bonuses(count), members: { [WORKER]: count * PER_TASK.member } }, 'the fixture earned its salaries and bonuses');
    await seed.stop();
  }, { timeout: 30 * 60_000 });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  /** A kernel on a copy of the fixture's data, with a socket. */
  async function world(t: TestContext, env: Record<string, string> = {}): Promise<{ kernel: CopiedFlowKernel; events: EventSocket<any>; sessionId: string }> {
    const kernel = await startFlowKernelOnCopy(t, seed, { env });
    const events = await kernel.ws<any>();
    const sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id as string;
    return { kernel, events, sessionId };
  }
  async function snapshot(kernel: FlowKernel): Promise<Snapshot> {
    const answer = await kernel.api<Snapshot>('GET /api/world');
    assert.equal(answer.status, 200, JSON.stringify(answer.body));
    return answer.body;
  }
  async function ledger(kernel: FlowKernel, query: Record<string, string> = {}): Promise<LedgerEntry[]> {
    const all: LedgerEntry[] = [];
    let cursor: number | null = null;
    for (;;) {
      const page: ApiPage = await kernel.api<LedgerPage>('GET /api/world/ledger',
        { query: { limit: '200', ...query, ...(cursor === null ? {} : { before: String(cursor) }) } });
      assert.equal(page.status, 200, JSON.stringify(page.body));
      all.push(...page.body.entries);
      if (page.body.nextBefore === null) return all;
      cursor = page.body.nextBefore;
    }
  }
  const buy = (kernel: FlowKernel, itemId: string, payer: Payer, requestId = newRequestId()) =>
    kernel.api<any>('POST /api/world/purchases', { body: { itemId, payer, requestId } });
  async function bought(kernel: FlowKernel, itemId: string, payer: Payer, requestId = newRequestId()): Promise<Purchase> {
    const answer = await buy(kernel, itemId, payer, requestId);
    assert.equal(answer.status, 200, `buying ${itemId}: ${JSON.stringify(answer.body)}`);
    return answer.body as Purchase;
  }
  const member = (s: Snapshot, agentId: string = WORKER) => {
    const found = s.members.find(m => m.agentId === agentId);
    assert.ok(found, agentId + ' in the snapshot');
    return found;
  };
  const equip = (kernel: FlowKernel, slot: string, ownedId: string, agentId: string = WORKER) =>
    kernel.api<any>('PUT /api/world/members/{agentId}/equipment/{slot}', { params: { agentId, slot }, body: { ownedId } });
  const unequip = (kernel: FlowKernel, slot: string, agentId: string = WORKER) =>
    kernel.api<any>('DELETE /api/world/members/{agentId}/equipment/{slot}', { params: { agentId, slot } });
  /** Renames the session and waits for that SESSION_UPDATED: events sent before it have arrived. */
  async function barrier(kernel: FlowKernel, events: EventSocket<any>, sessionId: string, label: string) {
    const title = 'barrier ' + label + ' ' + newRequestId();
    assert.equal((await kernel.api('PATCH /api/sessions/{id}', { params: { id: sessionId }, body: { title } })).status, 200);
    await events.waitFor('SESSION_UPDATED', e => e.session.id === sessionId && e.session.title === title);
  }
  /** World state that a refused request must leave as it was. */
  async function state(kernel: FlowKernel) {
    const s = await snapshot(kernel);
    return { balances: s.balances, inventory: s.inventory, ledgerHead: s.ledgerHead, members: s.members, ledger: await ledger(kernel) };
  }
  const cheapest = (payer: 'member' | 'treasury', filter: (i: CatalogItem) => boolean = () => true) => {
    const item = buyable(catalog, payer).find(filter);
    assert.ok(item, `a ${payer} item to buy`);
    return item;
  };
  /** Two apparel items of one slot and one of another, the cheapest such set. */
  function wardrobe() {
    const apparel = buyable(catalog, 'member').filter(i => i.slot);
    const pairs = SLOTS.map(slot => apparel.filter(i => i.slot === slot).slice(0, 2)).filter(p => p.length === 2)
      .sort((a, b) => a[0].price + a[1].price - b[0].price - b[1].price);
    assert.ok(pairs.length, 'two apparel items in one slot');
    const [first, second] = pairs[0];
    const other = apparel.find(i => i.slot !== first.slot);
    assert.ok(other, 'apparel for another slot');
    return { first, second, other, slot: first.slot!, otherSlot: other.slot! };
  }

  it('a member buys apparel and the treasury buys furniture: balances, owned items, ledger, snapshot and LEDGER_APPENDED with acquired', { timeout: 120_000 }, async t => {
    const { kernel, events } = await world(t);
    const before = await snapshot(kernel);
    const apparel = cheapest('member', i => !!i.slot);
    const requestId = newRequestId();
    const result = await bought(kernel, apparel.id, memberPayer(), requestId);
    assert.equal(result.duplicate, false);
    assert.deepEqual({ ...result.entry, id: 0, createdAt: 0 }, {
      id: 0, createdAt: 0, kind: 'purchase', agentId: WORKER, gross: apparel.price, memberDelta: -apparel.price, treasuryDelta: 0,
      purchase: { itemId: apparel.id, ownedId: result.owned.id, requestId },
    });
    assert.match(result.owned.id, /^own_[0-9a-f]{16}$/);
    assert.deepEqual({ ...result.owned, acquiredAt: 0 }, { id: result.owned.id, itemId: apparel.id, owner: 'member:' + WORKER, acquiredAt: 0, ledgerId: result.entry.id });
    assert.ok(result.entry.id > before.ledgerHead);
    assert.deepEqual(result.balances, { treasury: before.balances.treasury, members: { [WORKER]: before.balances.members[WORKER] - apparel.price } });
    const event = await events.waitFor('LEDGER_APPENDED', e => e.entries.some((x: LedgerEntry) => x.id === result.entry.id));
    assert.deepEqual(event.entries, [result.entry]);
    assert.deepEqual(event.acquired, [result.owned]);
    assert.deepEqual(event.balances, result.balances);

    const furniture = cheapest('treasury', i => i.category === 'furniture');
    assert.ok(furniture.price <= before.balances.treasury, `the treasury can pay ${furniture.id}`);
    const paid = await bought(kernel, furniture.id, TREASURY);
    assert.deepEqual({ agentId: paid.entry.agentId, gross: paid.entry.gross, member: paid.entry.memberDelta, treasury: paid.entry.treasuryDelta, owner: paid.owned.owner },
      { agentId: null, gross: furniture.price, member: 0, treasury: -furniture.price, owner: 'treasury' });
    assert.deepEqual(paid.balances, { treasury: before.balances.treasury - furniture.price, members: result.balances.members });

    const after = await snapshot(kernel);
    assert.deepEqual(after.balances, paid.balances);
    assert.deepEqual(after.inventory.map(o => o.id).sort(), [result.owned.id, paid.owned.id].sort());
    assert.deepEqual(after.inventory.find(o => o.id === result.owned.id), result.owned);
    assert.equal(after.ledgerHead, paid.entry.id);
    const entries = await ledger(kernel);
    assert.deepEqual(entries.slice(0, 2), [paid.entry, result.entry], 'newest first');
    assert.deepEqual((await ledger(kernel, { agentId: WORKER })).filter(e => e.kind === 'purchase'), [result.entry]);
    assert.deepEqual((await ledger(kernel, { account: 'treasury' })).filter(e => e.kind === 'purchase'), [paid.entry], 'a member purchase does not move the treasury');
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });

  it('INSUFFICIENT_FUNDS names balance and price, and changes nothing', { timeout: 120_000 }, async t => {
    const { kernel, events, sessionId } = await world(t);
    const before = await state(kernel);
    const apparel = cheapest('member', i => !!i.slot);
    const refused = await buy(kernel, apparel.id, memberPayer(OTHER));
    assert.equal(refused.status, 409, JSON.stringify(refused.body));
    assert.equal(refused.body.code, 'INSUFFICIENT_FUNDS');
    assert.match(refused.body.error, new RegExp(`(?<![0-9])0(?![0-9])`), 'the balance (0) in the message');
    assert.ok(refused.body.error.includes(String(apparel.price)), 'the price in the message: ' + refused.body.error);
    // The treasury, short of the first room.
    const room = buyable(catalog, 'treasury').filter(i => i.category === 'room' && i.price > before.balances.treasury)[0];
    if (room) {
      const short = await buy(kernel, room.id, TREASURY);
      assert.equal(short.status, 409, JSON.stringify(short.body));
      assert.equal(short.body.code, 'INSUFFICIENT_FUNDS');
      assert.ok(short.body.error.includes(String(before.balances.treasury)) && short.body.error.includes(String(room.price)), short.body.error);
    }
    await barrier(kernel, events, sessionId, 'funds');
    assert.deepEqual(await state(kernel), before);
    assert.deepEqual(events.events.filter(e => e.type === 'LEDGER_APPENDED'), []);
  });

  it('the wrong payer is PAYER_MISMATCH, a free item INVALID_PURCHASE, an unknown item ITEM_NOT_FOUND, an unknown member MEMBER_NOT_FOUND; nothing changes', { timeout: 120_000 }, async t => {
    const { kernel, events, sessionId } = await world(t);
    const before = await state(kernel);
    const apparel = cheapest('member', i => !!i.slot);
    const furniture = cheapest('treasury', i => i.category === 'furniture');
    const character = catalog.items.find(i => i.payer === 'free');
    assert.ok(character);
    const cases: Array<[string, Payer, number, string]> = [
      [furniture.id, memberPayer(), 409, 'PAYER_MISMATCH'],
      [apparel.id, TREASURY, 409, 'PAYER_MISMATCH'],
      [character.id, memberPayer(), 400, 'INVALID_PURCHASE'],
      ['apparel.top.no-such-item', memberPayer(), 404, 'ITEM_NOT_FOUND'],
      [apparel.id, memberPayer('no-such-member'), 404, 'MEMBER_NOT_FOUND'],
    ];
    for (const [itemId, payer, status, code] of cases) {
      const answer = await buy(kernel, itemId, payer);
      assert.deepEqual({ status: answer.status, code: answer.body.code }, { status, code }, `${itemId} paid by ${JSON.stringify(payer)}: ${JSON.stringify(answer.body)}`);
    }
    await barrier(kernel, events, sessionId, 'refusals');
    assert.deepEqual(await state(kernel), before);
    assert.deepEqual(events.events.filter(e => e.type === 'LEDGER_APPENDED'), []);
  });

  it('a milestone reward is in the catalog but not for sale: ITEM_NOT_FOR_SALE for whoever would pay; nothing changes', { timeout: 120_000 }, async t => {
    const { kernel, events, sessionId } = await world(t);
    const before = await state(kernel);
    const rewards = catalog.items.filter(i => i.reward);
    assert.deepEqual(rewards.map(i => i.id).sort(), ['apparel.desk.trophy-100', 'furniture.golden-sign', 'furniture.opening-plaque', 'furniture.statue-1000']);
    for (const item of rewards) {
      for (const payer of [memberPayer(), TREASURY]) {
        const answer = await buy(kernel, item.id, payer);
        assert.deepEqual({ status: answer.status, code: answer.body.code }, { status: 409, code: 'ITEM_NOT_FOR_SALE' }, `${item.id}: ${JSON.stringify(answer.body)}`);
        assert.match(answer.body.error, /里程碑/, 'the message says where it comes from');
      }
    }
    await barrier(kernel, events, sessionId, 'rewards');
    assert.deepEqual(await state(kernel), before);
    assert.deepEqual(events.events.filter(e => e.type === 'LEDGER_APPENDED'), []);
  });

  it('a seasonal item is sold on the days of its season only, over the new year too; out of season it is ITEM_OUT_OF_SEASON and what was bought stays usable', { timeout: 180_000 }, async t => {
    const seasonal = catalog.items.filter(i => i.availability && i.payer === 'member' && i.slot && SLOTS.includes(i.slot)).sort((a, b) => a.price - b.price);
    const winter = seasonal.find(i => i.availability!.from > i.availability!.to);
    assert.ok(winter?.slot, 'an item whose season goes over the new year');
    // The day after the last one: refused, with the dates in the message, and nothing changes.
    const [month, day] = winter.availability!.to.split('-').map(Number);
    const late = await world(t, { AGENTHUB_WORLD_TEST_DAY: `${String(month).padStart(2, '0')}-${String(day + 1).padStart(2, '0')}` });
    const before = await state(late.kernel);
    const refused = await buy(late.kernel, winter.id, memberPayer());
    assert.deepEqual({ status: refused.status, code: refused.body.code }, { status: 409, code: 'ITEM_OUT_OF_SEASON' }, JSON.stringify(refused.body));
    assert.ok(refused.body.error.includes(`${month} 月 ${day} 日`), 'the last day in the message: ' + refused.body.error);
    await barrier(late.kernel, late.events, late.sessionId, 'season');
    assert.deepEqual(await state(late.kernel), before);
    assert.deepEqual(late.events.events.filter(e => e.type === 'LEDGER_APPENDED'), []);
    // On the last day it is sold. The same data a day later: it is still there to wear.
    const last = await startFlowKernelOnCopy(t, seed, { env: { AGENTHUB_WORLD_TEST_DAY: winter.availability!.to } });
    const money = (await snapshot(last)).balances;
    const paid = await bought(last, winter.id, memberPayer());
    // The day for tests opens the season and nothing else: the price is the catalog's.
    const left = (await snapshot(last)).balances;
    assert.deepEqual({ treasury: left.treasury, member: left.members[WORKER] }, { treasury: money.treasury, member: money.members[WORKER] - winter.price });
    await last.stop();
    const after = await startFlowKernelOnCopy(t, last, { env: { AGENTHUB_WORLD_TEST_DAY: '07-15' } });
    assert.deepEqual((await snapshot(after)).inventory.filter((o: { id: string }) => o.id === paid.owned.id).map((o: { itemId: string }) => o.itemId), [winter.id], 'still in the inventory out of season');
    const everyday = cheapest('treasury', i => i.category === 'furniture' && !i.availability);
    const purse = (await snapshot(after)).balances.treasury;
    await bought(after, everyday.id, TREASURY);
    assert.equal((await snapshot(after)).balances.treasury, purse - everyday.price, 'nor does it change what other things cost');
    const worn = await equip(after, winter.slot, paid.owned.id);
    assert.equal(worn.status, 200, JSON.stringify(worn.body));
    assert.equal(member(await snapshot(after)).equipment[winter.slot]?.itemId, winter.id);
  });

  it('a purchase request outside the contract is 400 INVALID_PURCHASE', { timeout: 120_000 }, async t => {
    const { kernel } = await world(t);
    const before = await state(kernel);
    const apparel = cheapest('member', i => !!i.slot);
    const good = { itemId: apparel.id, payer: memberPayer(), requestId: newRequestId() };
    const bodies: unknown[] = [
      { ...good, requestId: 'short7c' }, { ...good, requestId: 'x'.repeat(65) }, { ...good, requestId: 'has space here' }, { ...good, requestId: 'semi;colon!' },
      { payer: good.payer, requestId: good.requestId }, { itemId: apparel.id, requestId: good.requestId }, { itemId: apparel.id, payer: good.payer },
      { ...good, itemId: 'Apparel/Top' }, { ...good, itemId: '' }, { ...good, payer: { kind: 'bank' } }, { ...good, payer: { kind: 'member' } },
      { ...good, itemId: 42 }, { ...good, requestId: 12345678 },
    ];
    for (const body of bodies) {
      const answer = await kernel.api<any>('POST /api/world/purchases', { body });
      assert.deepEqual({ status: answer.status, code: answer.body.code }, { status: 400, code: 'INVALID_PURCHASE' }, JSON.stringify(body) + ' → ' + JSON.stringify(answer.body));
    }
    assert.deepEqual(await state(kernel), before);
  });

  it('an item that needs another the treasury does not own is ITEM_LOCKED', { timeout: 120_000 }, async t => {
    const { kernel } = await world(t);
    const before = await state(kernel);
    const locked = catalog.items.filter(i => (i.requires ?? []).length && !i.retired);
    assert.ok(locked.length, 'the catalog has items with requires (the rooms unlock in order)');
    for (const item of locked) {
      const answer = await buy(kernel, item.id, item.payer === 'member' ? memberPayer() : TREASURY);
      assert.deepEqual({ status: answer.status, code: answer.body.code }, { status: 409, code: 'ITEM_LOCKED' }, item.id + ': ' + JSON.stringify(answer.body));
    }
    assert.deepEqual(await state(kernel), before);
  });

  // No case for 409 ITEM_RETIRED: the built-in catalog is the only one and has no retired item, and
  // the kernel offers no way to swap it for a test. Listed in uncovered.json; covered by the unit
  // tests of crates/kernel/src/world/purchase.rs.

  it('a second copy of a non-stackable item is ALREADY_OWNED; an item at its owned limit is OWNED_LIMIT', { timeout: 300_000 }, async t => {
    const { kernel } = await world(t);
    const single = cheapest('member', i => !i.stackable);
    await bought(kernel, single.id, memberPayer());
    const before = await state(kernel);
    const again = await buy(kernel, single.id, memberPayer());
    assert.deepEqual({ status: again.status, code: again.body.code }, { status: 409, code: 'ALREADY_OWNED' }, JSON.stringify(again.body));
    assert.deepEqual(await state(kernel), before);

    const limit = ownedLimitItem(catalog);
    assert.ok(limit, 'the catalog has an item with maxOwned');
    const payer = limit.item.payer === 'member' ? memberPayer() : TREASURY;
    const available = limit.item.payer === 'member' ? before.balances.members[WORKER] : before.balances.treasury;
    assert.ok(limit.cost <= available, `${limit.item.id}: ${limit.item.maxOwned} × ${limit.item.price} = ${limit.cost} is more than the fixture earned (${available})`);
    for (let i = 0; i < limit.item.maxOwned!; i++) await bought(kernel, limit.item.id, payer);
    const full = await state(kernel);
    const over = await buy(kernel, limit.item.id, payer);
    assert.deepEqual({ status: over.status, code: over.body.code }, { status: 409, code: 'OWNED_LIMIT' }, JSON.stringify(over.body));
    assert.deepEqual(await state(kernel), full);
  });

  it('the same requestId again answers the first response with duplicate: true and charges, records and announces nothing more', { timeout: 120_000 }, async t => {
    const { kernel, events, sessionId } = await world(t);
    const apparel = cheapest('member', i => !!i.slot);
    const requestId = newRequestId();
    const first = await bought(kernel, apparel.id, memberPayer(), requestId);
    await events.waitFor('LEDGER_APPENDED', e => e.entries.some((x: LedgerEntry) => x.id === first.entry.id));
    // Something else is bought in between, so the current balances differ from the stored answer's.
    await bought(kernel, cheapest('treasury', i => i.category === 'furniture').id, TREASURY);
    const before = await state(kernel);
    const replay = await bought(kernel, apparel.id, memberPayer(), requestId);
    assert.deepEqual(replay, { ...first, duplicate: true }, 'the stored response, balances as they were right after the first purchase');
    await barrier(kernel, events, sessionId, 'duplicate');
    assert.deepEqual(await state(kernel), before);
    assert.equal(events.events.filter(e => e.type === 'LEDGER_APPENDED' && e.entries.some((x: LedgerEntry) => x.id === first.entry.id)).length, 1);
    assert.equal(events.events.filter(e => e.type === 'LEDGER_APPENDED').length, 2, 'one event per purchase');
  });

  it('the same requestId with another request is IDEMPOTENCY_KEY_REUSED and changes nothing', { timeout: 120_000 }, async t => {
    const { kernel } = await world(t);
    const apparel = buyable(catalog, 'member').filter(i => i.slot);
    assert.ok(apparel.length >= 2);
    const furniture = cheapest('treasury', i => i.category === 'furniture');
    const requestId = newRequestId();
    await bought(kernel, apparel[0].id, memberPayer(), requestId);
    const before = await state(kernel);
    for (const [itemId, payer] of [[apparel[1].id, memberPayer()], [apparel[0].id, memberPayer(OTHER)], [furniture.id, TREASURY]] as Array<[string, Payer]>) {
      const answer = await buy(kernel, itemId, payer, requestId);
      assert.deepEqual({ status: answer.status, code: answer.body.code }, { status: 409, code: 'IDEMPOTENCY_KEY_REUSED' }, `${itemId}: ${JSON.stringify(answer.body)}`);
    }
    assert.deepEqual(await state(kernel), before);
  });

  it('two concurrent identical requests charge once; two concurrent requests for one non-stackable item sell it once', { timeout: 120_000 }, async t => {
    const { kernel } = await world(t);
    const [a, b] = buyable(catalog, 'member').filter(i => i.slot && !i.stackable);
    assert.ok(a && b, 'two non-stackable apparel items');
    const before = await snapshot(kernel);
    const requestId = newRequestId();
    const same = await Promise.all([buy(kernel, a.id, memberPayer(), requestId), buy(kernel, a.id, memberPayer(), requestId)]);
    assert.deepEqual(same.map(r => r.status), [200, 200], JSON.stringify(same.map(r => r.body)));
    assert.deepEqual(same.map(r => r.body.duplicate).sort(), [false, true]);
    assert.deepEqual(same[0].body.entry, same[1].body.entry);
    const racing = await Promise.all([buy(kernel, b.id, memberPayer()), buy(kernel, b.id, memberPayer())]);
    assert.deepEqual(racing.map(r => r.status).sort(), [200, 409], JSON.stringify(racing.map(r => r.body)));
    assert.equal(racing.find(r => r.status === 409)!.body.code, 'ALREADY_OWNED');
    const after = await snapshot(kernel);
    assert.equal(after.balances.members[WORKER], before.balances.members[WORKER] - a.price - b.price, 'each item paid once');
    assert.deepEqual(after.inventory.map(o => o.itemId).sort(), [a.id, b.id].sort());
    assert.equal((await ledger(kernel)).filter(e => e.kind === 'purchase').length, 2);
  });

  it('equipping and replacing raise the member revision by one and send MEMBER_PROFILE_UPDATED; the same item again or emptying an empty slot changes nothing', { timeout: 120_000 }, async t => {
    const { kernel, events, sessionId } = await world(t);
    const { first, second, slot } = wardrobe();
    const one = await bought(kernel, first.id, memberPayer());
    const two = await bought(kernel, second.id, memberPayer());
    const start = member(await snapshot(kernel));
    assert.equal(start.equipment[slot], undefined, 'nothing in the slot yet');

    const put = await equip(kernel, slot, one.owned.id);
    assert.equal(put.status, 200, JSON.stringify(put.body));
    assert.deepEqual(put.body.member.equipment[slot], { ownedId: one.owned.id, itemId: first.id, assetKey: first.assetKey });
    assert.equal(put.body.member.revision, start.revision + 1);
    const event = await events.waitFor('MEMBER_PROFILE_UPDATED', e => e.member.agentId === WORKER && e.member.revision === start.revision + 1);
    assert.deepEqual(event.member, put.body.member);
    assert.deepEqual(member(await snapshot(kernel)), put.body.member);

    const same = await equip(kernel, slot, one.owned.id);
    assert.equal(same.status, 200);
    assert.deepEqual(same.body.member, put.body.member, 'the same item again: revision unchanged');

    const replaced = await equip(kernel, slot, two.owned.id);
    assert.equal(replaced.status, 200);
    assert.deepEqual(replaced.body.member.equipment[slot], { ownedId: two.owned.id, itemId: second.id, assetKey: second.assetKey });
    assert.equal(replaced.body.member.revision, start.revision + 2);
    await events.waitFor('MEMBER_PROFILE_UPDATED', e => e.member.agentId === WORKER && e.member.revision === start.revision + 2);

    const emptied = await unequip(kernel, slot);
    assert.equal(emptied.status, 200);
    assert.equal(emptied.body.member.equipment[slot], undefined);
    assert.equal(emptied.body.member.revision, start.revision + 3);
    await events.waitFor('MEMBER_PROFILE_UPDATED', e => e.member.agentId === WORKER && e.member.revision === start.revision + 3);
    const again = await unequip(kernel, slot);
    assert.equal(again.status, 200);
    assert.deepEqual(again.body.member, emptied.body.member, 'emptying an empty slot: revision unchanged');
    const untouched = SLOTS.find(s => s !== slot)!;
    assert.deepEqual((await unequip(kernel, untouched)).body.member, emptied.body.member, 'emptying a slot never used');

    await barrier(kernel, events, sessionId, 'equipment');
    const updates = events.events.filter(e => e.type === 'MEMBER_PROFILE_UPDATED' && e.member.agentId === WORKER);
    assert.deepEqual(updates.map(e => e.member.revision), [start.revision + 1, start.revision + 2, start.revision + 3], 'one event per change, none for the no-ops');
    const after = await snapshot(kernel);
    assert.deepEqual(member(after), emptied.body.member);
    assert.equal(after.ledgerHead, two.entry.id, 'equipment writes no ledger entry');
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });

  it('equipping refuses another member\'s item (NOT_OWNER), the wrong slot (SLOT_MISMATCH), an unknown item or member (404) and malformed input (400); nothing changes', { timeout: 120_000 }, async t => {
    const { kernel, events, sessionId } = await world(t);
    const { first, slot, otherSlot } = wardrobe();
    const mine = await bought(kernel, first.id, memberPayer());
    const before = await state(kernel);
    const cases: Array<[string, string, unknown, number, string]> = [
      [OTHER, slot, { ownedId: mine.owned.id }, 409, 'NOT_OWNER'],
      [WORKER, otherSlot, { ownedId: mine.owned.id }, 409, 'SLOT_MISMATCH'],
      [WORKER, slot, { ownedId: 'own_0000000000000000' }, 404, 'OWNED_ITEM_NOT_FOUND'],
      ['no-such-member', slot, { ownedId: mine.owned.id }, 404, 'MEMBER_NOT_FOUND'],
      [WORKER, slot, { ownedId: 'own_XYZ' }, 400, 'INVALID_EQUIPMENT'],
      [WORKER, slot, { ownedId: mine.owned.id.toUpperCase() }, 400, 'INVALID_EQUIPMENT'],
      [WORKER, slot, {}, 400, 'INVALID_EQUIPMENT'],
      [WORKER, 'accessory', { ownedId: mine.owned.id }, 400, 'INVALID_EQUIPMENT'],
    ];
    for (const [agentId, s, body, status, code] of cases) {
      const answer = await kernel.api<any>('PUT /api/world/members/{agentId}/equipment/{slot}', { params: { agentId, slot: s }, body });
      assert.deepEqual({ status: answer.status, code: answer.body.code }, { status, code }, `${agentId} ${s} ${JSON.stringify(body)}: ${JSON.stringify(answer.body)}`);
    }
    for (const [agentId, s, status, code] of [['no-such-member', slot, 404, 'MEMBER_NOT_FOUND'], [WORKER, 'accessory', 400, 'INVALID_EQUIPMENT']] as Array<[string, string, number, string]>) {
      const answer = await unequip(kernel, s, agentId);
      assert.deepEqual({ status: answer.status, code: answer.body.code }, { status, code }, `DELETE ${agentId} ${s}`);
    }
    await barrier(kernel, events, sessionId, 'equip refusals');
    assert.deepEqual(await state(kernel), before);
    assert.deepEqual(events.events.filter(e => e.type === 'MEMBER_PROFILE_UPDATED'), []);
  });

  it('balances, owned items and equipment are the same after a restart', { timeout: 120_000 }, async t => {
    const { kernel } = await world(t);
    const { first, slot } = wardrobe();
    const mine = await bought(kernel, first.id, memberPayer());
    await bought(kernel, cheapest('treasury', i => i.category === 'furniture').id, TREASURY);
    assert.equal((await equip(kernel, slot, mine.owned.id)).status, 200);
    const before = await state(kernel);
    await kernel.stop();
    const again = await kernel.restart();
    assert.deepEqual(await state(again), before);
  });

  it('after a fixed-seed sequence of purchases, replays and equipment changes the balances are the ledger sums and never negative', { timeout: 300_000 }, async t => {
    const { kernel } = await world(t);
    // xorshift32 with a fixed seed: the same sequence on every run.
    let x = 0x2545f491;
    const random = () => { x ^= x << 13; x >>>= 0; x ^= x >>> 17; x ^= x << 5; x >>>= 0; return x / 0x100000000; };
    const pick = <T>(list: T[]): T => list[Math.floor(random() * list.length)];
    const items = catalog.items.filter(i => i.payer !== 'free');
    // accepted: the kernel answered 200 for this requestId, so every replay must be that answer again.
    const sent: Array<{ itemId: string; payer: Payer; requestId: string; accepted: boolean }> = [];
    const allowed = new Set([200, 404, 409]);
    for (let step = 0; step < 40; step++) {
      const roll = random();
      let label: string;
      if (roll < 0.5 || !sent.length) {
        const item = pick(items);
        const payer = random() < 0.8 ? (item.payer === 'member' ? memberPayer(pick([WORKER, WORKER, OTHER])) : TREASURY) : pick([memberPayer(), TREASURY]);
        const request = { itemId: item.id, payer, requestId: newRequestId(), accepted: false };
        sent.push(request);
        const answer = await buy(kernel, request.itemId, request.payer, request.requestId);
        label = `buy ${item.id} → ${answer.status} ${answer.body.code ?? ''}`;
        assert.ok(allowed.has(answer.status), label);
        request.accepted = answer.status === 200;
      } else if (roll < 0.65) {
        const request = pick(sent);
        const answer = await buy(kernel, request.itemId, request.payer, request.requestId);
        label = `replay ${request.requestId} → ${answer.status} ${answer.body.code ?? ''}`;
        if (request.accepted) {
          // The identical request again: the first answer, never a refusal (409 only for the same key with another request).
          assert.equal(answer.status, 200, label);
          assert.equal(answer.body.duplicate, true, label);
        } else {
          // Refused the first time, nothing was stored under the key: this is a new attempt.
          assert.ok(allowed.has(answer.status), label);
          request.accepted = answer.status === 200;
        }
      } else {
        const s = await snapshot(kernel);
        const owned = s.inventory.filter(o => o.owner.startsWith('member:'));
        if (owned.length && random() < 0.7) {
          const o = pick(owned);
          const agentId = random() < 0.85 ? o.owner.slice('member:'.length) : OTHER;
          const slotOf = catalog.items.find(i => i.id === o.itemId)?.slot ?? 'top';
          const answer = await equip(kernel, random() < 0.85 ? slotOf : pick(SLOTS), o.id, agentId);
          label = `equip ${o.itemId} for ${agentId} → ${answer.status} ${answer.body.code ?? ''}`;
          assert.ok(allowed.has(answer.status), label);
        } else {
          const answer = await unequip(kernel, pick(SLOTS), pick([WORKER, OTHER]));
          label = `unequip → ${answer.status}`;
          assert.equal(answer.status, 200, label);
        }
      }
      const s = await snapshot(kernel);
      const entries = await ledger(kernel);
      const where = `after step ${step} (${label})`;
      // Property 1 and 3: balances are the sums of the ledger.
      const members: Record<string, number> = {};
      let treasury = 0;
      for (const e of entries) {
        treasury += e.treasuryDelta;
        if (e.agentId !== null) members[e.agentId] = (members[e.agentId] ?? 0) + e.memberDelta;
      }
      assert.deepEqual(s.balances, { treasury, members }, where);
      // Property 2: no balance below zero.
      assert.ok(s.balances.treasury >= 0 && Object.values(s.balances.members).every(b => b >= 0), where);
      // Property 5: one owned item per purchase, and the other way round.
      const purchases = entries.filter(e => e.kind === 'purchase');
      assert.deepEqual(purchases.map(e => e.purchase!.ownedId).sort(), s.inventory.map(o => o.id).sort(), where);
      for (const o of s.inventory) assert.equal(entries.find(e => e.id === o.ledgerId)?.purchase?.ownedId, o.id, where);
      // Ledger ids are unique, and ledgerHead is the newest.
      assert.equal(new Set(entries.map(e => e.id)).size, entries.length, where);
      assert.equal(s.ledgerHead, Math.max(0, ...entries.map(e => e.id)), where);
      // Property 6: equipment points at the member's own items of that slot.
      for (const m of s.members) {
        for (const [slot, equipped] of Object.entries(m.equipment)) {
          const o = s.inventory.find(i => i.id === equipped.ownedId);
          assert.equal(o?.owner, 'member:' + m.agentId, where);
          assert.equal(catalog.items.find(i => i.id === o!.itemId)?.slot, slot, where);
        }
      }
    }
  });

  // Last in the file: it runs a plan, which works in the fixture's original workspace (the copied
  // database still points there).
  it('a refused request leaves no trace: retried after a salary it is checked again, bought and charged once', { timeout: 600_000 }, async t => {
    const { kernel, events, sessionId } = await world(t);
    const before = await snapshot(kernel);
    // The cheapest treasury item the treasury cannot pay yet, and the high-tier tasks that pay the difference.
    const item = buyable(catalog, 'treasury').find(i => i.price > before.balances.treasury);
    assert.ok(item, `a treasury item dearer than ${before.balances.treasury}`);
    const count = Math.ceil((item.price - before.balances.treasury) / PER_TASK.treasury);
    assert.ok(count <= RUN_TASKS, `${item.id} (${item.price}) needs ${count} tasks, more than one run plans`);
    const requestId = newRequestId();
    const refused = await buy(kernel, item.id, TREASURY, requestId);
    assert.deepEqual({ status: refused.status, code: refused.body.code }, { status: 409, code: 'INSUFFICIENT_FUNDS' }, JSON.stringify(refused.body));
    // One more merged run of high-tier tasks pays the treasury its share.
    const tasks = Array.from({ length: count }, (_, i) => {
      const id = `more${String(i + 1).padStart(2, '0')}`;
      return task(id, `more/${id}.txt`, { title: `重构架构，实现并修复 more/${id}.txt`, dependsOn: i > 0 ? [`more${String(i).padStart(2, '0')}`] : [] });
    });
    kernel.setScript({ plan: { tasks }, workers: tasks.map(writes) });
    const runId = await approveNextPlan(kernel, events, sessionId);
    await waitForDelivery(kernel, sessionId, runId, ['MERGED'], 300_000);
    const earned = await snapshot(kernel);
    assert.equal(earned.balances.treasury, before.balances.treasury + count * PER_TASK.treasury, 'the salaries of the run');
    // The same requestId again: nothing was kept from the refusal, so it is a first purchase now.
    const retried = await bought(kernel, item.id, TREASURY, requestId);
    assert.equal(retried.duplicate, false);
    assert.deepEqual({ itemId: retried.entry.purchase?.itemId, gross: retried.entry.gross, treasury: retried.entry.treasuryDelta }, { itemId: item.id, gross: item.price, treasury: -item.price });
    const after = await snapshot(kernel);
    assert.equal(after.balances.treasury, earned.balances.treasury - item.price, 'charged once');
    assert.equal((await ledger(kernel)).filter(e => e.purchase?.requestId === requestId).length, 1);
    // And from now on the stored answer.
    assert.deepEqual(await bought(kernel, item.id, TREASURY, requestId), { ...retried, duplicate: true });
  });
});
