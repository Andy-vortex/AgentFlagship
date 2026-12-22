// Block U9: which pets are out today. By the calendar of this computer, whatever was bought today in any case, and the
// room and the shop say the same. Every date here is made up; none is today's.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import test, { type TestContext } from 'node:test';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import type { OwnedItem, WorldCatalog } from '@agent-office/shared';
import { planOffice } from '../../src/office3d/logic/officePlan.ts';
import { companyPets, localDay, nextLocalDay, petRoster, petRosterText, type OwnedPet } from '../../src/office3d/logic/petRoster.ts';
import { PET_KINDS, PET_REGISTRY, type PetPerson } from '../../src/office3d/logic/pets.ts';
import { useWorldStore } from '../../src/world/store.ts';

const CATALOG = JSON.parse(readFileSync(new URL('../fixtures/world-catalog.json', import.meta.url), 'utf8')) as WorldCatalog;
const OLD = new Date(2027, 2, 1, 12).getTime();
const six: OwnedPet[] = PET_KINDS.map((kind, i) => ({ id: kind, kind, acquiredAt: OLD + i }));
const ids = (pets: readonly { id: string }[]) => pets.map(p => p.id);
const day = (d: number, h = 12, min = 0) => new Date(2027, 4, d, h, min).getTime();

/** Runs `check` as if this computer stood somewhere else. */
function inZone(zone: string, check: () => void): void {
  const before = process.env.TZ;
  process.env.TZ = zone;
  try {
    check();
  } finally {
    if (before === undefined) delete process.env.TZ;
    else process.env.TZ = before;
  }
}

test('the day changes at midnight on this computer\'s clock, not in Greenwich, summer time or not', () => {
  for (const zone of ['Asia/Shanghai', 'America/Los_Angeles', 'UTC']) inZone(zone, () => {
    assert.equal(localDay(day(7, 0, 1)), localDay(day(7, 23, 59)), zone);
    assert.equal(localDay(day(8, 0, 1)), localDay(day(7, 23, 59)) + 1, zone);
    // The whole year, one by one.
    for (let d = 1; d < 370; d++) assert.equal(localDay(new Date(2027, 0, d + 1).getTime()), localDay(new Date(2027, 0, d, 23, 59).getTime()) + 1, `${zone} ${d}`);
    assert.equal(nextLocalDay(day(7, 23, 59)), day(8, 0, 0));
    assert.deepEqual(ids(petRoster(six, day(7, 0, 1)).out), ids(petRoster(six, day(7, 23, 59)).out), zone);
  });
});

test('four are out, the others rest and come out the next day', () => {
  for (const n of [5, 6]) for (let d = 1; d < 15; d++) {
    const owned = six.slice(0, n);
    const { out, resting } = petRoster(owned, day(d));
    assert.equal(out.length, 4);
    assert.deepEqual([...ids(out), ...ids(resting)].sort(), ids(owned).sort());
    const tomorrow = ids(petRoster(owned, day(d + 1)).out);
    for (const p of resting) assert.ok(tomorrow.includes(p.id), `${p.id} rests twice`);
  }
  assert.deepEqual(petRoster(six.slice(0, 4), day(1)), { out: six.slice(0, 4), resting: [] });
});

test('whoever was bought today is out today, on every day of the turn; tomorrow it takes turns like the rest', () => {
  for (let d = 1; d < 13; d++) for (const kind of PET_KINDS) {
    const owned = six.map(p => (p.id === kind ? { ...p, acquiredAt: day(d, 0, 5) } : p));
    const out = ids(petRoster(owned, day(d, 23, 50)).out);
    assert.ok(out.includes(kind), `${kind} on day ${d}`);
    assert.equal(out.length, 4);
    assert.deepEqual(ids(petRoster(owned, day(d + 1)).out), ids(petRoster(six, day(d + 1)).out));
  }
  // All six in one go: the four bought last.
  const all = six.map((p, i) => ({ ...p, acquiredAt: day(3, 9, i) }));
  assert.deepEqual(ids(petRoster(all, day(3)).out), PET_KINDS.slice(2));
});

test('the shop says so in plain words and names who rests', () => {
  const text = petRosterText(petRoster(six, day(2)));
  assert.equal(text[0], '一次最多出来 4 只，其它的在窝里休息，明天换班；刚买的当天一定出来。');
  const roster = petRoster(six, day(2));
  assert.equal(text[1], `今天出来：${roster.out.map(p => PET_REGISTRY[p.kind].label).join('、')}`);
  assert.equal(text[2], `今天在休息：${roster.resting.map(p => PET_REGISTRY[p.kind].label).join('、')}`);
  assert.deepEqual(petRosterText(petRoster(six.slice(0, 2), day(2))), ['一次最多出来 4 只，再多的就在窝里休息，每天换班；刚买的当天一定出来。']);
  const shop = readFileSync(new URL('../../src/components/world/ShopPanel.tsx', import.meta.url), 'utf8');
  assert.match(shop, /\{tab === 'pet' && <PetRoster \/>\}/);
});

const inventory: OwnedItem[] = PET_KINDS.map((kind, i) => ({ id: 'own-' + kind, itemId: CATALOG.items.find(c => c.assetKey === PET_REGISTRY[kind].key)!.id, owner: 'treasury', acquiredAt: OLD + i, ledgerId: i + 1 }));

test('only what the treasury owns counts', () => {
  assert.deepEqual(companyPets([...inventory, { ...inventory[0], id: 'x', owner: 'member:a' }, { ...inventory[0], id: 'y', itemId: 'furniture.books' }], CATALOG.items).map(p => p.id), inventory.map(o => o.id));
});

/** The two hooks as the page runs them, once, at the time `now` (sources name their neighbours without .ts there). */
async function hooksAt(t: TestContext, now: number) {
  const hooks = registerHooks({
    resolve(specifier, context, next) {
      try {
        return next(specifier, context);
      } catch (e) {
        if (!specifier.startsWith('.')) throw e;
        return next(specifier + '.ts', context);
      }
    },
  });
  t.after(() => hooks.deregister());
  t.mock.timers.enable({ apis: ['Date'], now });
  const { usePets } = await import('../../src/office3d/hooks/usePets.ts');
  const { usePetRoster } = await import('../../src/office3d/hooks/usePetRoster.ts');
  // Rendered as on a server, a store shows what it began with; so it begins with this.
  const first = useWorldStore.getInitialState();
  const before = { ...first };
  Object.assign(first, { status: 'ready', catalog: CATALOG, inventory });
  t.after(() => Object.assign(first, before));
  const layout = planOffice({ level: 3 }, [{ id: 'a', activity: 'resting' as const }, { id: 'b', activity: 'working' as const }], { zoneOf: m => (m.activity === 'resting' ? 'lounge' : 'desks') });
  const people: PetPerson[] = [...layout.spots].map(([id, spot]) => ({ id, spot }));
  return (enabled: boolean) => {
    let seen: { pets: ReturnType<typeof usePets>; roster: ReturnType<typeof usePetRoster> } | undefined;
    renderToStaticMarkup(createElement(() => {
      const [pets, roster] = [usePets(layout.plan, [], people, enabled), usePetRoster()];
      seen = { pets, roster };
      return null;
    }));
    return seen!;
  };
}

test('the room shows the four of today and no other, the same as the shop says; with reduced motion they lie at home', async t => {
  const run = await hooksAt(t, day(2));
  const { pets, roster } = run(true);
  assert.equal(pets.pets.length, 4);
  assert.deepEqual(ids(pets.pets), ids(petRoster(companyPets(inventory, CATALOG.items), day(2)).out));
  assert.deepEqual(ids(roster.out), ids(pets.pets));
  assert.deepEqual([...pets.goals.keys()].sort(), ids(pets.pets).sort());
  assert.ok([...run(false).pets.goals.values()].every(g => g.why === 'home' && (g.act === 'lie' || g.act === 'stand')));
});

test('「去看看」 is on the row of a pet that is out and in the thanks after buying one; no name tag hangs before the fish tank', async () => {
  const { layoutTags } = await import('../../src/office3d/logic/tags.ts');
  const read = (file: string) => readFileSync(new URL('../../src/' + file, import.meta.url), 'utf8');
  const row = read('components/world/ShopItemRow.tsx');
  assert.match(row, /\{onSee && !flow && \(\s*<button[^>]*data-testid="shop-see"[^>]*onClick=\{onSee\}>去看看</);
  assert.match(row, /\{onSee && <button[^>]*data-testid="shop-result-see" onClick=\{onSee\}>去看看</);
  assert.match(read('components/world/ShopPanel.tsx'), /onSee=\{item\.category === 'pet' && seePet\?\.can\(item\.assetKey\) \? \(\) => seePet\.go\(item\.assetKey\) : undefined\}/);
  const view = read('office3d/Office3DView.tsx');
  assert.match(view, /seePet=\{seePet\}/);
  assert.match(view, /const at = pet && petsNow\.goals\.get\(pet\.id\);[\s\S]{0,400}moveCamera\(\{ kind: 'zone', zone: 'lounge', focus: 'free', bounds: \{ minX: at\.x/);
  // The tank is one of the things tags make room for, and they do.
  assert.match(read('office3d/scene/Pets.tsx'), /if \(p\.kind === 'goldfish' && anchor\.visible\) \{[\s\S]{0,400}anchor\.keepClear = \{/);
  assert.match(view, /for \(const a of petAnchorsRef\.current\) if \(a\.keepClear\) out\.push\(a\.keepClear\);/);
  assert.match(view, /getObstacles=\{getTagObstacles\}/);
  const tank = { left: 380, right: 430, top: 250, bottom: 310 };
  const [tag] = layoutTags([{ id: 'a', x: 400, y: 300, width: 120, height: 36, visible: true }], { viewWidth: 800, viewHeight: 600, obstacles: [tank] });
  assert.ok(tag.left >= tank.right || tag.left + 120 <= tank.left || tag.top >= tank.bottom || tag.top + 36 <= tank.top, JSON.stringify(tag));
});
