import assert from 'node:assert/strict';
import test from 'node:test';
import { MAX_ON_SCREEN, deskSeat, walkPath, type Spot, type Vec2 } from '../../src/office3d/logic/layout.ts';
import { FURNITURE_MODELS, activePieces } from '../../src/office3d/logic/furniture.ts';
import { roomInstances } from '../../src/office3d/scene/instancing.ts';
import type { Activity } from '../../src/office3d/logic/members.ts';
import {
  CELL, DESK_COLS, DESK_ROWS, OCCUPANCY, ZONE_IDS, createOfficePlanner, defaultZoneOf, deskRowsFor, occupancy,
  planOffice, planOfficeRoom, zoneBounds,
  type OfficePlan, type OfficeWorld, type PlanMember, type ZoneId,
} from '../../src/office3d/logic/officePlan.ts';

const T0: OfficeWorld = { level: 0 };
const HALL: OfficeWorld = { level: 1 };
const MIX: readonly Activity[] = ['working', 'resting', 'waitingUser', 'waitingColleague', 'working', 'offline', 'resting'];

const id = (i: number) => 'm' + String(i).padStart(2, '0');
const people = (n: number, activity?: Activity): PlanMember[] =>
  Array.from({ length: n }, (_, i) => ({ id: id(i), activity: activity ?? MIX[i % MIX.length], isSupervisor: i === 0 }));
const deskMap = (l: ReturnType<typeof planOffice>) => new Map(l.desks.map(d => [d.memberId, `${d.row},${d.col}`]));

/** Deterministic shuffle (no Math.random), so a failure reproduces. */
function shuffled<T>(list: readonly T[], seed: number): T[] {
  const out = list.slice();
  let s = seed;
  for (let i = out.length - 1; i > 0; i--) {
    s = (Math.imul(s, 1103515245) + 12345) >>> 0;
    const j = s % (i + 1);
    [out[i], out[j]] = [out[j], out[i]];
  }
  return out;
}

const insideRoom = (p: Vec2, plan: OfficePlan, margin = 0.05) =>
  Math.abs(p.x) <= plan.halfW - margin && Math.abs(p.z) <= plan.halfD - margin;

function allPlaces(plan: OfficePlan): Spot[] {
  return [...plan.desks.map(d => deskSeat(d, plan)), ...plan.waiting, ...plan.lounge, ...(plan.meeting?.seats ?? [])];
}

test('the default mapping from the six activities to zones', () => {
  const zone = (activity: Activity) => defaultZoneOf({ id: 'x', activity });
  assert.equal(zone('waitingUser'), 'board');
  assert.equal(zone('resting'), 'lounge');
  for (const a of ['working', 'waitingColleague', 'offline'] as const) assert.equal(zone(a), 'desks', a);
});

test('five zones on the 0.4 grid; the meeting zone only with the hall; zones do not overlap', () => {
  assert.equal(CELL, 0.4);
  assert.deepEqual([...ZONE_IDS], ['desks', 'board', 'meeting', 'lounge', 'shop', 'terrace', 'lobby', 'executive']);
  for (const [world, rows] of [[T0, 2], [T0, 3], [T0, 4], [HALL, 4]] as const) {
    const plan = planOfficeRoom(world, rows);
    assert.equal(plan.gridCols * CELL, plan.halfW * 2);
    assert.ok(Math.abs(plan.gridRows * CELL - plan.halfD * 2) < 1e-9, 'the room is a whole number of cells');
    const ids = Object.keys(plan.zones).sort();
    assert.deepEqual(ids, (world.level >= 1 ? ['board', 'desks', 'lounge', 'meeting', 'shop'] : ['board', 'desks', 'lounge', 'shop']));
    assert.equal(plan.meeting === null, !(world.level >= 1));
    assert.equal(zoneBounds(plan, 'meeting') === null, !(world.level >= 1));
    const owner = new Map<string, ZoneId>();
    for (const z of Object.values(plan.zones)) {
      const c = z!.cells;
      assert.ok(c.col >= 0 && c.row >= 0 && c.col + c.cols <= plan.gridCols && c.row + c.rows <= plan.gridRows, `${z!.id} inside the grid`);
      for (let r = c.row; r < c.row + c.rows; r++) {
        for (let k = c.col; k < c.col + c.cols; k++) {
          assert.ok(!owner.has(`${k},${r}`), `cell ${k},${r} in ${z!.id} and ${owner.get(`${k},${r}`)}`);
          owner.set(`${k},${r}`, z!.id);
        }
      }
    }
    // Each kind of place lies in its zone.
    const inZone = (p: Vec2, zone: ZoneId) => {
      const b = plan.zones[zone]!.bounds;
      return p.x >= b.minX && p.x <= b.maxX && p.z >= b.minZ && p.z <= b.maxZ;
    };
    for (const d of plan.desks) assert.ok(inZone(d, 'desks'));
    for (const s of plan.waiting) assert.ok(inZone(s, 'board'));
    for (const s of plan.lounge) assert.ok(inZone(s, 'lounge'));
    for (const s of plan.meeting?.seats ?? []) assert.ok(inZone(s, 'meeting'));
    assert.ok(inZone(plan.shop.counter, 'shop') && inZone(plan.shop.coatRack, 'shop'));
    assert.deepEqual(plan.shop.coatRack, plan.anchors.doorSide, 'the coat rack stands on the doorSide anchor');
  }
});

test('fixed capacities: 20 desks in 5 x 4, board 6, meeting 6, lounge 8 (sofa 3, stools 3, coffee 2)', () => {
  assert.equal(DESK_COLS * DESK_ROWS, MAX_ON_SCREEN);
  assert.equal(MAX_ON_SCREEN, 20);
  const plan = planOfficeRoom(HALL, 4);
  assert.equal(plan.desks.length, 20);
  assert.equal(new Set(plan.desks.map(d => d.col)).size, 5);
  assert.equal(new Set(plan.desks.map(d => d.row)).size, 4);
  assert.equal(plan.waiting.length, 6);
  assert.equal(plan.meeting!.seats.length, 6);
  assert.deepEqual(plan.lounge.map(s => s.kind), ['lounge', 'lounge', 'lounge', 'lounge', 'lounge', 'lounge', 'coffee', 'coffee']);
  assert.equal(plan.lounge.filter(s => s.pose === 'sit').length, 6);
  assert.ok(plan.lamps.length <= 3, 'the scene has light settings for three lamps');
  assert.equal(plan.windows.length, 5);
});

test('rows: two for a small office, more as desks further back are taken, always four with the hall', () => {
  assert.equal(deskRowsFor(T0, -1), 2);
  assert.equal(deskRowsFor(T0, 9), 2);
  assert.equal(deskRowsFor(T0, 10), 3);
  assert.equal(deskRowsFor(T0, 19), 4);
  assert.equal(deskRowsFor(HALL, 0), 4);
  const expectRows = (n: number) => (n <= 10 ? 2 : n <= 15 ? 3 : 4);
  for (let n = 0; n <= 25; n++) {
    assert.equal(planOffice(T0, people(n)).plan.rows, expectRows(Math.min(n, 20)), `${n} people`);
    assert.equal(planOffice(HALL, people(n)).plan.rows, 4);
  }
  const small = planOffice(T0, people(3)).plan;
  const full = planOffice(T0, people(20)).plan;
  const hall = planOffice(HALL, people(3)).plan;
  assert.ok(small.halfD < full.halfD && full.halfD < hall.halfD, 'the room gets deeper with rows and the meeting zone');
  assert.equal(small.halfW, full.halfW, 'the width is fixed: five desk columns');
});

test('0, 1, 6, 12, 20, 21 and 25 people (and every size up to 25): desks, places and who stays in the corridor', () => {
  for (const world of [T0, HALL]) {
    for (let n = 0; n <= 25; n++) {
      const layout = planOffice(world, people(n));
      const { plan } = layout;
      const shown = Math.min(n, MAX_ON_SCREEN);
      assert.equal(layout.spots.size, shown, `${n}: drawn`);
      assert.equal(layout.desks.length, shown, `${n}: one desk each`);
      assert.equal(layout.offscreen.length, Math.max(0, n - MAX_ON_SCREEN), `${n}: in the corridor`);
      assert.equal(layout.desks.length + plan.emptyDesks.length, plan.desks.length, `${n}: desks taken + empty = laid out`);
      assert.equal(new Set(layout.desks.map(d => `${d.row},${d.col}`)).size, shown, `${n}: no shared desk`);
      const spots = [...layout.spots.values()].map(s => `${s.x},${s.z}`);
      assert.equal(new Set(spots).size, spots.length, `${n}: no two people on the same place`);
      for (const s of layout.spots.values()) assert.ok(insideRoom(s, plan, 0.1), `${n}: ${JSON.stringify(s)} inside the room`);
      for (const d of plan.desks) {
        assert.ok(Math.abs(d.x) + 0.37 <= plan.halfW && Math.abs(d.z) + 0.28 <= plan.halfD, `${n}: desk inside`);
      }
      for (const [memberId, z] of layout.zoneOf) assert.equal(layout.seating.get(memberId)!.zone, z);
    }
  }
  const none = planOffice(T0, []);
  assert.equal(none.plan.rows, 2, 'an empty office is the small room');
  assert.equal(none.plan.emptyDesks.length, 10, 'with ten empty desk places');
  const one = planOffice(T0, [{ id: 'solo', activity: 'working' }]);
  assert.deepEqual([one.desks[0].row, one.desks[0].col], [0, 0], 'one person sits at the first desk');
});

test('the supervisor sits at the first desk of the first row, the one nearest the board; the rest by id', () => {
  const members: PlanMember[] = [
    { id: 'zeta', activity: 'working' }, { id: 'alpha', activity: 'working' },
    { id: 'boss', activity: 'working', isSupervisor: true }, { id: 'beta', activity: 'working' },
  ];
  const layout = planOffice(T0, members);
  const d = deskMap(layout);
  assert.equal(d.get('boss'), '0,0');
  assert.equal(d.get('alpha'), '0,1');
  assert.equal(d.get('beta'), '0,2');
  assert.equal(d.get('zeta'), '0,3');
  const { plan } = layout;
  const dist = (p: Vec2) => Math.hypot(p.x - plan.board.x, p.z - plan.board.z);
  const first = plan.desks[0];
  assert.ok(plan.desks.every(x => dist(first) <= dist(x) + 1e-9), 'desk 0 is the nearest to the board');
});

test('deterministic: the same members in any order give the same result', () => {
  for (const n of [1, 6, 12, 20, 25]) {
    const base = planOffice(HALL, people(n));
    for (const seed of [1, 7, 42]) {
      const other = planOffice(HALL, shuffled(people(n), seed));
      assert.deepEqual([...other.spots.entries()], [...base.spots.entries()], `${n}/${seed}: spots`);
      assert.deepEqual(other.desks, base.desks, `${n}/${seed}: desks`);
      assert.deepEqual(other.offscreen, base.offscreen, `${n}/${seed}: corridor`);
      assert.deepEqual(other.plan, base.plan, `${n}/${seed}: room`);
    }
  }
  // Ids are compared by code units, not by the locale.
  const layout = planOffice(T0, [{ id: 'b', activity: 'working' }, { id: 'B', activity: 'working' }, { id: 'a', activity: 'working' }]);
  assert.deepEqual(layout.desks.map(d => d.memberId), ['B', 'a', 'b']);
});

test('a change of activity never moves anyone to another desk', () => {
  const before = planOffice(T0, people(14, 'working'));
  const after = planOffice(T0, people(14).map((m, i) => ({ ...m, activity: MIX[(i * 3) % MIX.length] })));
  assert.deepEqual(deskMap(after), deskMap(before));
});

test('people keep their desks while others come and go (with the previous seating)', () => {
  const start = planOffice(T0, people(12));
  // Someone whose id sorts first arrives.
  const arrived = planOffice(T0, [...people(12), { id: 'a-new', activity: 'working' }], { previous: start.seating });
  const was = deskMap(start);
  const now = deskMap(arrived);
  for (const [memberId, desk] of was) assert.equal(now.get(memberId), desk, `${memberId} kept the desk`);
  assert.equal(now.get('a-new'), '2,2', 'the newcomer takes the lowest free desk');
  // Someone in the middle leaves.
  const left = planOffice(T0, [...people(12), { id: 'a-new', activity: 'working' } as PlanMember].filter(m => m.id !== id(5)), { previous: arrived.seating });
  const after = deskMap(left);
  for (const [memberId, desk] of now) if (memberId !== id(5)) assert.equal(after.get(memberId), desk, `${memberId} kept the desk`);
  assert.equal(after.has(id(5)), false);
  // The free desk goes to the next newcomer.
  const again = planOffice(T0, [...people(12), { id: 'zz', activity: 'working' } as PlanMember].filter(m => m.id !== id(5)), { previous: left.seating });
  assert.equal(deskMap(again).get('zz'), was.get(id(5)));
  // Without the previous seating everyone is packed by id again: that is the fallback, not what the view uses.
  const fresh = planOffice(T0, [...people(12), { id: 'a-new', activity: 'working' }]);
  assert.notDeepEqual(deskMap(fresh), now);
});

test('people keep their place at the board and in the lounge while others come and go', () => {
  const four = people(4, 'waitingUser').map(m => ({ ...m, isSupervisor: false }));
  const first = planOffice(T0, four);
  const waitingSpot = (l: ReturnType<typeof planOffice>, who: string) => l.seating.get(who)!.slot;
  const second = planOffice(T0, four.filter(m => m.id !== id(0)), { previous: first.seating });
  for (const who of [id(1), id(2), id(3)]) assert.equal(waitingSpot(second, who), waitingSpot(first, who), who);
  const third = planOffice(T0, [...four.filter(m => m.id !== id(0)), { id: 'a', activity: 'waitingUser' }], { previous: second.seating });
  assert.equal(waitingSpot(third, 'a'), 0, 'a newcomer takes the free place');
});

test('createOfficePlanner remembers the last seating and is stable when called twice with the same members', () => {
  const plan = createOfficePlanner();
  const a = plan(T0, people(8));
  const b = plan(T0, people(8));
  assert.deepEqual(b.desks, a.desks);
  const c = plan(T0, [...people(8), { id: 'a', activity: 'working' }]);
  for (const [memberId, desk] of deskMap(a)) assert.equal(deskMap(c).get(memberId), desk);
});

test('overflow: a full zone leaves the rest at their own desks', () => {
  // Board: six places.
  const waiting = planOffice(T0, people(9, 'waitingUser'));
  const kinds = [...waiting.spots.values()].map(s => s.kind);
  assert.equal(kinds.filter(k => k === 'waiting').length, 6);
  assert.equal(kinds.filter(k => k === 'desk').length, 3);
  for (const d of waiting.desks) assert.equal(d.occupied, waiting.spots.get(d.memberId)!.kind === 'desk');
  // Lounge: eight places, sofa first, coffee last.
  const resting = planOffice(T0, people(11, 'resting'));
  const order = resting.desks.map(d => resting.spots.get(d.memberId)!.kind);
  assert.equal(order.filter(k => k === 'lounge').length, 6);
  assert.equal(order.filter(k => k === 'coffee').length, 2);
  assert.equal(order.filter(k => k === 'desk').length, 3);
  assert.equal(resting.zoneOf.get(id(10)), 'desks', 'the last by id stays at the desk');
  // Meeting: six seats with the hall; locked without it; the shop has no places.
  const toMeeting = (m: PlanMember): ZoneId => (m.activity === 'working' ? 'meeting' : defaultZoneOf(m));
  const hall = planOffice(HALL, people(8, 'working'), { zoneOf: toMeeting });
  assert.equal([...hall.spots.values()].filter(s => s.kind === 'meeting').length, 6);
  assert.equal([...hall.spots.values()].filter(s => s.kind === 'desk').length, 2);
  const small = planOffice(T0, people(8, 'working'), { zoneOf: toMeeting });
  assert.ok([...small.spots.values()].every(s => s.kind === 'desk'), 'meeting table locked: everyone at the desk');
  const shop = planOffice(HALL, people(3), { zoneOf: () => 'shop' });
  assert.ok([...shop.spots.values()].every(s => s.kind === 'desk'));
  assert.ok([...shop.zoneOf.values()].every(z => z === 'desks'));
});

test('beyond 20: the most urgent come in, ties go to people already in, then the supervisor, then by id', () => {
  const many: PlanMember[] = [
    ...people(21, 'resting'),
    { id: 'w1', activity: 'waitingUser' }, { id: 'w2', activity: 'working' },
    { id: 'w3', activity: 'waitingColleague' }, { id: 'w4', activity: 'offline' },
  ];
  const layout = planOffice(T0, many);
  assert.equal(layout.spots.size, 20);
  assert.equal(layout.offscreen.length, 5);
  for (const w of ['w1', 'w2', 'w3', 'w4']) assert.ok(layout.spots.has(w), `${w} is drawn`);
  assert.ok(layout.spots.has(id(0)), 'the resting supervisor wins a tie');
  assert.deepEqual(layout.offscreen, [id(16), id(17), id(18), id(19), id(20)], 'the rest, by id');
  // Absent members are neither drawn nor in the corridor.
  const withAbsent = planOffice(T0, [...people(3), { id: 'gone', activity: 'absent' }]);
  assert.equal(withAbsent.spots.has('gone'), false);
  assert.deepEqual(withAbsent.offscreen, []);
  // Someone already in the room keeps the place against a newcomer of the same urgency.
  const before = planOffice(T0, people(20, 'resting'));
  const after = planOffice(T0, [...people(20, 'resting'), { id: 'a-new', activity: 'resting' }], { previous: before.seating });
  assert.deepEqual(after.offscreen, ['a-new']);
  for (const [memberId, desk] of deskMap(before)) assert.equal(deskMap(after).get(memberId), desk);
});

test('walks never cross a table: every route between two places, checked on a fine occupancy grid', () => {
  for (const [world, n] of [[T0, 4], [T0, 13], [T0, 20], [HALL, 20]] as const) {
    const plan = planOffice(world, people(n)).plan;
    const grid = occupancy(plan, 0.05);
    const places = allPlaces(plan);
    for (const s of places) assert.notEqual(grid.at(s.x, s.z), OCCUPANCY.furniture, `place ${JSON.stringify(s)} is not on furniture`);
    for (const from of places) {
      for (const to of places) {
        const path = walkPath(from, to);
        for (let i = 1; i < path.length; i++) {
          const a = path[i - 1];
          const b = path[i];
          const deskSide = a.x > plan.corridorX + 1e-6 || b.x > plan.corridorX + 1e-6;
          if (deskSide) assert.ok(Math.abs(a.x - b.x) < 1e-6 || Math.abs(a.z - b.z) < 1e-6, 'segments on the desk side run along lanes');
          const steps = Math.ceil(Math.hypot(b.x - a.x, b.z - a.z) / 0.02);
          for (let k = 0; k <= steps; k++) {
            const p = { x: a.x + ((b.x - a.x) * k) / steps, z: a.z + ((b.z - a.z) * k) / steps };
            assert.notEqual(grid.at(p.x, p.z), OCCUPANCY.furniture, `${n}${world.level >= 1 ? ' hall' : ''}: ${JSON.stringify(p)} on the way from ${JSON.stringify([from.x, from.z])} to ${JSON.stringify([to.x, to.z])}`);
          }
        }
      }
    }
  }
});

test('the corridor is an L: down the left edge of the desks, then along the main aisle', () => {
  for (const world of [T0, HALL]) {
    const plan = planOffice(world, people(20)).plan;
    const k = plan.corridor;
    assert.equal(k.x, plan.corridorX);
    const leftmost = Math.min(...plan.desks.map(d => d.x - 0.37));
    assert.ok(k.x < leftmost, 'long leg left of every desk');
    const lastSeat = Math.max(...plan.desks.map(d => deskSeat(d, plan).z));
    assert.ok(k.aisleZ > lastSeat, 'main aisle behind the last row of chairs');
    if (plan.meeting) assert.ok(k.aisleZ < plan.meeting.table.z - plan.meeting.table.depth / 2, 'and before the meeting table');
    assert.ok(k.fromZ < k.aisleZ && k.aisleZ <= k.toZ);
    // Every way out of a place ends on the long leg.
    for (const s of allPlaces(plan)) {
      const end = s.way.at(-1)!;
      assert.ok(Math.abs(end.x - k.x) < 1e-6 && end.z >= k.fromZ - 1e-6 && end.z <= k.toZ + 1e-6, `${JSON.stringify(s)} ends on the corridor`);
    }
    const grid = occupancy(plan);
    assert.equal(grid.cell, CELL);
    assert.ok(grid.data.includes(OCCUPANCY.lane) && grid.data.includes(OCCUPANCY.free), 'the 0.4 grid has lanes and free cells for furniture');
  }
});

test('furniture, places and the anchors of optional pieces are inside the room, off the desks and apart', () => {
  for (const [world, n] of [[T0, 0], [T0, 6], [T0, 12], [T0, 20], [HALL, 3], [HALL, 20]] as const) {
    const plan = planOffice(world, people(n)).plan;
    const grid = occupancy(plan, 0.05);
    assert.ok(Math.abs(plan.board.x) + plan.board.width / 2 <= plan.halfW);
    for (const p of [plan.bar, plan.sofa, plan.table, plan.rug, plan.floorLamp, ...plan.stools, ...plan.plants]) {
      assert.ok(insideRoom(p, plan), `${n}: ${JSON.stringify(p)} inside`);
    }
    for (const [name, a] of Object.entries(plan.anchors)) {
      assert.ok(insideRoom(a, plan), `${n}: anchor ${name} inside`);
      assert.ok(!plan.obstacles.some(o => o.what === 'desk' && a.x > o.minX && a.x < o.maxX && a.z > o.minZ && a.z < o.maxZ), `${n}: anchor ${name} off the desks`);
      if (a.y === 0) assert.notEqual(grid.at(a.x, a.z), OCCUPANCY.lane, `${n}: anchor ${name} not on a lane`);
    }
    const anchorSpots = Object.values(plan.anchors).map(a => `${a.x.toFixed(2)},${a.z.toFixed(2)}`);
    assert.equal(new Set(anchorSpots).size, anchorSpots.length, 'anchors are distinct');
    const spots = [...plan.waiting, ...plan.lounge, ...(plan.meeting?.seats ?? [])];
    for (let i = 0; i < spots.length; i++) {
      for (let j = i + 1; j < spots.length; j++) {
        assert.ok(Math.hypot(spots[i].x - spots[j].x, spots[i].z - spots[j].z) >= 0.4, `${n}: places ${i} and ${j} are apart`);
      }
    }
    // The optional pieces of 「布置办公室」 resolve against the new room.
    const pieces = activePieces(new Map([['plant', { on: true, spot: 0 }], ['coatRack', { on: true, spot: 0 }]]), plan);
    assert.equal(pieces.length, 2);
  }
});

test('the instanced room (scene/instancing.ts) draws the office plan as it is: one set per desk, the lounge, the plants', () => {
  for (const world of [T0, HALL]) {
    for (const n of [0, 6, 20, 25]) {
      const layout = planOffice(world, people(n));
      const inst = roomInstances(layout.plan, layout.desks, []);
      const shown = Math.min(n, MAX_ON_SCREEN);
      const desks = inst.models.filter(m => m.model === FURNITURE_MODELS.desk);
      assert.equal(desks.reduce((sum, m) => sum + m.matrices.length, 0), shown, `${n}: one desk model per person`);
      assert.equal(inst.chairs.length, shown);
      assert.equal(inst.screens.length, shown);
      assert.equal(inst.models.filter(m => m.model === FURNITURE_MODELS.plantSmall2 && m.cast)[0].matrices.length, layout.plan.plants.length);
      for (const m of inst.models) for (const x of m.matrices) assert.ok(x.elements.every(Number.isFinite), `${n}: ${m.key} placed`);
    }
  }
});
