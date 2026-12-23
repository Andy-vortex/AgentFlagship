// Wheelchairs on their way (logic/wheelRoute.ts, scene/traffic.ts): frame by frame, in the whole office, no wheelchair
// goes through anybody and nobody goes through one; everybody gets where they were going without jumping there.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { wheeledSpot } from '../../src/office3d/logic/aids.ts';
import { demoTeam } from '../../src/office3d/logic/demoTeam.ts';
import { doorSpot, handoffSpot, walkMs } from '../../src/office3d/logic/handoff.ts';
import { IDLE_DWELL_MS, visitSpot, wanderSpots } from '../../src/office3d/logic/idle.ts';
import type { Spot } from '../../src/office3d/logic/layout.ts';
import { memberZoneOf } from '../../src/office3d/logic/members.ts';
import { createOfficePlanner, type OfficeLevel, type OfficePlan } from '../../src/office3d/logic/officePlan.ts';
import { WHEELCHAIR, overlaps, roomForWheels, wheelchairFloor } from '../../src/office3d/logic/wheelRoom.ts';
import { floorOf } from '../../src/office3d/logic/wheelRoute.ts';
import { advanceMotion, baseClip, CLIPS, restingAt, startWalk } from '../../src/office3d/scene/personMotion.ts';
import { Traffic, placeOf, traveller, underWay, type Traveller } from '../../src/office3d/scene/traffic.ts';

/** Written out here on purpose: the size of a body must not shrink with the code (0.19 to each side, as wheelRoom.ts has it). */
const HALF = 0.19;
/** At its own desk the handles of a wheelchair stand over the aisle, which leaves this much behind the wheels' middle. */
const AT_DESK = 0.22;

type Homes = ReadonlyMap<string, Spot>;
interface Move { id: string; at: number; to: (homes: Homes, plan: OfficePlan) => Spot }
const toDoor = (_: Homes, plan: OfficePlan) => doorSpot(plan);
const toHandOver = (to: string) => (homes: Homes) => handoffSpot(homes.get(to)!);
const toVisit = (to: string) => (homes: Homes) => visitSpot(homes.get(to)!);
const home = (id: string) => (homes: Homes) => homes.get(id)!;

const turned = (x: number, z: number, heading: number, half: number, back: number, front: number) => {
  const [s, c] = [Math.sin(heading), Math.cos(heading)];
  return [[-half, -back], [half, -back], [half, front], [-half, front]].map(([side, ahead]) => ({ x: x + side * c + ahead * s, z: z - side * s + ahead * c }));
};
const body = (o: Traveller) => turned(o.state.pos.x, o.state.pos.z, o.state.heading, HALF, HALF, HALF);
const chair = (o: Traveller) => {
  const desk = o.place?.kind === 'desk' && Math.abs(Math.sin(o.place.rotationY)) < 0.5;
  return desk ? turned(o.state.pos.x, o.state.pos.z, o.state.heading, WHEELCHAIR.half, AT_DESK, WHEELCHAIR.front) : wheelchairFloor({ ...o.state.pos, rotationY: o.state.heading });
};

/** The office of `level` with 20 people, some in wheelchairs, for `seconds` at 60 pictures a second. */
function office(level: OfficeLevel, wheeled: ReadonlySet<string>, moves: readonly Move[], seconds: number) {
  const team = demoTeam(20);
  const { plan, spots } = createOfficePlanner(memberZoneOf)({ level }, team, new Map());
  const people = team.flatMap(m => (spots.has(m.id) ? [{ id: m.id, spot: spots.get(m.id)! }] : []));
  const room = roomForWheels(people, wheeled, plan);
  const homes = new Map(people.map(p => [p.id, room.spots.get(p.id) ?? p.spot]));
  const at = (id: string, spot: Spot) => (wheeled.has(id) ? wheeledSpot(spot) : spot);
  const traffic = new Traffic();
  traffic.setFloor(floorOf(plan, [], room.taken));
  const all = people.map(p => {
    const one = traveller(p.id, at(p.id, homes.get(p.id)!));
    traffic.join(one);
    traffic.aim(one, at(p.id, homes.get(p.id)!), wheeled.has(p.id), false);
    return one;
  });
  const found: string[] = [];
  let far = 0;
  const cutShort: string[] = [];
  const waited = new Map<string, number>();
  let unplanned = 0;
  const todo = [...moves];
  for (let f = 0; f < seconds * 60; f++) {
    const now = f / 60;
    for (const m of todo.filter(m => m.at <= now)) {
      todo.splice(todo.indexOf(m), 1);
      const one = all.find(o => o.id === m.id)!;
      if (one.asked || one.state.walk) cutShort.push(m.id);
      traffic.aim(one, at(m.id, m.to(homes, plan)), wheeled.has(m.id), false);
    }
    for (const o of all) {
      const before = { ...o.state.pos };
      traffic.frame(o, 1 / 60, now);
      far = Math.max(far, Math.hypot(o.state.pos.x - before.x, o.state.pos.z - before.z));
      if (wheeled.has(o.id) && o.state.walk && !o.state.walk.route) unplanned++;
      if ((o.asked || o.state.walk) && !underWay(o)) waited.set(o.id, (waited.get(o.id) ?? 0) + 1 / 60);
    }
    for (const [i, a] of all.entries()) for (const b of all.slice(i + 1)) {
      const hit = (wheeled.has(a.id) && overlaps(chair(a), body(b))) || (wheeled.has(b.id) && overlaps(chair(b), body(a)));
      if (hit) found.push(`${now.toFixed(2)} s: ${a.id} (${a.state.pos.x.toFixed(2)}, ${a.state.pos.z.toFixed(2)}) and ${b.id} (${b.state.pos.x.toFixed(2)}, ${b.state.pos.z.toFixed(2)})`);
    }
  }
  return { all, one: (id: string) => all.find(o => o.id === id)!, homes, plan, found, far, cutShort, waited, unplanned, squeezed: traffic.squeezed };
}

function nobodyTouched(name: string, r: ReturnType<typeof office>, moves: readonly Move[]) {
  assert.deepEqual(r.found.slice(0, 5), [], `${name}: ${r.found.length} times in somebody`);
  assert.deepEqual(r.cutShort, [], `${name}: they got there before they went back`);
  assert.equal(r.squeezed, 0, `${name}: there was a way each time`);
  assert.equal(r.unplanned, 0, `${name}: a wheelchair looks for its way before it sets off`);
  // The fastest anybody walks is well under this in a picture: nobody jumps.
  assert.ok(r.far < 0.12, `${name}: ${r.far} in one picture`);
  const ends = new Map(moves.map(m => [m.id, m.to(r.homes, r.plan)]));
  for (const o of r.all) {
    assert.ok(!o.asked && !o.state.walk, `${name}: ${o.id} is still on the way`);
    const spot = o.at!;
    assert.ok(Math.hypot(o.state.pos.x - spot.x, o.state.pos.z - spot.z) < 0.07, `${name}: ${o.id} got there`);
    // Nobody was pushed aside to make room.
    if (!ends.has(o.id)) assert.deepEqual([o.state.pos.x, o.state.pos.z], [spot.x, spot.z], `${name}: ${o.id} stayed`);
  }
}

const there = (id: string, to: Move['to'], back = 12): Move[] => [{ id, at: 0.1, to }, { id, at: back, to: home(id) }];
const ROUTES: ReadonlyArray<readonly [name: string, level: OfficeLevel, wheeled: readonly string[], moves: readonly Move[], seconds: number]> = [
  ['from the board to the door, past the others who wait there', 1, ['gemini', 'codex'], [{ id: 'gemini', at: 0.1, to: toDoor }], 12],
  ['from the sofa to a desk with a folder, and back', 1, ['gemini', 'codex'], there('codex', toHandOver('qwen')), 26],
  ['from the far desk to a colleague in another row, and back', 1, ['warp'], there('warp', toVisit('claude')), 26],
  ['from a desk between two others to the door, and back', 1, ['kimi'], there('kimi', toDoor), 26],
  ['from a stool to a visit, and back', 1, ['droid'], there('droid', toVisit('claude')), 26],
  ['from the bar to a desk in the smallest office, and back', 0, ['opencode'], there('opencode', toHandOver('claude')), 26],
  ['across the largest office, and back', 6, ['iflow'], there('iflow', toVisit('claude')), 26],
  ['along the whole aisle behind the others at their desks, and back', 1, ['claude'], there('claude', toHandOver('codebuddy')), 28],
  ['between two rows from one desk to another, and back', 1, ['amp'], there('amp', toHandOver('codebuddy')), 28],
  ['out of the aisle of the largest office, and back', 6, ['crush'], there('crush', toHandOver('claude')), 28],
  ['past the corner of a colleague at the end of a row', 1, ['cline'], [{ id: 'cline', at: 0.1, to: toHandOver('warp') }], 14],
  ['out of the first row and into the next, past the colleague at its head', 1, ['aider'], [{ id: 'aider', at: 0.1, to: toHandOver('crush') }], 18],
];
const toStroll = (x: number) => (_: Homes, plan: OfficePlan) => wanderSpots(plan).filter(s => s.aisle).reduce((a, b) => (Math.abs(b.x - x) < Math.abs(a.x - x) ? b : a));
const MORE: typeof ROUTES = [
  ['home again out of the first aisle, past the head of the row', 1, ['qwen'], there('qwen', toHandOver('claude')), 28],
  ['from the lounge to a colleague at the head of a row', 4, ['iflow'], there('iflow', toVisit('kimi')), 26],
  ['from the lounge in beside the far desk', 2, ['grok'], there('grok', toVisit('crush'), 20), 40],
  ['a stroll that ends in the aisle right behind somebody', 1, ['droid'], there('droid', toStroll(0.8)), 24],
  ['from the board into the first aisle, along the one line where there is room', 1, ['gemini'], there('gemini', toHandOver('aider')), 28],
  ['in behind the last colleague of a row', 1, ['cursor'], there('cursor', toHandOver('codebuddy')), 28],
  ['a stroll along the corridor, past the sofa', 1, ['goose'], there('goose', (_, plan) => wanderSpots(plan).find(s => s.z === 1.42)!), 28],
  ['across two aisles', 1, ['kimi'], there('kimi', toHandOver('cline')), 30],
];
for (const [name, level, wheeled, moves, seconds] of [...ROUTES, ...MORE]) {
  test(`a wheelchair goes through nobody: ${name}`, () => {
    nobodyTouched(name, office(level, new Set(wheeled), moves, seconds), moves);
  });
}

test('two wheelchairs and two on foot at once: they let each other pass or go round', () => {
  const moves: Move[] = [
    { id: 'gemini', at: 0.1, to: toDoor }, { id: 'claude', at: 0.4, to: toHandOver('qwen') },
    { id: 'codex', at: 0.7, to: toHandOver('kimi') }, { id: 'cursor', at: 1, to: toVisit('aider') },
    ...['gemini', 'claude', 'codex', 'cursor'].map((id, i) => ({ id, at: 13 + i / 2, to: home(id) })),
  ];
  const r = office(1, new Set(['gemini', 'codex']), moves, 45);
  nobodyTouched('four at once', r, moves);
  assert.ok([...r.waited.values()].some(s => s > 0.1), 'somebody waited for somebody');
});

test('on foot they go round a wheelchair that stands where they always walk', () => {
  const plan = office(1, new Set(), [], 0.02).plan;
  const row = plan.corridorX;
  const from: Spot = { x: row, z: plan.origin.z + 1.6, rotationY: 0, pose: 'stand', kind: 'waiting', way: [] };
  const to: Spot = { ...from, z: from.z + 3 };
  const parked: Spot = { ...from, z: from.z + 1.5, pose: 'sit', parked: true };
  const traffic = new Traffic();
  traffic.setFloor(floorOf(plan));
  const [walker, other] = [traveller('a', from), traveller('b', parked)];
  for (const [o, spot, wheels] of [[walker, from, false], [other, parked, true]] as const) {
    traffic.join(o);
    traffic.aim(o, spot, wheels, false);
  }
  traffic.aim(walker, to, false, false);
  let aside = 0;
  for (let f = 0; f < 600; f++) {
    traffic.frame(walker, 1 / 60, f / 60);
    aside = Math.max(aside, Math.abs(walker.state.pos.x - row));
    assert.ok(!overlaps(chair(other), body(walker)), `through it at ${walker.state.pos.z}`);
  }
  assert.ok(aside > 0.3 && walker.state.pos.z === to.z, `round it (${aside}) and there (${walker.state.pos.z})`);
  traffic.leave(other);
  traffic.aim(walker, from, false, false);
  assert.ok(walker.state.walk && !walker.state.walk.route, 'it is gone: straight on, at once');
});

test('a wheelchair that drops by gets there before the visit is over, although it goes round others', () => {
  for (const [id, host] of [['cursor', 'crush'], ['codex', 'crush'], ['droid', 'crush'], ['grok', 'cline']]) {
    const { homes } = office(1, new Set([id]), [], 0.02);
    // The timetable (logic/idle.ts) counts the way on foot and sends them home again after the visit.
    const until = (walkMs(homes.get(id)!, visitSpot(homes.get(host)!)) + IDLE_DWELL_MS.visit) / 1000;
    const one = office(1, new Set([id]), [{ id, at: 0, to: toVisit(host) }], until).one(id);
    assert.ok(!one.asked && !one.state.walk, `${id} is beside ${host} after ${until.toFixed(1)} s`);
  }
});

/** A wheelchair at the board that wants to go straight along it, and somebody on foot who is not there yet. */
function alongTheBoard() {
  const plan = office(1, new Set(), [], 0.02).plan;
  const z = plan.origin.z + 1.4;
  const from: Spot = { x: plan.corridorX - 1.4, z, rotationY: Math.PI / 2, pose: 'sit', kind: 'waiting', way: [], parked: true };
  const to: Spot = { ...from, x: plan.corridorX + 1.6 };
  const traffic = new Traffic();
  traffic.setFloor(floorOf(plan));
  const wheels = traveller('a', from);
  traffic.join(wheels);
  traffic.aim(wheels, from, true, false);
  const enter = (spot: Spot) => {
    const o = traveller('b', spot);
    traffic.join(o);
    traffic.aim(o, spot, false, false);
    return o;
  };
  return { traffic, wheels, from, to, enter };
}

test('somebody who was not there when they set off: the wheelchair stops in front of them and goes round', () => {
  const { traffic, wheels, from, to, enter } = alongTheBoard();
  traffic.aim(wheels, to, true, false);
  let other: Traveller | null = null;
  let stood = 0;
  for (let f = 0; f < 900; f++) {
    traffic.frame(wheels, 1 / 60, f / 60);
    // They appear right on the way, an arm's length ahead.
    if (!other && wheels.state.pos.x > from.x + 0.8) other = enter({ ...from, x: wheels.state.pos.x + 0.9, pose: 'stand', parked: undefined });
    if (!other) continue;
    if (wheels.state.walk && !underWay(wheels)) stood++;
    assert.ok(!overlaps(chair(wheels), body(other)), `in them at ${wheels.state.pos.x}`);
  }
  assert.ok(other && stood > 5, `it stood for ${stood} pictures`);
  assert.equal(wheels.state.pos.x, to.x);
  assert.equal(traffic.squeezed, 0);
});

test('somebody stands where it wants to go: it waits until they have left; when they never leave it goes there after a while', () => {
  for (const leaves of [true, false]) {
    const { traffic, wheels, from, to, enter } = alongTheBoard();
    const other = enter({ ...to, pose: 'stand', parked: undefined });
    traffic.aim(wheels, to, true, false);
    let there = Infinity;
    for (let f = 0; f < 60 * 40; f++) {
      if (leaves && f === 180) traffic.leave(other);
      traffic.frame(wheels, 1 / 60, f / 60);
      if (f < (leaves ? 180 : 480)) assert.equal(wheels.state.pos.x, from.x, `at ${f / 60} s it waits`);
      if (wheels.state.pos.x === to.x) there = Math.min(there, f / 60);
    }
    assert.ok(there < (leaves ? 9 : 35), `there after ${there} s`);
    assert.equal(traffic.squeezed, leaves ? 0 : 1);
  }
});

test('the scene moves people by it: every person asks, and it knows the floor', () => {
  const source = (name: string) => readFileSync(new URL(`../../src/office3d/scene/${name}`, import.meta.url), 'utf8');
  assert.match(source('Person.tsx'), /runtime\.traffic\.join\(one\);\s*return \(\) => runtime\.traffic\.leave\(one\);/);
  assert.match(source('Person.tsx'), /runtime\.traffic\.aim\(one, spot, wheeled, runtime\.reducedMotion,/);
  assert.match(source('Person.tsx'), /const step = runtime\.traffic\.frame\(one, rawDelta, clock\.elapsedTime\);/);
  assert.match(source('OfficeCanvas.tsx'), /runtime\.traffic\.setFloor\(floorOf\(plan, pieces\.filter\(p => p\.at\.y < 0\.05\)\.map\(p => p\.at\), taken\)\);/);
});

test('without a wheelchair in the office everybody walks exactly as before', () => {
  const [a, b]: Spot[] = [{ x: 0, z: 0, rotationY: Math.PI, pose: 'sit', kind: 'desk', way: [{ x: 0, z: 0.42 }, { x: 2.4, z: 0.42 }] }, { x: 3, z: 3, rotationY: 0, pose: 'stand', kind: 'waiting', way: [{ x: 2.4, z: 3 }] }];
  const traffic = new Traffic();
  traffic.setFloor(floorOf(office(1, new Set(), [], 0.02).plan));
  const [one, other] = [traveller('a', a), traveller('b', { ...b, x: 2.4, z: 1.5 })];
  for (const o of [one, other]) traffic.join(o);
  traffic.aim(one, a, false, false);
  traffic.aim(other, { ...b, x: 2.4, z: 1.5 }, false, false);
  traffic.aim(one, b, false, false);
  const plain = restingAt(a);
  plain.walk = startWalk(plain, a, b);
  for (let f = 0; f < 400; f++) {
    traffic.frame(one, 1 / 60, f / 60);
    advanceMotion(plain, b, 1 / 60);
    assert.deepEqual([one.state.pos, one.state.heading, one.state.y], [plain.pos, plain.heading, plain.y]);
  }
  assert.equal(traffic.squeezed, 0);
});

test('while they wait for somebody to pass they stay as they were: seated, looking the same way, wheels still', () => {
  const desk: Spot = { x: 0, z: 0, rotationY: Math.PI, pose: 'sit', kind: 'desk', way: [{ x: 0, z: 0.42 }, { x: 2.4, z: 0.42 }] };
  const to: Spot = { x: 3, z: 3, rotationY: 0, pose: 'stand', kind: 'waiting', way: [{ x: 2.4, z: 3 }] };
  const one = traveller('a', desk);
  new Traffic().aim(one, desk, false, false);
  one.place = desk;
  one.at = to;
  one.state.walk = { ...startWalk(one.state, desk, to), wait: 1 };
  const before = structuredClone({ pos: one.state.pos, heading: one.state.heading, y: one.state.y });
  for (let f = 0; f < 50; f++) advanceMotion(one.state, to, 1 / 60);
  assert.deepEqual({ pos: one.state.pos, heading: one.state.heading, y: one.state.y }, before);
  assert.ok(!underWay(one) && placeOf(one) === desk);
  assert.equal(baseClip(underWay(one), placeOf(one)!.pose, 'wheelchair-blue'), CLIPS.wheelSit);
  for (let f = 0; f < 20; f++) advanceMotion(one.state, to, 1 / 60);
  assert.ok(underWay(one) && placeOf(one) === to);
});
