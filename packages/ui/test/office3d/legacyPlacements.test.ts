// Block U5: furniture an older version arranged in the 3D settings moves into the kernel's layout: every piece where it
// stood, any number of times, a piece that fails waits for the next opening, and nothing the user arranged is lost.
// Runs the world store against the fake kernel (the kernel's layout rules) and a config held here.
import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import type { Office3DDiyConfig, WorldCatalog } from '@agent-office/shared';
import { companyFurniture } from '../../src/office3d/logic/companyFurniture.ts';
import { blockedCells, firstFreeCell, placeGridItem, readGridPlacements, type GridPlacement } from '../../src/office3d/logic/furnitureGrid.ts';
import { rotationOf, shownPlacements } from '../../src/office3d/logic/layoutShown.ts';
import { LEGACY_CONFLICT_TRIES, createLegacyMover, legacySteps } from '../../src/office3d/logic/legacyPlacements.ts';
import { planOfficeRoom, type OfficeLevel } from '../../src/office3d/logic/officePlan.ts';
import { createHttpWorldAdapter, setWorldAdapter } from '../../src/world/api.ts';
import { createFixtureWorld } from '../../src/world/fixture.ts';
import { selectLayout } from '../../src/world/model.ts';
import { useWorldStore } from '../../src/world/store.ts';

const catalog = JSON.parse(readFileSync(new URL('../../../../crates/kernel/assets/world-catalog.json', import.meta.url), 'utf8')) as WorldCatalog;
const store = () => useWorldStore.getState();
const other = { id: 'af-office:plant', name: '绿植', shape: 'glb' as const, x: 1, y: 0, z: 1, sx: 1, sy: 1, sz: 1, rotationY: 0, color: '#ffffff', material: 'matte' as const, animation: 'none' as const, visible: true };

/** The world through `fetch`, with the fake kernel's events. */
function through(fx: ReturnType<typeof createFixtureWorld>, fetch: typeof fx.fetch) {
  setWorldAdapter({ ...createHttpWorldAdapter(fetch), subscribe: fx.subscribe });
}

/** An office with `pieces` bought, all of them arranged the old way side by side, and another item in the settings. */
async function office(pieces: string[], rooms: string[] = []) {
  const fx = createFixtureWorld({ seed: false, agents: ['a', 'b'], catalog });
  fx.paySalaries('run', Array.from({ length: 900 }, (_, i) => ({ taskId: 't' + i, agentId: 'a', baseTier: 3 as const })));
  store().reset();
  through(fx, fx.fetch);
  await store().load();
  await store().loadCatalog();
  const buy = async (itemId: string) => {
    const done = await store().purchase(itemId, { kind: 'treasury' });
    assert.ok(done.ok, JSON.stringify(done));
    return done.response.owned.id;
  };
  for (const room of rooms) await buy(room);
  const plan = planOfficeRoom(rooms.length ? { level: rooms.length as OfficeLevel } : null, 2);
  const blocked = blockedCells(plan);
  let config: Office3DDiyConfig = { lightingMode: 'auto', items: [other] };
  const rows = () => companyFurniture(store().inventory, catalog, shownPlacements(selectLayout(store()), readGridPlacements(config)), plan, blocked);
  const ids: string[] = [];
  const spots: GridPlacement[] = [];
  for (const itemId of pieces) {
    const ownedId = await buy(itemId);
    const item = catalog.items.find(i => i.id === itemId)!;
    const taken = spots.map((placement, i) => ({ placement, footprint: catalog.items.find(x => x.id === pieces[i])!.footprint }));
    const spot = firstFreeCell(plan, blocked, taken, ownedId, item.footprint)!;
    config = placeGridItem(config, ownedId, spot, { name: item.name, model: 'm.glb' }).config;
    ids.push(ownedId);
    spots.push(spot);
  }
  let open = true;
  const mover = () => createLegacyMover({
    read: () => (open ? {
      legacy: readGridPlacements(config), stored: store().layout!, rows: rows(),
      pending: new Set(store().layoutSave.changes.flatMap(c => ('ownedId' in c ? [c.ownedId] : []))),
    } : null),
    place: p => store().placeFurniture(p.ownedId, { col: p.col, row: p.row, rotation: rotationOf(p.turns) }, { quiet: true }),
    forget: ownedId => { config = placeGridItem(config, ownedId, null, { name: '', model: '' }).config; return true; },
  });
  const shown = () => shownPlacements(selectLayout(store()), readGridPlacements(config)).sort((a, b) => ids.indexOf(a.ownedId) - ids.indexOf(b.ownedId));
  const puts = () => fx.requests.filter(r => r.method === 'PUT' && r.path.includes('/layout/placements/')).length;
  return {
    fx, ids, spots, mover, shown, puts, rows, plan,
    config: () => config, setConfig: (c: Office3DDiyConfig) => { config = c; }, close: () => { open = false; },
  };
}
const PIECES = ['furniture.plant-small', 'furniture.plant-small', 'furniture.lounge-chair'];

test('legacy placements: every piece moves to where it stood, only its own entry goes, and a second run does nothing', async () => {
  const o = await office(PIECES);
  const before = o.shown();
  assert.equal(before.length, 3);
  await o.mover().run();
  assert.deepEqual(o.fx.snapshot().layout.placements.map(p => [p.ownedId, p.col, p.row, p.rotation]), o.spots.map(s => [s.ownedId, s.col, s.row, s.turns * 90]));
  assert.deepEqual(o.config().items, [other], 'other items of the 3D settings stay');
  assert.deepEqual(o.shown(), before, 'the room looks the same');
  const puts = o.puts();
  await o.mover().run();
  assert.equal(o.puts(), puts);
});

test('legacy placements: a kernel place wins over an old entry, which is only removed', async () => {
  const o = await office(PIECES);
  const free = firstFreeCell(o.plan, blockedCells(o.plan), o.rows().filter(r => r.placement).map(r => ({ placement: r.placement!, footprint: r.footprint })), o.ids[0], o.rows()[0].footprint)!;
  assert.ok((await store().placeFurniture(o.ids[0], { col: free.col, row: free.row, rotation: rotationOf(free.turns) })).ok);
  await o.mover().run();
  const stands = o.fx.snapshot().layout.placements.find(p => p.ownedId === o.ids[0])!;
  assert.deepEqual([stands.col, stands.row], [free.col, free.row]);
  assert.equal(o.puts(), 3, 'one by the user, two moved');
  assert.deepEqual(readGridPlacements(o.config()), []);
});

test('legacy placements: a piece the kernel refuses keeps its entry and its place, the others move, the next opening tries again', async () => {
  const o = await office(PIECES);
  const before = o.shown();
  const [, second] = o.ids;
  let refuse = true;
  through(o.fx, async (path, init) => (refuse && init?.method === 'PUT' && path.endsWith(second)
    ? new Response(JSON.stringify({ error: '满了', code: 'PLACEMENT_LIMIT' }), { status: 409, headers: { 'Content-Type': 'application/json' } })
    : o.fx.fetch(path, init)));
  const mover = o.mover();
  await mover.run();
  assert.deepEqual(o.fx.snapshot().layout.placements.map(p => p.ownedId), [o.ids[0], o.ids[2]]);
  assert.deepEqual(readGridPlacements(o.config()).map(p => p.ownedId), [second]);
  assert.deepEqual(o.shown(), before, 'still shown where it stood');
  assert.deepEqual(store().layoutSave.refused, [], 'not told as if the user had just done it');
  refuse = false;
  await mover.run();
  assert.equal(readGridPlacements(o.config()).length, 1, 'not again in this opening');
  await o.mover().run();
  assert.equal(readGridPlacements(o.config()).length, 0);
  assert.deepEqual(o.shown(), before);
});

test('legacy placements: rearranged elsewhere meanwhile, it reads again and goes on, a few times per piece at most', async () => {
  const o = await office(PIECES);
  let bump = 1;
  let asked = 0;
  through(o.fx, async (path, init) => {
    if (init?.method === 'PUT' && path.endsWith(o.ids[0])) {
      asked += 1;
      if (bump > 0) {
        bump -= 1;
        return new Response(JSON.stringify({ error: 'x', code: 'LAYOUT_CONFLICT' }), { status: 409, headers: { 'Content-Type': 'application/json' } });
      }
    }
    return o.fx.fetch(path, init);
  });
  await o.mover().run();
  assert.deepEqual([asked, readGridPlacements(o.config()).length], [2, 0], 'once more, then it goes through');

  const again = await office(PIECES);
  asked = 0;
  through(again.fx, async (path, init) => {
    if (init?.method !== 'PUT' || !path.endsWith(again.ids[0])) return again.fx.fetch(path, init);
    asked += 1;
    assert.ok(asked <= 10, 'it goes on for ever');
    return new Response(JSON.stringify({ error: 'x', code: 'LAYOUT_CONFLICT' }), { status: 409, headers: { 'Content-Type': 'application/json' } });
  });
  await again.mover().run();
  assert.equal(asked, LEGACY_CONFLICT_TRIES);
  assert.deepEqual(readGridPlacements(again.config()).map(p => p.ownedId), [again.ids[0]], 'kept; the others have moved');
});

test('legacy placements: a place the grown room no longer has is not sent and not forgotten; other worlds\' entries are left alone', async () => {
  const o = await office(PIECES.slice(0, 1), ['room.open-plan']);
  const outside = { ownedId: o.ids[0], col: 0, row: 400, turns: 0 };
  const foreign = { ownedId: 'own_00000000000000ff', col: 1, row: 1, turns: 0 };
  const stored = { placements: [] };
  o.setConfig(placeGridItem(placeGridItem(o.config(), o.ids[0], outside, { name: 'x', model: 'm' }).config, foreign.ownedId, foreign, { name: 'y', model: 'm' }).config);
  const kept = o.config();
  await o.mover().run();
  assert.equal(o.puts(), 0);
  assert.deepEqual(o.config(), kept);
  assert.deepEqual(legacySteps({ legacy: [outside, foreign], stored, pending: new Set(), rows: o.rows() }), []);
});

test('legacy placements: a piece the user is moving is left alone, and a closed view moves nothing more', async () => {
  const o = await office(PIECES);
  const view = { legacy: readGridPlacements(o.config()), stored: store().layout!, rows: o.rows() };
  assert.deepEqual(legacySteps({ ...view, pending: new Set([o.ids[1]]) }).map(s => s.kind === 'move' && s.placement.ownedId), [o.ids[0], o.ids[2]]);
  o.close();
  await o.mover().run();
  assert.equal(o.puts(), 0);
  assert.equal(readGridPlacements(o.config()).length, 3);
});
