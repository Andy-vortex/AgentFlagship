// Room for wheelchairs (logic/wheelRoom.ts): wherever people in one wait, rest or work, at every size of the office and
// with everybody in one, none stands in another, in a colleague or in the furniture.
import assert from 'node:assert/strict';
import test from 'node:test';
import { bringsOwnSeat, wheeledSpot } from '../../src/office3d/logic/aids.ts';
import { demoTeam } from '../../src/office3d/logic/demoTeam.ts';
import { doorSpot, handoffSpot } from '../../src/office3d/logic/handoff.ts';
import { FACILITY_IDS } from '../../src/office3d/logic/facilities.ts';
import { visitSpot } from '../../src/office3d/logic/idle.ts';
import type { Spot } from '../../src/office3d/logic/layout.ts';
import { memberZoneOf } from '../../src/office3d/logic/members.ts';
import { createOfficePlanner, planOfficeRoom, type OfficeLevel } from '../../src/office3d/logic/officePlan.ts';
import { dressRoom } from '../../src/office3d/logic/roomDressing.ts';
import { WHEELCHAIR, furnitureFloor, overlaps, roomForWheels, wheelchairFloor, type Seated } from '../../src/office3d/logic/wheelRoom.ts';
import { isTaken, roomInstances, shellParts } from '../../src/office3d/scene/instancing.ts';

const LEVELS = [0, 1, 2, 3, 4, 5, 6] as const satisfies readonly OfficeLevel[];
const box = (b: { minX: number; maxX: number; minZ: number; maxZ: number }) => [{ x: b.minX, z: b.minZ }, { x: b.maxX, z: b.minZ }, { x: b.maxX, z: b.maxZ }, { x: b.minX, z: b.maxZ }];
const person = (s: Spot) => box({ minX: s.x - 0.15, maxX: s.x + 0.15, minZ: s.z - 0.15, maxZ: s.z + 0.15 });
const atTable = (s: Spot) => s.kind === 'desk' || s.kind === 'meeting';

/** Everybody where they are then, checked against each other and the room. */
function settled(name: string, people: readonly Seated[], wheeled: ReadonlySet<string>, plan: ReturnType<typeof planOfficeRoom>) {
  const room = roomForWheels(people, wheeled, plan);
  const now = people.map(p => ({ id: p.id, spot: room.spots.get(p.id) ?? p.spot }));
  const floors = now.map(p => ({ ...p, floor: wheeled.has(p.id) ? wheelchairFloor(p.spot) : person(p.spot) }));
  const stools = plan.stools.filter(s => !isTaken(s, room.taken)).map(s => box({ minX: s.x - 0.1, maxX: s.x + 0.1, minZ: s.z - 0.1, maxZ: s.z + 0.1 }));
  for (const [i, a] of floors.entries()) {
    if (!wheeled.has(a.id)) continue;
    assert.equal(wheeledSpot(a.spot).x, a.spot.x, `${name}: ${a.id} stops where it was put`);
    for (const b of floors.slice(0, i).concat(floors.slice(i + 1))) assert.ok(!overlaps(a.floor, b.floor), `${name}: ${a.id} (${a.spot.x}, ${a.spot.z}) in ${b.id} (${b.spot.x}, ${b.spot.z})`);
    if (atTable(a.spot)) continue;
    for (const f of [...furnitureFloor(plan).map(box), ...stools]) assert.ok(!overlaps(a.floor, f), `${name}: ${a.id} at ${a.spot.x}, ${a.spot.z} in the furniture at ${f[0].x}, ${f[0].z}`);
  }
  return { room, now };
}

test('three wheelchairs before the board stand apart, and so do six', () => {
  for (const level of LEVELS) {
    const plan = planOfficeRoom({ level }, 4);
    for (const n of [3, plan.waiting.length]) {
      const people = plan.waiting.slice(0, n).map((spot, i) => ({ id: `p${i}`, spot }));
      const { now } = settled(`L${level} board of ${n}`, people, new Set(people.map(p => p.id)), plan);
      for (const p of now) assert.ok(p.spot.z - plan.origin.z < 2.4 && p.spot.pose === 'sit', `still before the board: ${p.spot.x - plan.origin.x}, ${p.spot.z - plan.origin.z}`);
    }
  }
});

test('at the coffee bar, on every sofa, stool and bench, alone, among others and everybody at once', () => {
  for (const level of LEVELS) {
    const plan = planOfficeRoom({ level }, 4);
    const groups: Record<string, readonly Spot[]> = { lounge: plan.lounge, terrace: plan.terrace?.seats ?? [], lobby: plan.lobby?.seats ?? [] };
    for (const [name, spots] of Object.entries(groups)) {
      const people = spots.map((spot, i) => ({ id: `p${i}`, spot }));
      for (const p of people) {
        settled(`L${level} ${name}, ${p.id} alone`, [p], new Set([p.id]), plan);
        const { now } = settled(`L${level} ${name}, ${p.id} among others`, people, new Set([p.id]), plan);
        assert.equal(new Set(now.map(q => `${q.spot.x},${q.spot.z}`)).size, people.length, 'nobody lost their place');
      }
      settled(`L${level} ${name}, everybody`, people, new Set(people.map(p => p.id)), plan);
    }
  }
});

test('the whole office in wheelchairs, at every level: nobody in anybody or anything, and the same places each time', () => {
  for (const level of LEVELS) {
    const team = demoTeam(20);
    const { plan, spots } = createOfficePlanner(memberZoneOf)({ level }, team, new Map());
    const people = team.flatMap(m => (spots.has(m.id) ? [{ id: m.id, spot: spots.get(m.id)! }] : []));
    const all = new Set(people.map(p => p.id));
    const { room } = settled(`L${level}`, people, all, plan);
    assert.deepEqual(roomForWheels(people, all, plan), room);
  }
});

test('nobody in a wheelchair: nothing changes; on the sofa one trades places with somebody on a stool', () => {
  const plan = planOfficeRoom({ level: 1 }, 4);
  const people = plan.lounge.slice(0, 6).map((spot, i) => ({ id: `p${i}`, spot }));
  assert.deepEqual(roomForWheels(people, new Set(), plan), { spots: new Map(), taken: [] });
  const { spots, taken } = roomForWheels(people, new Set(['p1']), plan);
  assert.deepEqual([...spots.keys()], ['p1', 'p3']);
  assert.equal(spots.get('p3'), plan.lounge[1], 'the other one has the sofa now');
  assert.ok(taken.length === 1 && isTaken(plan.stools[0], taken));
  const parts = (t?: typeof taken) => shellParts(plan, undefined, t).length;
  assert.equal(parts(), parts([]));
  assert.equal(parts() - parts(taken), 2, 'that stool, its seat and its leg, is not drawn');
});

test('what the user put on the floor is kept clear too', () => {
  const plan = planOfficeRoom({ level: 0 }, 4);
  const people = [{ id: 'a', spot: plan.waiting[1] }];
  const free = roomForWheels(people, new Set(['a']), plan).spots.get('a')!;
  const beside = roomForWheels(people, new Set(['a']), plan, [{ x: free.x + 0.1, z: free.z }]).spots.get('a')!;
  assert.ok(Math.hypot(beside.x - free.x, beside.z - free.z) > 0.2);
});

test('a wheelchair keeps clear of a colleague who stands where it would stop', () => {
  for (const level of [0, 1, 4] as const) {
    const plan = planOfficeRoom({ level }, 4);
    for (const spot of [plan.waiting[1], plan.waiting[2], plan.lounge[3]]) {
      const alone = roomForWheels([{ id: 'a', spot }], new Set(['a']), plan).spots.get('a')!;
      // Somebody on foot is there already, whoever is asked for first.
      const colleague = { id: 'b', spot: { ...spot, x: alone.x, z: alone.z, pose: 'stand' as const } };
      for (const people of [[{ id: 'a', spot }, colleague], [colleague, { id: 'a', spot }]]) {
        const room = roomForWheels(people, new Set(['a']), plan);
        const at = room.spots.get('a')!;
        assert.ok(!room.spots.has('b'), 'who stands there stays there');
        assert.ok(!overlaps(wheelchairFloor(at), box({ minX: alone.x - 0.19, maxX: alone.x + 0.19, minZ: alone.z - 0.19, maxZ: alone.z + 0.19 })), `L${level}: stops at ${at.x}, ${at.z}, in the colleague at ${alone.x}, ${alone.z}`);
      }
    }
  }
});

test('a wheelchair at a desk or a table has no chair beneath it: neither the desk chair nor one of the meeting table', () => {
  assert.ok(bringsOwnSeat('wheelchair-blue') && !bringsOwnSeat('cane') && !bringsOwnSeat(null));
  const plan = planOfficeRoom({ level: 1 }, 4);
  const desks = plan.desks.slice(0, 2).map((d, i) => ({ ...d, memberId: `m${i}`, occupied: true }));
  assert.equal(roomInstances(plan, desks, []).chairs.length, 2);
  assert.equal(roomInstances(plan, [desks[0], { ...desks[1], ownSeat: true }], []).chairs.length, 1);
  const chairs = dressRoom(plan).items.filter(i => i.kind === 'chair');
  const people = plan.meeting!.seats.map((spot, i) => ({ id: `p${i}`, spot }));
  const { taken, spots } = roomForWheels(people, new Set(['p0', 'p4']), plan);
  assert.equal(spots.size, 0, 'they stay at the table');
  assert.equal(chairs.filter(c => isTaken(c, taken)).length, 2);
});

test('at everything there is to do in the office a wheelchair stops clear of it, of the walls and of the next one', () => {
  for (const level of LEVELS) {
    const plan = planOfficeRoom({ level, facilities: new Set(FACILITY_IDS) }, 8);
    const things = [...plan.facilities.flatMap(f => f.things), ...plan.obstacles, ...plan.fixtures].map(box);
    const floor = furnitureFloor(plan);
    for (const t of plan.facilities.flatMap(f => f.things)) assert.ok(floor.some(b => b.minX === t.minX && b.maxZ === t.maxZ), `L${level}: ${t.name} is kept clear, soft or not`);
    // Nobody in a wheelchair is sent to the other three (logic/routine.ts).
    const stops = plan.facilities.flatMap(f => f.spots).filter(s => !['nap', 'run', 'swing'].includes(s.use)).map(s => ({ use: s.use, floor: wheelchairFloor(wheeledSpot(s.spot)) }));
    for (const [i, a] of stops.entries()) {
      for (const t of things) assert.ok(!overlaps(a.floor, t), `L${level} ${a.use}: in what stands at ${t[0].x - plan.origin.x}, ${t[0].z - plan.origin.z}`);
      for (const b of stops.slice(0, i)) assert.ok(!overlaps(a.floor, b.floor), `L${level}: ${a.use} in ${b.use}`);
    }
  }
});

test('on a walk: off the coffee bar, in the aisle behind a colleague, inside the door', () => {
  const plan = planOfficeRoom({ level: 0 }, 4);
  const furniture = furnitureFloor(plan);
  for (const spot of plan.lounge.filter(s => s.kind === 'coffee')) {
    const at = wheeledSpot(spot);
    for (const f of furniture) assert.ok(!overlaps(wheelchairFloor(at), box(f)), 'not in the bar');
  }
  const seat: Spot = { x: 0, z: 0, kind: 'desk', rotationY: Math.PI, pose: 'sit', way: [{ x: 0, z: 0.42 }, { x: -1, z: 0.42 }] };
  for (const [name, spot] of [['visit', visitSpot(seat)], ['hand-over', handoffSpot(seat)]] as const) {
    const at = wheeledSpot(spot);
    assert.equal(at.pose, 'sit');
    assert.equal(at.z, 0.42, `${name}: in the aisle`);
    const reach = wheelchairFloor(at).map(c => c.z);
    assert.ok(Math.min(...reach) > 0.17 && Math.max(...reach) < 0.67, `${name}: along it, ${Math.min(...reach)}..${Math.max(...reach)}`);
  }
  const door = wheeledSpot(doorSpot(plan));
  assert.ok(door.z - plan.door.z > WHEELCHAIR.back - 0.06, `the handles are out of the wall: ${door.z - plan.door.z}`);
});
