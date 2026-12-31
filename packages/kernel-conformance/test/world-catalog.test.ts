import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it, type TestContext } from 'node:test';
import { parse } from 'yaml';
import { repoRoot } from '../src/contract.js';
import { kernelFeatures, startKernel, type Kernel } from '../src/kernel.js';

// Catalog (stage 3): GET /api/world/catalog answers the built-in catalog as the contract says, with
// the item counts, prices, payers, slots and unlock order of the design, the eight free characters,
// and the version GET /api/world reports.
//
// Sources: docs/kernel-contract/world-operations.json and packages/shared/src/world.ts
// (WorldCatalog, WorldCatalogItem, ApparelSlot, GearSlot, EquipmentSlot);
// design/stage2-3-world-data.md 4.6 point 3 (the eight characters), 6.2 (id and price rules,
// requires) and 8.3 (block W7: the counts); world-rulings.md 2 (price ranges), 11 (currency name),
// 21 (slots) and 22 (asset keys `<slot or category>.<item>.<variant>`), and its B8 ruling
// (character keys); design/ext-world-complete.md 5.2 and 5.4; design/ext-rulings.md part 3
// points 3 and 4.
//
// The world routes exist in the Rust kernel only; a kernel that has them lists `world` in
// AO_KERNEL_FEATURES, otherwise the file is skipped.

const features = kernelFeatures();
const skip = features.includes('world') ? false : 'AO_KERNEL_FEATURES does not list world';

type Category = 'character' | 'apparel' | 'gear' | 'furniture' | 'decor' | 'room' | 'facility' | 'pet';
interface CatalogItem {
  id: string; category: Category; name: string; description?: string; price: number; payer: 'free' | 'member' | 'treasury';
  slot?: string; decorSlot?: string; footprint?: { w: number; d: number }; stackable: boolean; maxOwned?: number;
  requires?: string[]; assetKey: string; retired?: boolean; tags?: string[];
  availability?: { from: string; to: string }; sets?: string[]; reward?: boolean; decorative?: boolean; zone?: string;
}
interface Catalog { version: string; currency: { name: string }; items: CatalogItem[]; sets?: Array<{ id: string; name: string; description?: string }> }

const COUNTED = readFileSync(path.join(repoRoot, 'crates/kernel/src/world/catalog/mod.rs'), 'utf8');
/**
 * Items per category, read from the one place that holds the numbers (EXPECTED_COUNTS of the kernel's catalog module).
 * 并入别的小世界块时由计划方重算。 Sources: design/stage2-3-world-data.md 8.3, block W7, and design/ext-world-complete.md 5.2 as far as it is drawn (2027.2, blocks K6 and SW-E; characters, patterns and hoodies: 2027.3, block SW-C; gear and pets, block SW-B; facilities, block SW-A).
 */
const COUNTS = Object.fromEntries(
  [...(/EXPECTED_COUNTS[^=]*= \[([^;]*?)\];/.exec(COUNTED)?.[1] ?? '').matchAll(/Category::(\w+), (\d+)/g)]
    .map(m => [m[1]!.toLowerCase(), Number(m[2])]),
) as Record<Category, number>;
/** How many sets, read from the same place. */
const SETS = Number(/EXPECTED_SETS: usize = (\d+);/.exec(COUNTED)?.[1]);
/** Who pays: apparel and gear the member; furniture, decor, rooms, facilities and pets the treasury; characters are free. */
const PAYER: Record<Category, CatalogItem['payer']> = { character: 'free', apparel: 'member', gear: 'member', furniture: 'treasury', decor: 'treasury', room: 'treasury', facility: 'treasury', pet: 'treasury' };
/** Price ranges of world-rulings.md 2 and ext-rulings.md part 3 point 3; characters cost nothing. */
const PRICE: Record<Category, [number, number]> = { character: [0, 0], apparel: [60, 400], gear: [100, 800], furniture: [100, 1500], decor: [300, 2000], room: [2000, 10000], facility: [1500, 6000], pet: [800, 3000] };
/** ApparelSlot (equipment routes), apparel item slots (including hand) and GearSlot of packages/shared/src/world.ts. */
const ROUTE_SLOTS = ['top', 'bottom', 'head', 'face', 'desk'];
const APPAREL_SLOTS = ['top', 'bottom', 'head', 'face', 'desk', 'hand'];
const GEAR_SLOTS = ['chair', 'monitor', 'deskset'];
const DECOR_SLOTS = ['floor', 'wall', 'light', 'window'];
/** The sixteen character models (packages/ui/public/models/characters), as catalog ids (design 4.6 point 3) and asset keys (world-rulings.md, B8). */
const CHARACTERS = ['male-a', 'male-b', 'male-c', 'male-d', 'female-a', 'female-b', 'female-c', 'female-d',
  'female-e', 'male-e', 'female-f', 'male-f', 'worker', 'male-g', 'robot', 'alien'];
/** Design 6.2: ids and asset keys. */
const ID = /^[a-z0-9]+(\.[a-z0-9-]+)+$/;
const ASSET_KEY = /^([a-z0-9-]+)\.[a-z0-9-]+\.[a-z0-9-]+$/;

async function catalogOf(t: TestContext): Promise<{ kernel: Kernel; catalog: Catalog }> {
  const kernel = await startKernel(t);
  const answer = await kernel.api<Catalog>('GET /api/world/catalog');
  assert.equal(answer.status, 200, JSON.stringify(answer.body));
  return { kernel, catalog: answer.body };
}

describe('GET /api/world/catalog', { skip }, () => {
  it('answers the catalog the contract describes, priced in 金币, with a version', async t => {
    const { catalog } = await catalogOf(t);
    assert.equal(catalog.currency.name, '金币');
    assert.equal(typeof catalog.version, 'string');
    assert.ok(catalog.version.trim().length > 0, 'a version');
    assert.ok(catalog.items.every(i => typeof i.name === 'string' && i.name.trim().length > 0), 'every item has a name');
  });

  it('holds as many items of every category as the kernel says it should: characters, apparel, gear, furniture, decor, rooms, facilities and pets', async t => {
    assert.equal(Object.keys(COUNTS).length, Object.keys(PAYER).length, 'the table was read');
    const { catalog } = await catalogOf(t);
    const counts = Object.fromEntries(Object.keys(COUNTS).map(c => [c, catalog.items.filter(i => i.category === c).length]));
    assert.deepEqual(counts, COUNTS);
    assert.equal(catalog.items.length, Object.values(COUNTS).reduce((n, c) => n + c, 0));
  });

  it('item ids and asset keys are unique; ids are `[a-z0-9]+(.[a-z0-9-]+)+`, asset keys `<slot or category>.<item>.<variant>`', async t => {
    const { catalog } = await catalogOf(t);
    const ids = catalog.items.map(i => i.id);
    assert.equal(new Set(ids).size, ids.length, 'unique ids');
    const keys = catalog.items.map(i => i.assetKey);
    assert.equal(new Set(keys).size, keys.length, 'unique asset keys');
    for (const item of catalog.items) {
      assert.match(item.id, ID, 'id ' + item.id);
      const key = ASSET_KEY.exec(item.assetKey);
      assert.ok(key, 'asset key ' + item.assetKey + ' of ' + item.id);
      assert.ok([item.category, item.slot, item.decorSlot].includes(key[1]), `asset key ${item.assetKey} of ${item.id} starts with its slot or category`);
    }
  });

  it('the sixteen characters are free: character.<model> with asset key character.<model>.default', async t => {
    const { catalog } = await catalogOf(t);
    const characters = catalog.items.filter(i => i.category === 'character');
    assert.deepEqual(characters.map(i => i.id).sort(), CHARACTERS.map(c => 'character.' + c).sort());
    for (const item of characters) {
      assert.equal(item.assetKey, item.id + '.default');
      assert.deepEqual({ price: item.price, payer: item.payer }, { price: 0, payer: 'free' }, item.id);
    }
  });

  it('only apparel and gear have a slot (apparel in 6 slots, gear in 3); only decor a decor slot; only furniture a footprint and a zone', async t => {
    const { catalog } = await catalogOf(t);
    for (const item of catalog.items) {
      if (item.category === 'apparel') assert.ok(APPAREL_SLOTS.includes(item.slot!), `slot ${item.slot} of ${item.id}`);
      else if (item.category === 'gear') assert.ok(GEAR_SLOTS.includes(item.slot!), `slot ${item.slot} of ${item.id}`);
      else assert.equal(item.slot, undefined, item.id + ' has no slot');
      if (item.category === 'decor') assert.ok(DECOR_SLOTS.includes(item.decorSlot!), `decor slot ${item.decorSlot} of ${item.id}`);
      else assert.equal(item.decorSlot, undefined, item.id + ' has no decor slot');
      if (item.category === 'furniture') {
        assert.ok(item.footprint && [item.footprint.w, item.footprint.d].every(n => Number.isInteger(n) && n > 0), 'footprint of ' + item.id);
        assert.ok(['work', 'lounge', 'pantry', 'decor'].includes(item.zone!), `zone ${item.zone} of ${item.id}`);
      } else assert.deepEqual([item.footprint, item.zone], [undefined, undefined], item.id + ' has no footprint and no zone');
    }
    const slots = new Set(catalog.items.filter(i => i.category === 'apparel').map(i => i.slot));
    for (const slot of ROUTE_SLOTS) assert.ok(slots.has(slot), `something to wear in route slot ${slot}`);
    for (const slot of slots) assert.ok(APPAREL_SLOTS.includes(slot!), `apparel slot ${slot} is in APPAREL_SLOTS`);
  });

  it('prices: whole coins in the range of the category, multiples of 10, paid by the member for apparel and gear, free for characters, and by the treasury for the rest', async t => {
    const { catalog } = await catalogOf(t);
    for (const item of catalog.items) {
      const [low, high] = PRICE[item.category];
      assert.ok(Number.isInteger(item.price) && item.price >= low && item.price <= high, `price ${item.price} of ${item.id} within ${low}..${high}`);
      assert.equal(item.payer, PAYER[item.category], 'payer of ' + item.id);
      if (item.payer !== 'free') assert.equal(item.price % 10, 0, 'price of ' + item.id + ' is a multiple of 10');
      assert.equal(typeof item.stackable, 'boolean');
      if (item.maxOwned !== undefined) assert.ok(Number.isInteger(item.maxOwned) && item.maxOwned >= 1, 'maxOwned of ' + item.id);
    }
  });

  it('every field of the answer is in the contract (openapi.yaml), and every field the contract requires is in every item', async t => {
    const { catalog } = await catalogOf(t);
    const contract = parse(readFileSync(path.join(repoRoot, 'docs', 'kernel-contract', 'openapi.yaml'), 'utf8')) as {
      components: { schemas: Record<string, { properties: Record<string, unknown>; required: string[] }> };
    };
    const { properties, required } = contract.components.schemas.WorldCatalogItem;
    const served = new Set(catalog.items.flatMap(i => Object.keys(i)));
    assert.deepEqual([...served].filter(k => !(k in properties)), [], 'served, but not in the contract');
    for (const item of catalog.items) assert.deepEqual(required.filter(k => !(k in item)), [], item.id);
    // The other way round: only what no item of this version uses may be missing from the answer.
    assert.deepEqual(Object.keys(properties).filter(k => !served.has(k)).sort(), ['decorative', 'retired', 'tags']);
  });

  it('as many sets as the kernel says, of at least four items; every seasonal item belongs to one of six seasons', async t => {
    const { catalog } = await catalogOf(t);
    const sets = catalog.sets ?? [];
    assert.ok(SETS > 0, 'the number was read');
    assert.equal(sets.length, SETS);
    assert.equal(new Set(sets.map(s => s.id)).size, SETS);
    const known = new Set(sets.map(s => s.id));
    for (const item of catalog.items) for (const id of item.sets ?? []) assert.ok(known.has(id), `${item.id} is in ${id}`);
    for (const set of sets) assert.ok(catalog.items.filter(i => i.sets?.includes(set.id)).length >= 4, set.id);
    const seasons = new Set(catalog.items.flatMap(i => (i.availability ? [`${i.availability.from}..${i.availability.to}`] : [])));
    assert.deepEqual([...seasons].sort(), ['01-10..02-28', '03-10..04-20', '06-01..08-31', '09-01..10-10', '10-10..11-10', '12-01..01-10']);
  });

  it('requires names existing items the treasury pays for, without cycles; the rooms unlock one after another', async t => {
    const { catalog } = await catalogOf(t);
    const byId = new Map(catalog.items.map(i => [i.id, i]));
    for (const item of catalog.items) {
      for (const need of item.requires ?? []) {
        assert.ok(byId.has(need), `${item.id} requires ${need}, which is not in the catalog`);
        assert.notEqual(need, item.id, item.id + ' requires itself');
        assert.equal(byId.get(need)!.payer, 'treasury', `${item.id} requires ${need}, which the treasury does not buy`);
      }
    }
    // Depth-first search for a cycle through requires.
    const state = new Map<string, 'open' | 'done'>();
    const visit = (id: string, trail: string[]) => {
      if (state.get(id) === 'done') return;
      assert.notEqual(state.get(id), 'open', 'requires cycle: ' + [...trail, id].join(' → '));
      state.set(id, 'open');
      for (const need of byId.get(id)?.requires ?? []) visit(need, [...trail, id]);
      state.set(id, 'done');
    };
    for (const item of catalog.items) visit(item.id, []);
    // Rooms: one needs no other room; each other needs exactly one room, and they form one chain.
    const rooms = catalog.items.filter(i => i.category === 'room');
    const roomNeeds = new Map(rooms.map(r => [r.id, (r.requires ?? []).filter(n => byId.get(n)?.category === 'room')]));
    const firsts = rooms.filter(r => roomNeeds.get(r.id)!.length === 0);
    assert.equal(firsts.length, 1, 'one room needs no other: ' + JSON.stringify(Object.fromEntries(roomNeeds)));
    const chain = [firsts[0].id];
    for (;;) {
      const next = rooms.filter(r => roomNeeds.get(r.id)!.length === 1 && roomNeeds.get(r.id)![0] === chain.at(-1));
      if (!next.length) break;
      assert.equal(next.length, 1, 'one room follows ' + chain.at(-1));
      chain.push(next[0].id);
    }
    assert.equal(chain.length, rooms.length, 'the rooms unlock in one order: ' + chain.join(' → '));
  });

  it('the version is the catalogVersion of GET /api/world; two requests, and a restart, answer the same catalog', async t => {
    const { kernel, catalog } = await catalogOf(t);
    const world = await kernel.api<{ catalogVersion: string }>('GET /api/world');
    assert.equal(world.status, 200);
    assert.equal(world.body.catalogVersion, catalog.version);
    assert.deepEqual((await kernel.api('GET /api/world/catalog')).body, catalog);
    await kernel.stop();
    const again = await startKernel(t, { reuse: { root: kernel.root, home: kernel.home, workspace: kernel.workspace } });
    assert.deepEqual((await again.api('GET /api/world/catalog')).body, catalog);
  });
});
