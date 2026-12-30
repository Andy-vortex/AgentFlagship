import assert from 'node:assert/strict';
import test, { type TestContext } from 'node:test';
import { createElement } from 'react';
import { mountScene } from '../fixtures/mountScene.ts';
import { demoTeam } from '../../src/office3d/logic/demoTeam.ts';
import { FACILITY_IDS } from '../../src/office3d/logic/facilities.ts';
import { habitOf, type HabitId } from '../../src/office3d/logic/habits.ts';
import { IDLE_SLOT_MS } from '../../src/office3d/logic/idle.ts';
import { deskSeat, type Spot } from '../../src/office3d/logic/layout.ts';
import { memberZoneOf, type OfficeMember } from '../../src/office3d/logic/members.ts';
import { planOffice, type OfficeLevel } from '../../src/office3d/logic/officePlan.ts';
import { dozes, routineAt, type RoutineMember, type RoutineView } from '../../src/office3d/logic/routine.ts';
import { RoutineLog } from '../../src/office3d/logic/routineLog.ts';
import type { ScenePerson } from '../../src/office3d/scene/OfficeCanvas';

const { routineKey, useIdleMotion } = await import('../../src/office3d/hooks/useIdleMotion.ts');

const T0 = 1_790_000_000_000 - (1_790_000_000_000 % IDLE_SLOT_MS);
const undo = new WeakMap<TestContext, Array<() => unknown>>();
function after(t: TestContext, step: () => unknown): void {
  const steps = undo.get(t);
  if (steps) return void steps.push(step);
  const all = [step];
  undo.set(t, all);
  t.after(async () => { for (const s of all.reverse()) await s(); });
}

function pageAt(t: TestContext, now: number, clockMinutes?: number): void {
  t.mock.timers.enable({ apis: ['Date', 'setTimeout'], now });
  const g = globalThis as unknown as { window?: Record<string, unknown> };
  const prevWin = g.window;
  const noop = () => {};
  const win: Record<string, unknown> = {
    setTimeout: globalThis.setTimeout.bind(globalThis),
    clearTimeout: globalThis.clearTimeout.bind(globalThis),
    addEventListener: noop,
    removeEventListener: noop,
  };
  if (clockMinutes !== undefined) win.__AO_OFFICE3D_CLOCK__ = clockMinutes;
  g.window = win;
  after(t, () => {
    if (prevWin === undefined) delete g.window;
    else g.window = prevWin;
  });
}

function teamFixture(level: OfficeLevel = 0, facilities: readonly string[] = []) {
  const members: OfficeMember[] = demoTeam(12);
  const layout = planOffice({ level, facilities: new Set(facilities) }, members, { zoneOf: memberZoneOf });
  const people: ScenePerson[] = members
    .filter(m => layout.spots.has(m.id))
    .map(m => ({
      id: m.id,
      model: 'character-a',
      spot: layout.spots.get(m.id)!,
      working: m.activity === 'working',
      seatFixed: false,
    }));
  const habits = new Map<string, HabitId>(members.map(m => [m.id, habitOf(m.id)]));
  const desks = new Map<string, Spot>();
  for (const d of layout.desks) {
    if (d.memberId) desks.set(d.memberId, deskSeat(d, layout.plan));
  }
  const aids = new Map();
  return { members, layout, people, habits, desks, aids };
}

test('routineKey notices a change in spot facing or pose even when position, acts and props are unchanged', () => {
  const spotA: Spot = { x: 1.5, z: 2.25, kind: 'waiting', pose: 'stand', rotationY: 0.4, way: [] };
  const spotB: Spot = { ...spotA, rotationY: -1.2 };
  const spotC: Spot = { ...spotA, pose: 'sit' };
  const empty = { acts: new Map(), props: new Map(), beats: [], actions: [], stays: [], next: 30_000 };
  const viewA: RoutineView = { ...empty, spots: new Map([['claude', spotA]]) };
  const viewB: RoutineView = { ...empty, spots: new Map([['claude', spotB]]) };
  const viewC: RoutineView = { ...empty, spots: new Map([['claude', spotC]]) };
  assert.notEqual(routineKey(viewA), routineKey(viewB), 'spot rotationY changed with same x,z');
  assert.notEqual(routineKey(viewA), routineKey(viewC), 'spot pose changed with same x,z');
  // Non-visual scheduling fields (next, beats, actions, stays) do not affect routineKey.
  const viewD: RoutineView = {
    ...viewA,
    next: 60_000,
    beats: [{ id: 'claude', at: 5000, gesture: 'reach' }],
    actions: [{ id: 'claude', kind: 'coffee', slot: 1, target: spotA, go: [], back: [], start: 1000, arrive: 2000, leave: 8000, end: 9000 }],
    stays: [{ id: 'claude', use: 'read', target: spotA, start: 1000, arrive: 2000, leave: 8000, end: 9000 }],
  };
  assert.equal(routineKey(viewA), routineKey(viewD), 'next, beats, actions and stays are excluded from routineKey');
});

test('after unchanged slots, recomputing on a people change uses the last checked time and does not re-render again 0ms later', async t => {
  const { members, layout, people, habits, desks, aids } = teamFixture(0, []);
  const peopleA: ScenePerson[] = [];
  const peopleB: ScenePerson[] = people;
  // Night (23:00 = 1380 min): resting members in the lounge doze in 10-slot blocks, independent of warm-up.
  const NIGHT_MIN = 23 * 60;
  const baseSlot = Math.floor(T0 / IDLE_SLOT_MS);
  const t0Base = baseSlot * IDLE_SLOT_MS + 1000;
  const dayStart = t0Base - NIGHT_MIN * 60_000;
  const dozeKey = (slot: number) => peopleB
    .filter(p => {
      const m = members.find(x => x.id === p.id)!;
      return dozes({ id: p.id, activity: m.activity, phase: m.phase, spot: p.spot }, slot, dayStart);
    })
    .map(p => p.id)
    .join(',');

  let s0 = -1;
  let s1 = -1;
  for (let s = baseSlot; s < baseSlot + 200; s += 10) {
    if (dozeKey(s) !== dozeKey(s + 10)) {
      s0 = s;
      s1 = s + 10;
      break;
    }
  }
  assert.ok(s0 > 0 && s1 > s0, 'found two 10-slot blocks with different night doze schedules');

  const startMs = s0 * IDLE_SLOT_MS + 1000;
  // Set __AO_OFFICE3D_CLOCK__ so dayStart is pinned to startMs - NIGHT_MIN * 60_000.
  pageAt(t, startMs, NIGHT_MIN);
  let renders = 0;
  let lastPeople: readonly ScenePerson[] = [];
  const Probe = ({ who }: { who: readonly ScenePerson[] }) => {
    renders++;
    const motion = useIdleMotion(who, members, layout.plan, { enabled: true, habits, desks, pets: true, aids });
    lastPeople = motion.people;
    return createElement('group', { name: motion.people.map(p => `${p.id}:${p.act ?? ''}`).join('|') });
  };

  const mounted = await mountScene(createElement(Probe, { who: peopleA }));
  after(t, () => mounted.unmount());
  await mounted.drawIfAsked();
  const beforeRenders = renders;

  const { act } = await import('@react-three/fiber');
  await act(async () => { t.mock.timers.tick((s1 - s0) * IDLE_SLOT_MS); });
  assert.equal(renders, beforeRenders, 'no re-render during unchanged slots');

  await mounted.render(createElement(Probe, { who: peopleB }));
  const shownDozers = lastPeople.filter(p => p.act === 'doze').map(p => p.id).join(',');
  assert.equal(shownDozers, dozeKey(s1), 'recomputed schedule matches current slot immediately');
  await mounted.drawIfAsked();
  const rendersAfterChange = renders;

  await act(async () => { t.mock.timers.tick(200); });
  assert.equal(renders, rendersAfterChange, 'no extra re-render 0ms after people change');
  assert.equal(await mounted.drawIfAsked(), false, 'no extra picture asked 0ms after people change');
});

test('across 600 slots (TEAM=12), useIdleMotion re-renders exactly once per real schedule change', async t => {
  const { members, layout, people, habits, desks, aids } = teamFixture(6, FACILITY_IDS);
  const startMs = T0 + 1000;
  const NOON_MIN = 12 * 60;
  const dayStart = startMs - NOON_MIN * 60_000;
  pageAt(t, startMs, NOON_MIN);

  // Reference simulation using the exact same RoutineLog and 5ms wake-up offset as useIdleMotion.
  const refMembers: RoutineMember[] = people.map(p => {
    const m = members.find(x => x.id === p.id)!;
    return {
      id: p.id,
      activity: m.activity,
      phase: m.phase,
      spot: p.spot,
      restingSince: m.activity === 'resting' && !m.phase ? startMs : undefined,
      workingSince: m.activity === 'working' ? startMs : undefined,
      habit: habits.get(p.id) ?? 'chatty',
      desk: desks.get(p.id),
      aid: aids.get(p.id),
    };
  });
  const refLog = new RoutineLog(false);
  const refViewAt = (at: number) => routineAt({ now: at, plan: layout.plan, members: refMembers, enabled: true, dayStart, pets: true }, refLog);
  const endMs = startMs + 600 * IDLE_SLOT_MS;
  let curT = startMs;
  let curView = refViewAt(curT);
  let curKey = routineKey(curView);
  let expectedChanges = 0;
  const steps: number[] = [];
  while (true) {
    const nextT = curView.next + 5;
    if (nextT > endMs) break;
    steps.push(nextT);
    curT = nextT;
    curView = refViewAt(curT);
    const nextKey = routineKey(curView);
    if (nextKey !== curKey) {
      expectedChanges++;
      curKey = nextKey;
    }
  }
  assert.ok(expectedChanges > 0, `expected > 0 schedule changes over 600 slots, got ${expectedChanges}`);

  let renders = 0;
  const Probe = () => {
    renders++;
    const motion = useIdleMotion(people, members, layout.plan, { enabled: true, habits, desks, pets: true, aids });
    return createElement('group', { name: motion.people.map(p => `${p.id}:${p.act ?? ''}`).join('|') });
  };
  const mounted = await mountScene(createElement(Probe));
  after(t, () => mounted.unmount());
  const initialRenders = renders;

  const { act } = await import('@react-three/fiber');
  // Flush the initial 0ms check scheduled on mount.
  await act(async () => { t.mock.timers.tick(0); });
  let clockNow = startMs;
  for (const nextT of steps) {
    const delta = nextT - clockNow;
    clockNow = nextT;
    await act(async () => { t.mock.timers.tick(delta); });
    // Flush the 0ms check scheduled after any re-render so the next timer is armed.
    await act(async () => { t.mock.timers.tick(0); });
  }
  if (endMs > clockNow) {
    await act(async () => { t.mock.timers.tick(endMs - clockNow); });
  }
  assert.equal(renders - initialRenders, expectedChanges, `hook re-renders (${renders - initialRenders}) must equal real schedule changes (${expectedChanges})`);
});
