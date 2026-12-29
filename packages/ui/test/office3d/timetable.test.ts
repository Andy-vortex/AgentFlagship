// Who walks by a timetable (logic/handoff.ts) and is not there in time, because the way is long or a wheelchair goes
// round others: nobody vanishes half way to the door, and no folder changes hands across the room. Everything after it
// moves back until they are there. Block SW-C.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { wheeledSpot } from '../../src/office3d/logic/aids.ts';
import { demoTeam } from '../../src/office3d/logic/demoTeam.ts';
import {
  DOOR_EARLY_MS, HANDOVER_MS, LEAVE_MS, arrivedNow, doorOpenAt, doorSpot, episodeEnd, episodeViews, handoffArrival, handoffSpot, keepWaiting,
  nextEpisodeChange, stopArrival, withStops,
  type Episode,
} from '../../src/office3d/logic/handoff.ts';
import type { Spot } from '../../src/office3d/logic/layout.ts';
import { memberZoneOf } from '../../src/office3d/logic/members.ts';
import { createOfficePlanner, type OfficeLevel, type OfficePlan } from '../../src/office3d/logic/officePlan.ts';
import { roomForWheels } from '../../src/office3d/logic/wheelRoom.ts';
import { floorOf } from '../../src/office3d/logic/wheelRoute.ts';
import { isOnTheWay, onArrival, reportWay } from '../../src/office3d/scene/personMotion.ts';
import { Traffic, traveller } from '../../src/office3d/scene/traffic.ts';

/** The whole office with one episode from its start, 60 pictures a second, as the hook and Person.tsx play it. */
function play(level: OfficeLevel, wheeled: string | null, plain: Episode, seconds: number, blocked?: (plan: OfficePlan) => Spot, facilities: readonly string[] = []) {
  const team = demoTeam(20);
  const { plan, spots } = createOfficePlanner(memberZoneOf)({ level, facilities: new Set(facilities) }, team, new Map());
  const [e] = withStops([plain], [], plan);
  const wheels = new Set(wheeled ? [wheeled] : []);
  const people = team.flatMap(m => (spots.has(m.id) ? [{ id: m.id, spot: spots.get(m.id)! }] : []));
  const room = roomForWheels(people, wheels, plan);
  const places = new Map<string, Spot>(people.map(p => [p.id, room.spots.get(p.id) ?? p.spot]));
  const at = (id: string, spot: Spot) => (wheels.has(id) ? wheeledSpot(spot) : spot);
  const traffic = new Traffic();
  traffic.setFloor(floorOf(plan, [], room.taken));
  const all = people.map(p => {
    const o = traveller(p.id, at(p.id, p.spot));
    traffic.join(o);
    traffic.aim(o, at(p.id, places.get(p.id)!), wheels.has(p.id), false);
    return o;
  });
  if (blocked) {
    const other = traveller('visitor', blocked(plan));
    traffic.join(other);
    traffic.aim(other, blocked(plan), false, false);
    all.push(other);
  }
  const me = all.find(o => o.id === e.id)!;
  const distance = (to: Spot) => Math.hypot(me.state.pos.x - at(e.id, to).x, me.state.pos.z - at(e.id, to).z);
  let episodes: readonly Episode[] = [e];
  let carried = false;
  const seen = { stopped: [] as number[], picked: null as null | number, handedOver: null as null | { ms: number; off: number }, over: null as null | { ms: number; off: number }, doorOpen: false };
  for (let f = 0; f < seconds * 60; f++) {
    const ms = Math.round((f * 1000) / 60);
    episodes = keepWaiting(episodes, ms, places, () => !!me.asked || !!me.state.walk, plan);
    const view = episodeViews(episodes, ms, places, plan).get(e.id);
    if (carried && !view?.carrying && e.kind === 'handoff') seen.handedOver = { ms, off: distance(handoffSpot(places.get(e.to)!)) };
    if (!carried && view?.carrying && e.kind === 'handoff' && e.via) seen.picked = distance(e.via);
    const stop = stopArrival(episodes[0], places, plan);
    if (stop !== null && !episodes[0].awaited && episodes[0].lates?.length === 1 && !seen.stopped.length) seen.stopped.push(stop, distance((e as { via: Spot }).via));
    carried = !!view?.carrying;
    if (!view) {
      seen.over = { ms, off: distance(e.kind === 'leave' ? doorSpot(plan) : places.get(e.id)!) };
      break;
    }
    seen.doorOpen = doorOpenAt(episodes, ms, places, plan);
    traffic.aim(me, at(e.id, view.spot), wheels.has(e.id), false);
    for (const o of all) if (traffic.frame(o, 1 / 60, f / 60).arrived) episodes = arrivedNow(episodes, ms, places, o.id, plan);
  }
  return { ...seen, planned: e, plan, episode: episodes[0], places };
}

const LEAVING: ReadonlyArray<readonly [string, OfficeLevel, string | null, string]> = [
  ['a wheelchair out of the narrowest aisle', 1, 'codebuddy', 'codebuddy'],
  ['a wheelchair from the far desk of the largest office', 6, 'warp', 'warp'],
  ['on foot from the far desk', 1, null, 'warp'],
  ['on foot across the largest office', 6, null, 'iflow'],
];
for (const [name, level, wheeled, id] of LEAVING) {
  test(`somebody leaves and is drawn until they are at the door: ${name}`, () => {
    const r = play(level, wheeled, { kind: 'leave', id, start: 0 }, 40);
    assert.ok(r.over, 'gone in the end');
    assert.ok(r.over.off < 0.07, `gone ${r.over.off} from the door`);
    assert.ok(r.over.ms > LEAVE_MS, 'the timetable alone would have been too short');
    assert.equal(r.doorOpen, true, 'through the open door');
  });
}

for (const [from, to, level] of [['gemini', 'codebuddy', 1], ['goose', 'codebuddy', 1], ['roo', 'codebuddy', 6]] as const) {
  test(`a folder changes hands beside the colleague, however long the wheelchair takes: ${from} to ${to}`, () => {
    const e: Episode = { kind: 'handoff', id: from, to, start: 0 };
    const r = play(level, from, e, 60);
    const planned = handoffArrival(e, r.places)!;
    assert.ok(r.handedOver && r.handedOver.off < 0.07, `handed over ${r.handedOver?.off} from the colleague`);
    assert.ok(r.handedOver.ms > planned + HANDOVER_MS / 2 + 2000, 'it was that much later than planned');
    assert.ok(r.over && r.over.ms < 45_000, 'and it comes to an end');
  });
}

test('a sheet is taken from the printer, and somebody welcomed at the front desk, only once their wheelchair is there', () => {
  const printed = play(1, 'codebuddy', { kind: 'handoff', id: 'codebuddy', to: 'warp', start: 0 }, 60, undefined, ['facility.print-corner']);
  assert.ok(printed.planned.kind === 'handoff' && printed.planned.via, 'by way of the printer');
  assert.ok(printed.picked !== null && printed.picked < 0.07, `the sheet in hand ${printed.picked} from the printer`);
  assert.ok(printed.handedOver && printed.handedOver.off < 0.07, `handed over ${printed.handedOver?.off} from the colleague`);
  assert.ok(printed.stopped[0] > stopArrival(printed.planned, printed.places, printed.plan)!, 'later than planned');
  assert.ok(printed.over, 'and it comes to an end');
  const welcomed = play(5, 'warp', { kind: 'enter', id: 'warp', start: 0 }, 60, undefined, ['facility.front-desk']);
  assert.ok(welcomed.planned.kind === 'enter' && welcomed.planned.via, 'by way of the front desk');
  assert.ok(welcomed.stopped[1] < 0.07, `counted as there ${welcomed.stopped[1]} from the front desk`);
  assert.ok(welcomed.over);
  // Held up on the way there: the welcome begins when they are there, not before.
  const { planned, places, plan } = welcomed;
  const due = stopArrival(planned, places, plan)!;
  const waited = keepWaiting([planned], due, places, () => true, plan);
  assert.ok(episodeEnd(waited[0], places, plan) > episodeEnd(planned, places, plan));
  const there = arrivedNow(waited, due + 5000, places, 'warp', plan);
  assert.equal(episodeEnd(there[0], places, plan), episodeEnd(planned, places, plan) + 5000);
});

test('who is there in time keeps the timetable, and the walk back is not taken for being late', () => {
  const at = (x: number, z: number): Spot => ({ x, z, rotationY: 0, pose: 'sit', kind: 'desk', way: [{ x, z: z + 0.5 }] });
  const places = new Map([['a', at(2, 1)], ['b', at(4, 2)]]);
  const give: Episode = { kind: 'handoff', id: 'a', to: 'b', start: 0 };
  const due = handoffArrival(give, places)!;
  const before = [give];
  assert.equal(keepWaiting(before, due - 1, places, () => true), before, 'not due yet');
  const onTime = keepWaiting(before, due, places, () => false);
  assert.equal(handoffArrival(onTime[0] as typeof give, places), due);
  assert.equal(keepWaiting(onTime, due + HANDOVER_MS + 1, places, () => true), onTime, 'on the way back');
  const late = keepWaiting(before, due + 5, places, () => true);
  assert.equal(arrivedNow(late, due + 700, places, 'b'), late, 'somebody else arrived');
  const there = arrivedNow(late, due + 700, places, 'a');
  assert.equal(handoffArrival(there[0] as typeof give, places), due + 700);
  assert.equal(arrivedNow(there, due + 9000, places, 'a'), there, 'home again: nothing more');
});

test('nobody vanishes half way, however long they take; who got there unheard is not waited for for ever', () => {
  const places = new Map<string, Spot>([['a', { x: 3, z: 3, rotationY: 0, pose: 'sit', kind: 'desk', way: [] }]]);
  const plan = { door: { x: 0.5, z: 0 }, waiting: [] };
  let episodes: readonly Episode[] = [{ kind: 'leave', id: 'a', start: 0 }];
  let next: number | null = LEAVE_MS;
  // As the hook does it: it wakes up when the episode would end, and looks whether they are there.
  for (let k = 0; k < 10; k++) {
    episodes = keepWaiting(episodes, next!, places, () => true);
    assert.equal(episodeViews(episodes, next!, places, plan).size, 1, `drawn after ${next} ms`);
    const later = nextEpisodeChange(episodes, next!, places);
    assert.ok(later !== null && later - next! <= 30_000, 'looked for again within half a minute');
    next = later;
  }
  episodes = keepWaiting(episodes, next!, places, () => false);
  assert.equal(episodeViews(episodes, next!, places, plan).size, 1, 'at the door, which opens');
  assert.equal(doorOpenAt(episodes, next!, places, plan), true);
  assert.equal(episodeEnd(episodes[0], places), next! + DOOR_EARLY_MS);
  assert.equal(episodeViews(episodes, next! + DOOR_EARLY_MS, places, plan).size, 0);
});

test('a leaving wheelchair whose way is blocked for good still leaves by the door', () => {
  const r = play(1, 'codebuddy', { kind: 'leave', id: 'codebuddy', start: 0 }, 120, plan => {
    // Somebody stands in front of the door and never moves on.
    const door = doorSpot(plan);
    return { ...door, x: door.x, z: door.z + 0.1 };
  });
  assert.ok(r.over && r.over.off < 0.07, `gone ${r.over?.off} from the door`);
  assert.ok(r.over.ms > LEAVE_MS + 8000, `it waited for them first (${r.over.ms} ms)`);
});

test('people say when they set off and when they are there; the hook listens and asks', () => {
  const heard: string[] = [];
  const off = onArrival(id => heard.push(id));
  reportWay('a', true);
  assert.deepEqual([isOnTheWay('a'), isOnTheWay('b'), heard], [true, false, []]);
  reportWay('a', false);
  assert.deepEqual([isOnTheWay('a'), heard], [false, ['a']]);
  off();
  reportWay('a', false);
  assert.deepEqual(heard, ['a']);

  const read = (path: string) => readFileSync(new URL(`../../src/office3d/${path}`, import.meta.url), 'utf8');
  const person = read('scene/Person.tsx');
  assert.match(person, /const going = !!one\.state\.walk \|\| !!one\.asked;[\s\S]{0,90}reportWay\(id, going\);/);
  assert.match(person, /if \(step\.arrived\) reportWay\(id, false\);/);
  assert.match(person, /runtime\.people\.delete\(id\);\s*runtime\.setMoving\('walk:' \+ id, false\);\s*reportWay\(id, false\);/);
  const hook = read('hooks/useIdleMotion.ts');
  assert.match(hook, /keepWaiting\(track\.episodes, t, places, isOnTheWay, plan\)\.filter/);
  assert.match(hook, /keepWaiting\(tr\.episodes, t, tr\.places, isOnTheWay, plan\)/);
  assert.match(hook, /onArrival\(id => \{[\s\S]{0,120}arrivedNow\(tr\.episodes, t, tr\.places, id, plan\)[\s\S]{0,120}goOn\(t\);/);
  assert.match(hook, /window\.setTimeout\(\(\) => goOn\(clock\.now\(\)\)/);
  assert.match(hook, /const onArrive = \(\) => \{[\s\S]{0,120}if \(isOnTheWay\(e\.id\)\) return;/, 'no wave to somebody who is not there');
});
