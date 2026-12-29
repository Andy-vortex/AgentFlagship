// The day of the office, habits and what resting people do with the facilities (blocks U8 and U10): logic/routine.ts,
// logic/habits.ts, the choices in logic/idle.ts and the stops of logic/handoff.ts. No clock and no chance anywhere:
// every time below is a plain number.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import type { MemberAid } from '@agent-office/shared';
import { FACILITY_IDS, facilitySpots } from '../../src/office3d/logic/facilities.ts';
import {
  ENTER_DOOR_MS, PRINT_MS, WELCOME_MS, doorSpot, episodeEnd, episodeViews, handoffArrival, nextEpisodeChange, walkMs, withStops, type Episode,
} from '../../src/office3d/logic/handoff.ts';
import { HABITS, habitInText, habitOf, type HabitId } from '../../src/office3d/logic/habits.ts';
import { IDLE_SLOT_MS, IDLE_WARMUP_MS, MAX_IDLE_WALKERS, weightedOrder } from '../../src/office3d/logic/idle.ts';
import { deskSeat, type Spot } from '../../src/office3d/logic/layout.ts';
import type { Activity } from '../../src/office3d/logic/members.ts';
import { planOffice, type OfficeLevel } from '../../src/office3d/logic/officePlan.ts';
import {
  CUP_MS, STAY_BLOCK, STRETCH_AFTER_MS, STRETCH_EVERY_MS, STRETCH_MS, STRETCH_SOONER_MS, dozes, errandChoices, errandsOf, loopsNow, minutesAt, routineAt, staysOf,
  type RoutineAct, type RoutineInput, type RoutineMember,
} from '../../src/office3d/logic/routine.ts';
import { TEXT_LIMITS } from '../../src/world/model.ts';

const HOUR = 3600_000;
const MIX: readonly Activity[] = ['working', 'resting', 'resting', 'waitingUser', 'resting', 'working', 'resting', 'waitingColleague'];

function office(hour: number, { level = 6, facilities = FACILITY_IDS as readonly string[], habit = undefined as HabitId | undefined, n = 20, mix = MIX } = {}): RoutineInput {
  const rows = Array.from({ length: n }, (_, i) => ({ id: 'm' + String(i).padStart(2, '0'), activity: mix[i % mix.length], isSupervisor: i === 0 }));
  const layout = planOffice({ level: level as OfficeLevel, facilities: new Set(facilities) }, rows);
  const members: RoutineMember[] = rows.filter(r => layout.spots.has(r.id)).map(r => {
    const desk = layout.desks.find(d => d.memberId === r.id);
    return { id: r.id, activity: r.activity, spot: layout.spots.get(r.id)!, habit: habit ?? habitOf(r.id), desk: desk && deskSeat(desk, layout.plan) };
  });
  return { now: 0, plan: layout.plan, members, enabled: true, dayStart: -hour * HOUR, pets: true };
}

/** Everything that is done in `hours` hours, one entry per errand or stay. */
function done(input: RoutineInput, hours = 2): Map<string, number> {
  const count = new Map<string, number>();
  for (let slot = 0; slot < (hours * HOUR) / IDLE_SLOT_MS; slot++) {
    for (const a of errandsOf(input, slot).actions) count.set(a.kind, (count.get(a.kind) ?? 0) + 1);
    if (slot % STAY_BLOCK === 0) for (const s of staysOf(input, slot)) count.set(s.use, (count.get(s.use) ?? 0) + 1);
  }
  return count;
}
const share = (count: ReadonlyMap<string, number>, ...kinds: string[]) =>
  kinds.reduce((n, k) => n + (count.get(k) ?? 0), 0) / [...count.values()].reduce((a, b) => a + b, 0);

test('habits: eight with a name of their own; the text decides, otherwise the id, always the same', () => {
  assert.equal(HABITS.length, 8);
  assert.equal(new Set(HABITS.map(h => h.id)).size, 8);
  for (const h of HABITS) {
    assert.equal(habitInText(h.label), h.id, h.label);
    assert.ok([...h.label].length <= TEXT_LIMITS.habit.max);
    assert.equal(habitOf('anyone', ` ${h.label} `), h.id);
  }
  assert.equal(habitInText('一到下午就想喝茶'), 'coffee');
  assert.equal(habitInText('喜欢看猫'), 'pets');
  for (const none of ['', '  ', null, undefined, '爱发呆']) assert.equal(habitInText(none), null);
  assert.equal(habitOf('claude', '爱发呆'), habitOf('claude'));
  const people = Array.from({ length: 200 }, (_, i) => habitOf('agent-' + i));
  for (const h of HABITS) assert.ok(people.filter(p => p === h.id).length >= 10, `${h.label} is somebody's default`);
});

test('the same moment gives the same picture, whatever the order of the members', () => {
  for (const hour of [9, 12.5, 15, 18, 23]) {
    const input = office(hour);
    for (let t = 0; t < HOUR / 2; t += 7001) {
      const a = routineAt({ ...input, now: t });
      const b = routineAt({ ...input, now: t, members: [...input.members].reverse() });
      for (const what of ['spots', 'acts', 'props'] as const) assert.deepEqual([...a[what]].sort(), [...b[what]].sort(), `${what} at ${hour} + ${t}`);
      assert.equal(a.next, b.next);
    }
  }
});

test('only resting people take part; at most three walk; nobody is in two places or in another one\'s', () => {
  for (const hour of [9, 12.5, 15, 18, 23]) {
    const input = office(hour);
    const resting = new Set(input.members.filter(m => m.activity === 'resting').map(m => m.id));
    let most = 0;
    for (let t = 0; t < HOUR; t += 1000) {
      const v = routineAt({ ...input, now: t });
      for (const id of [...v.spots.keys(), ...v.props.keys(), ...v.acts.keys()]) assert.ok(resting.has(id), `${id} works or waits`);
      const out = [...v.actions, ...v.stays];
      const walking = out.filter(a => (t >= a.start && t < a.arrive) || (t >= a.leave && t < a.end));
      most = Math.max(most, walking.length);
      assert.ok(walking.length <= MAX_IDLE_WALKERS, `${walking.length} walk at ${t}`);
      const there = out.filter(a => t >= a.start && t < a.end).map(a => a.id);
      assert.equal(new Set(there).size, there.length, `one at a time: ${there.join()} at ${hour} + ${t}`);
      const places = [...v.spots.values(), ...input.members.filter(m => !v.spots.has(m.id)).map(m => m.spot)];
      places.forEach((a, i) => places.slice(i + 1).forEach(b => assert.ok(Math.hypot(a.x - b.x, a.z - b.z) >= 0.3, `two people at ${a.x},${a.z}, ${hour} + ${t}`)));
    }
    assert.ok(most >= 2, 'and it is alive');
  }
});

test('somebody who waits is not sent anywhere, even from a seat in the lounge; no place is offered in two slots in a row', () => {
  const input = office(15);
  const calm = input.members.filter(m => m.activity === 'resting').map(m => ({ ...m, activity: 'waitingUser' as const }));
  for (let slot = 0; slot < 200; slot++) assert.equal(errandsOf({ ...input, members: calm }, slot).actions.length + staysOf({ ...input, members: calm }, slot).length, 0);
  const m = input.members[1];
  const places = (slot: number) => errandChoices(m, input.plan, slot, input.dayStart).filter(c => c.spots && c.kind !== 'tidy').flatMap(c => c.spots!.map(s => `${s.x},${s.z}`));
  for (let slot = 0; slot < 4; slot++) for (const at of places(slot)) assert.ok(!places(slot + 1).includes(at), at);
});

test('next: nothing changes in between, whatever happens', () => {
  const input = office(12.5);
  const seen = (t: number) => {
    const v = routineAt({ ...input, now: t });
    return JSON.stringify([[...v.spots].map(([id, s]) => [id, s.x, s.z]).sort(), [...v.acts].sort(), [...v.props].sort()]);
  };
  for (let t = 0, steps = 0; t < HOUR / 2; steps++) {
    const { next } = routineAt({ ...input, now: t });
    assert.ok(next > t && next - t <= IDLE_SLOT_MS && steps < 2000);
    const now = seen(t);
    for (const at of [t + (next - t) / 3, next - 1]) assert.equal(seen(at), now, `${t}..${next}`);
    t = next;
  }
});

test('facilities: used once they are there, every one of them; without them only what every office has', () => {
  const uses = done(office(15), 4);
  for (const kind of ['tea', 'browse', 'garden', 'grill', 'pet', 'read', 'game', 'run', 'lift', 'swing', 'music', 'wander', 'visit', 'coffee', 'water', 'tidy']) {
    assert.ok((uses.get(kind) ?? 0) > 0, `${kind}: ${JSON.stringify([...uses])}`);
  }
  assert.equal(uses.get('nap'), undefined, 'nobody naps at three in the afternoon');
  const bare = done(office(15, { facilities: [] }), 4);
  assert.deepEqual([...bare.keys()].filter(k => !['wander', 'visit', 'coffee', 'water', 'tidy'].includes(k)), []);
  assert.deepEqual([...done(office(15, { facilities: ['facility.tea-room'] }), 4).keys()].filter(k => ['browse', 'pet', 'read', 'game'].includes(k)), []);
});

test('in a wheelchair: whatever is climbed on or lain down in is left to others, all the rest is used', () => {
  const uses = (aid: MemberAid | null) => {
    const found = new Set<string>();
    for (const hour of [9, 13, 16, 23]) for (const habit of HABITS) {
      const input = office(hour, { habit: habit.id });
      for (const kind of done({ ...input, members: input.members.map(m => ({ ...m, aid })) }, 6).keys()) found.add(kind);
    }
    return found;
  };
  const [onFoot, onWheels] = [uses(null), uses('wheelchair-blue')];
  assert.deepEqual([...onFoot].filter(use => !onWheels.has(use)).sort(), ['nap', 'run', 'swing']);
  assert.deepEqual([...onWheels].filter(use => !onFoot.has(use)), []);
  // With a cane neither the treadmill nor the hanging chair, but a rest in the pod.
  for (const aid of ['cane', 'white-cane', 'crutch'] as const) assert.deepEqual([...onFoot].filter(use => !uses(aid).has(use)).sort(), ['run', 'swing'], aid);
  assert.deepEqual([...onFoot].filter(use => !uses('hearing-aid').has(use)), []);
});

test('the hour: lunch and night are for dozing and napping, the day is not; mornings are for a warm cup, evenings for tidying', () => {
  const asleep = (hour: number) => {
    const input = office(hour);
    let n = 0;
    for (let slot = 0; slot < 60; slot++) n += input.members.filter(m => dozes(m, slot, input.dayStart)).length;
    return n;
  };
  assert.equal(asleep(15), 0);
  assert.equal(asleep(11.4), 0);
  assert.ok(asleep(12.5) > 0 && asleep(23) > asleep(12.5));
  assert.ok((done(office(12), 1.2).get('nap') ?? 0) > 5);
  const afternoon = done(office(15), 3);
  assert.ok(share(done(office(8), 1.9), 'coffee', 'tea') > share(afternoon, 'coffee', 'tea'));
  assert.ok(share(done(office(17.5), 0.95), 'tidy') > 2 * share(afternoon, 'tidy'));
  const input = office(12.5);
  for (let t = 0; t < HOUR / 2; t += 5000) {
    const v = routineAt({ ...input, now: t });
    for (const [id, act] of v.acts) if (act === 'doze') assert.ok(!v.spots.has(id) && input.members.find(m => m.id === id)!.spot.pose === 'sit', 'asleep in their own seat');
  }
});

test('a habit shows: each does their own thing much more often than the others do', () => {
  const kinds: Record<HabitId, string[]> = {
    coffee: ['coffee', 'tea'], plants: ['water', 'garden'], chatty: ['visit'], tidy: ['tidy'], owl: [], stretch: ['run', 'lift'], music: ['music'], pets: ['pet'],
  };
  for (const { id } of HABITS) {
    if (kinds[id].length === 0) continue;
    const mine = share(done(office(15, { habit: id }), 6), ...kinds[id]);
    const others = share(done(office(15, { habit: 'owl' }), 6), ...kinds[id]);
    assert.ok(mine > others * 1.4, `${id}: ${mine} against ${others}`);
  }
  // Design 3.4: seven of ten strolls of the coffee lover end at a cup, where there is one to be had.
  const m = { ...office(15).members.find(x => x.activity === 'resting')!, habit: 'coffee' as const };
  let cups = 0;
  for (let slot = 0; slot < 1000; slot++) cups += ['coffee', 'tea'].includes(weightedOrder(errandChoices(m, office(15).plan, slot, -15 * HOUR), m.id, slot)[0].kind) ? 1 : 0;
  assert.ok(cups > 600 && cups < 850, String(cups));
});

test('a cup is fetched, carried back, kept two minutes with a sip now and then, and put away', () => {
  const input = office(15, { habit: 'coffee' });
  let checked = 0;
  for (let slot = 0; slot < 200 && checked < 4; slot++) {
    const a = errandsOf(input, slot).actions.find(x => x.kind === 'tea');
    if (!a) continue;
    checked++;
    const at = (t: number) => routineAt({ ...input, now: t });
    assert.equal(at(a.start + 10).props.get(a.id), undefined, 'empty hands on the way there');
    assert.equal(at(a.arrive + 100).beats.filter(b => b.id === a.id).length, 2, 'reaches for the kettle, then for the cup');
    assert.equal(at(a.leave + 10).props.get(a.id), 'cup');
    let sips = 0;
    let gone = false;
    for (let t = a.end; t < a.end + CUP_MS; t += 1000) {
      const v = at(t);
      gone ||= v.spots.has(a.id);
      if (!gone) assert.equal(v.props.get(a.id), 'cup', `still there after ${(t - a.end) / 1000} s`);
      if (v.acts.get(a.id) === 'sip') sips++;
    }
    if (!gone) assert.ok(sips >= 6 && sips <= 9, `three sips: ${sips} s`);
    assert.notEqual(at(a.end + CUP_MS + 1).props.get(a.id), 'cup');
  }
  assert.equal(checked, 4);
});

test('work: a stretch after 45 minutes (30 with that habit), then once an hour, nothing else ever', () => {
  const input = office(14);
  const worker = { ...input.members.find(m => m.activity === 'working' && m.spot.kind === 'desk')!, workingSince: 0 };
  for (const [habit, after] of [['owl', STRETCH_AFTER_MS], ['stretch', STRETCH_SOONER_MS]] as const) {
    const begins: number[] = [];
    let last = false;
    for (let t = 0; t < 4 * HOUR; t += 500) {
      const v = routineAt({ ...input, now: t, members: [{ ...worker, habit }] });
      assert.equal(v.spots.size + v.props.size, 0);
      const on = v.acts.get(worker.id) === 'stretch';
      if (on && !last) begins.push(t);
      last = on;
    }
    assert.ok(begins[0] >= after && begins[0] < after + 181_000, `${habit}: ${begins[0]}`);
    for (let i = 1; i < begins.length; i++) assert.ok(Math.abs(begins[i] - begins[i - 1] - STRETCH_EVERY_MS) <= 500);
    assert.ok(begins.length >= 3);
    const mid = { ...input, now: begins[0] + STRETCH_MS / 2 };
    for (const m of [{ ...worker, habit, phase: 'reworking' as const }, { ...worker, habit, workingSince: undefined }, { ...worker, habit, activity: 'waitingUser' as const }]) {
      assert.equal(routineAt({ ...mid, members: [m] }).acts.size, 0, 'not while reworking, not when unknown, not while waiting');
    }
  }
});

test('nobody sets out before resting a while in view, and with motion off nothing happens at all', () => {
  const input = office(12.5);
  const since = 10 * IDLE_SLOT_MS;
  const fresh = { ...input, members: input.members.map(m => ({ ...m, restingSince: since })) };
  for (let t = since; t < since + IDLE_WARMUP_MS; t += 1000) assert.equal(routineAt({ ...fresh, now: t }).spots.size, 0);
  assert.ok(Array.from({ length: 600 }, (_, i) => routineAt({ ...fresh, now: since + IDLE_WARMUP_MS + i * 1000 }).spots.size).some(n => n > 0));
  for (let t = 0; t < HOUR / 4; t += 5000) {
    const v = routineAt({ ...input, now: t, enabled: false });
    assert.equal(v.spots.size + v.acts.size + v.props.size + v.beats.length + v.actions.length + v.stays.length, 0);
  }
});

test('the hour of a moment follows from midnight, also before it and days later', () => {
  assert.equal(minutesAt(90 * 60_000, 0), 90);
  assert.equal(minutesAt(-60_000, 0), 1439);
  assert.equal(minutesAt(50 * HOUR, 0), 120);
});

test('a weighted draw: all of them, each once, the heavy ones usually first, nothing without weight', () => {
  const items = [{ k: 'a', weight: 8 }, { k: 'b', weight: 1 }, { k: 'c', weight: 1 }, { k: 'never', weight: 0 }];
  const firsts = Array.from({ length: 500 }, (_, i) => weightedOrder(items, 'seed', i));
  for (const o of firsts) assert.deepEqual(o.map(x => x.k).sort(), ['a', 'b', 'c']);
  const a = firsts.filter(o => o[0].k === 'a').length;
  assert.ok(a > 350 && a < 450, String(a));
});

test('hand-over: with the print corner the paper is fetched first; without it, or with the printer in use, straight on', () => {
  const { plan, members } = office(15, { level: 1, facilities: ['facility.print-corner'] });
  const places = new Map<string, Spot>(members.map(m => [m.id, m.spot]));
  const [a, c] = members.filter(m => m.activity === 'resting');
  const b = members.find(m => m.activity === 'working')!;
  const [e, second] = withStops([{ kind: 'handoff', id: a.id, to: b.id, start: 0 }, { kind: 'handoff', id: c.id, to: b.id, start: 0 }], [], plan) as Array<Extract<Episode, { kind: 'handoff' }>>;
  const printer = facilitySpots(plan.facilities, 'print')[0];
  assert.deepEqual(e.via, printer);
  assert.equal(second.via, undefined);
  assert.equal((withStops([{ kind: 'handoff', id: a.id, to: b.id, start: 0 }], [e], plan)[0] as { via?: Spot }).via, undefined);
  const plain = { kind: 'handoff', id: a.id, to: b.id, start: 0 } as const;
  assert.equal((withStops([plain], [], office(15, { level: 1, facilities: [] }).plan)[0] as { via?: Spot }).via, undefined);

  const at = (t: number) => episodeViews([e], t, places, plan).get(a.id);
  const atPrinter = 1200 + walkMs(a.spot, printer);
  assert.deepEqual([at(0)!.carrying, at(atPrinter - 1)!.carrying, at(atPrinter + PRINT_MS / 2)!.carrying], [false, false, true]);
  assert.deepEqual(at(atPrinter)!.spot, printer);
  const arrive = handoffArrival(e, places)!;
  assert.equal(arrive, atPrinter + PRINT_MS + walkMs(printer, at(arrive)!.spot));
  assert.ok(at(arrive)!.carrying && at(episodeEnd(e, places, plan)) === undefined);
  assert.ok(episodeEnd(e, places, plan) > episodeEnd(plain, places, plan));
  // The wake-ups hit every change.
  let t = 0;
  for (let steps = 0; steps < 40; steps++) {
    const next = nextEpisodeChange([e], t, places, plan);
    if (next === null) break;
    assert.deepEqual(at(next - 1), at(t), `${t}..${next}`);
    t = next;
  }
  assert.equal(at(t), undefined);
});

test('coming in: with a front desk bought somebody stops there after the door, then goes to their place', () => {
  const { plan, members } = office(9, { level: 5, facilities: ['facility.front-desk'] });
  const places = new Map<string, Spot>(members.map(m => [m.id, m.spot]));
  const [e] = withStops([{ kind: 'enter', id: members[0].id, start: 0 }], [], plan);
  const desk = facilitySpots(plan.facilities, 'welcome')[0];
  const at = (t: number) => episodeViews([e], t, places, plan).get(members[0].id)?.spot;
  assert.deepEqual(at(0), doorSpot(plan));
  assert.deepEqual(at(ENTER_DOOR_MS), desk);
  assert.equal(nextEpisodeChange([e], 0, places, plan), ENTER_DOOR_MS);
  assert.equal(episodeEnd(e, places, plan), ENTER_DOOR_MS + walkMs(doorSpot(plan), desk) + WELCOME_MS);
  assert.equal(at(episodeEnd(e, places, plan)), undefined);
});

test('pet corner: only with a pet does anybody bend down to it; without one they look at the sign and nod', () => {
  for (const pets of [true, false]) {
    const input = { ...office(15, { habit: 'pets' }), pets };
    let visits = 0;
    for (let slot = 0; slot < 400; slot++) for (const a of errandsOf(input, slot).actions.filter(x => x.kind === 'pet')) {
      visits++;
      const v = routineAt({ ...input, now: a.arrive });
      const gestures = v.beats.filter(b => b.id === a.id).map(b => b.gesture);
      assert.deepEqual(gestures, pets ? ['pick', 'pick'] : ['nod']);
    }
    assert.ok(visits > 10);
  }
});

test('watering and the grill: the can pours over the flowers, the tongs are in the hand at the fire', () => {
  const input = office(15, { habit: 'plants' });
  const seen = new Map<string, number>();
  for (let slot = 0; slot < 1500; slot++) for (const a of errandsOf(input, slot).actions.filter(x => ['garden', 'water', 'grill'].includes(x.kind))) {
    seen.set(a.kind, (seen.get(a.kind) ?? 0) + 1);
    const prop = (t: number) => routineAt({ ...input, now: t }).props.get(a.id);
    if (a.kind === 'grill') assert.deepEqual([prop(a.start + 10), prop(a.arrive + 400), prop(a.leave - 400), prop(a.leave + 10)], [undefined, 'tongs', 'tongs', undefined]);
    else assert.deepEqual([prop(a.start + 10), prop(a.arrive + 1000), prop(a.arrive + 5000), prop(a.arrive + 5200)], ['can', 'pour', 'pour', 'can']);
  }
  for (const kind of ['garden', 'water', 'grill']) assert.ok((seen.get(kind) ?? 0) > 3, `${kind}: ${seen.get(kind)}`);
});

test('what moves all the time wakes the animations: a new runner, player, listener or rider changes the token, a reader does not', () => {
  const { plan, members } = office(15);
  const at = (use: 'swing' | 'read') => facilitySpots(plan.facilities, use)[0];
  const person = (id: string, act?: RoutineAct, spot: Spot = members[0].spot) => ({ id, act, spot });
  assert.equal(loopsNow([person('a'), person('b', 'read', at('read')), person('c', 'nap')], plan), '');
  for (const act of ['play', 'run', 'lift', 'sway'] as const) assert.equal(loopsNow([person('a'), person('b', act)], plan), `b:${act}`);
  assert.equal(loopsNow([person('a', undefined, { ...at('swing') })], plan), 'a:swing');
  const view = readFileSync(new URL('../../src/office3d/Office3DView.tsx', import.meta.url), 'utf8');
  assert.match(view, /const loops = loopsNow\(scenePeople, layout\.plan\);/);
  assert.match(view, /const activityToken = \[[^;]*\bloops,?\s*\]\.join\('#'\);/, 'and the view puts it into its token');
});
