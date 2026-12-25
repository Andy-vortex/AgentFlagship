// What is under way in a view (logic/routineLog.ts): kept when others get work, never more than three on the move, and
// the very same day as logic/routine.ts alone while nobody's state changes. The time is a number handed in; no clock.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { FACILITY_IDS } from '../../src/office3d/logic/facilities.ts';
import { habitOf } from '../../src/office3d/logic/habits.ts';
import { IDLE_SLOT_MS, MAX_IDLE_WALKERS, idleHash } from '../../src/office3d/logic/idle.ts';
import { deskSeat, pathLength, walkPath, type Spot } from '../../src/office3d/logic/layout.ts';
import { walkDuration } from '../../src/office3d/logic/motion.ts';
import { planOffice, type OfficeLevel } from '../../src/office3d/logic/officePlan.ts';
import { routineAt, type RoutineInput, type RoutineMember, type RoutineView } from '../../src/office3d/logic/routine.ts';
import { ForwardClock, RoutineLog } from '../../src/office3d/logic/routineLog.ts';

const HOUR = 3600_000;

/** Twenty people, all resting (or as `activity` says), in the largest office with everything in it. */
function office(hour: number, { level = 6 as OfficeLevel, facilities = FACILITY_IDS as readonly string[] } = {}): RoutineInput {
  const rows = Array.from({ length: 20 }, (_, i) => ({ id: 'm' + String(i).padStart(2, '0'), activity: 'resting' as const, isSupervisor: i === 0 }));
  const layout = planOffice({ level, facilities: new Set(facilities) }, rows);
  const members: RoutineMember[] = rows.filter(r => layout.spots.has(r.id)).map(r => {
    const desk = layout.desks.find(d => d.memberId === r.id);
    return { id: r.id, activity: r.activity, spot: layout.spots.get(r.id)!, habit: habitOf(r.id), desk: desk && deskSeat(desk, layout.plan) };
  });
  return { now: 0, plan: layout.plan, members, enabled: true, dayStart: -hour * HOUR, pets: true };
}
const seen = (v: RoutineView) => JSON.stringify([
  [...v.spots].map(([id, s]) => [id, s.x, s.z]).sort(), [...v.acts].sort(), [...v.props].sort(), v.beats, v.actions.map(a => a.id).sort(), v.stays.map(s => s.id).sort(), v.next,
]);

interface Trouble { calls: number; most: number; broken: string[]; stays: number; errands: number }

/**
 * `hours` of an office where somebody else gets work every `every` ms or so, for four minutes, stepping `step` ms.
 * Counts who walks from what is drawn (a place that changes is a walk as long as the way), not from what was planned.
 * Whoever is called to work, or comes back from it, walks for that reason and is not counted.
 */
function churn(input: RoutineInput, log: RoutineLog | undefined, every: number, hours: number, step = 500): Trouble {
  const out: Trouble = { calls: 0, most: 0, broken: [], stays: 0, errands: 0 };
  const home = new Map(input.members.map(m => [m.id, m.spot]));
  const busy = new Map<string, number>();
  const since = new Map<string, number>();
  const at = new Map<string, Spot>();
  const until = new Map<string, number>();
  /** What somebody is in the middle of: until when they must be left alone. */
  const under = new Map<string, { what: string; spot: Spot; leave: number }>();
  let nextCall = every;
  for (let t = 0; t < hours * HOUR; t += step) {
    if (t >= nextCall) {
      const free = input.members.filter(m => !busy.has(m.id));
      if (free.length > 8) {
        busy.set(free[idleHash('call', out.calls) % free.length].id, t + 240_000);
        out.calls++;
      }
      nextCall = t + every * (0.5 + (idleHash('pause', out.calls, t) % 1000) / 1000);
    }
    for (const [id, end] of busy) if (end <= t) { busy.delete(id); since.set(id, t); }
    const members = input.members.map(m => ({ ...m, activity: busy.has(m.id) ? 'working' as const : 'resting' as const, restingSince: since.get(m.id) }));
    const v = routineAt({ ...input, now: t, members }, log);
    for (const [id, u] of under) {
      if (busy.has(id) || t >= u.leave) under.delete(id);
      else if (v.spots.get(id) !== u.spot) { out.broken.push(`${id} ${u.what} at ${t}`); under.delete(id); }
    }
    for (const x of [...v.stays.map(s => ({ ...s, what: s.use as string })), ...v.actions.map(a => ({ ...a, what: a.kind as string }))]) {
      if (t < x.start || t >= x.leave || under.has(x.id)) continue;
      under.set(x.id, { what: x.what, spot: v.spots.get(x.id)!, leave: x.leave });
      if (v.stays.some(s => s.id === x.id)) out.stays++; else out.errands++;
    }
    for (const m of input.members) {
      const to = v.spots.get(m.id) ?? home.get(m.id)!;
      const from = at.get(m.id);
      if (busy.has(m.id)) until.delete(m.id);
      else if (from && (from.x !== to.x || from.z !== to.z)) until.set(m.id, t + walkDuration(pathLength(walkPath(from, to))) * 1000);
      at.set(m.id, to);
    }
    out.most = Math.max(out.most, [...until.values()].filter(u => u > t).length);
  }
  return out;
}

test('people get work all the time: at every moment at most three walk, and nobody is called back from the middle of something', () => {
  for (const [every, hours] of [[40_000, 10], [15_000, 3], [180_000, 4]] as const) {
    const got = churn(office(9), new RoutineLog(false), every, hours);
    assert.ok(got.calls > hours * 15 && got.stays > hours * 5 && got.errands > hours * 20, `it is a lively day: ${JSON.stringify({ ...got, broken: 0 })}`);
    assert.deepEqual(got.broken, [], `every ${every} ms`);
    assert.ok(got.most <= MAX_IDLE_WALKERS, `every ${every} ms: ${got.most} walked at once`);
    assert.ok(got.most >= 2);
  }
});

test('nobody\'s state changes: with the log the day is exactly the day without it', () => {
  for (const hour of [9, 12.2, 17.6, 23]) {
    const input = office(hour);
    const log = new RoutineLog(true);
    for (let t = 40 * IDLE_SLOT_MS + 7000, i = 0; i < 400; i++) {
      const plain = routineAt({ ...input, now: t });
      assert.equal(seen(routineAt({ ...input, now: t }, log)), seen(plain), `${hour} + ${t}`);
      t = plain.next;
    }
  }
});

test('asked twice, or once more about a moment ago: the same picture', () => {
  const input = office(15);
  const log = new RoutineLog(true);
  for (let t = 0; t < HOUR; t += 9000) {
    const before = seen(routineAt({ ...input, now: t }, log));
    routineAt({ ...input, now: t + 900 }, log);
    assert.equal(seen(routineAt({ ...input, now: t }, log)), before);
  }
});

test('motion back on, or the page woken up late: whoever should have left long ago stays; only what begins now takes place', () => {
  const input = office(15);
  for (let at = 0; at < 60; at++) {
    const log = new RoutineLog(false);
    const t = 1000 * IDLE_SLOT_MS + at * 17_000;
    assert.equal(routineAt({ ...input, now: t, enabled: false }, log).spots.size, 0);
    const back = routineAt({ ...input, now: t }, log);
    for (const x of [...back.stays, ...back.actions]) assert.ok(x.start >= t - 1000, `${x.id} at ${t}`);
    // Two minutes with no wake-up at all.
    const later = routineAt({ ...input, now: t + 120_000 }, log);
    for (const x of [...later.stays, ...later.actions]) assert.ok(x.start <= t || x.start >= t + 119_000, `${x.id} at ${t}`);
  }
});

test('another room: everything begins anew; a facility bought on the way leaves people where they are', () => {
  const [small, more, large] = [office(15, { level: 4, facilities: ['facility.reading-corner', 'facility.music-corner'] }), office(15, { level: 4 }), office(15)];
  let kept = 0;
  for (let b = 0; b < 40; b++) {
    const t = b * 8 * IDLE_SLOT_MS + 3 * IDLE_SLOT_MS + 20_000;
    const log = new RoutineLog(true);
    const before = routineAt({ ...small, now: t }, log);
    const after = routineAt({ ...more, now: t }, log);
    assert.deepEqual([...after.spots], [...before.spots]);
    kept += after.stays.length;
    const moved = routineAt({ ...large, now: t }, log);
    assert.equal(seen(moved), seen(routineAt({ ...large, now: t })));
  }
  assert.ok(kept > 20);
});

test('whoever gets work leaves at once, and is not sent back to it when the work is over soon', () => {
  const input = office(15);
  let stays = 0;
  for (let b = 0; b < 20; b++) {
    const log = new RoutineLog(true);
    const t = b * 8 * IDLE_SLOT_MS + 3 * IDLE_SLOT_MS;
    const before = routineAt({ ...input, now: t }, log);
    for (const [who, from] of [...before.stays, ...before.actions].filter(x => x.start < t && x.leave > t + 4000).map(x => [x.id, x.start] as const)) {
      const at = (now: number, activity: 'working' | 'resting') => routineAt({
        ...input, now, members: input.members.map(m => (m.id === who ? { ...m, activity, restingSince: activity === 'resting' ? now : undefined } : m)),
      }, log);
      for (const v of [at(t + 1000, 'working'), at(t + 2000, 'resting')]) {
        assert.ok(!v.spots.has(who) && !v.acts.has(who) && !v.props.has(who), `${who} at ${t}, set out at ${from}`);
        assert.ok(![...v.stays, ...v.actions].some(x => x.id === who));
      }
      stays++;
    }
  }
  assert.ok(stays > 20, String(stays));
});

test('the system clock is turned back an hour: people keep getting up, and the hour of the day is the new one', () => {
  const start = new Date(2027, 0, 12, 15).getTime();
  let system = start;
  const clock = new ForwardClock(() => system);
  const log = new RoutineLog(false);
  const { members, ...rest } = office(15);
  const rested = members.map(m => ({ ...m, restingSince: clock.now() }));
  let last = clock.now();
  let quiet = 0;
  let longest = 0;
  const known = new Set<string>();
  for (let s = 0; s < 3 * 3600; s++) {
    system += s === 3600 ? 1000 - HOUR : 1000;
    const now = clock.now();
    assert.ok(now >= last && now - last <= 1000, `one step after the other, at ${s} s`);
    last = now;
    quiet += 1;
    const v = routineAt({ ...rest, now, members: rested, dayStart: clock.dayStart(now) }, log);
    for (const x of [...v.stays, ...v.actions]) {
      const k = `${x.id}@${x.start}`;
      if (now >= x.start && !known.has(k)) { known.add(k); quiet = 0; }
    }
    longest = Math.max(longest, quiet);
  }
  assert.ok(longest < 10 * 60, `nobody got up for ${Math.round(longest / 60)} minutes`);
  // Three hours went by, but the system's clock was turned back one: it is 17:00.
  assert.equal(clock.wall(last), start + 2 * HOUR);
  assert.equal(last - clock.dayStart(last), 17 * HOUR);
  const hook = readFileSync(new URL('../../src/office3d/hooks/useIdleMotion.ts', import.meta.url), 'utf8');
  assert.match(hook, /new ForwardClock\(Date\.now\)/);
  assert.match(hook, /return this\.base === null \? this\.system\.now\(\)/);
  assert.match(hook, /this\.fixedDay \?\? this\.system\.dayStart\(t\)/);
});
