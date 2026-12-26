import assert from 'node:assert/strict';
import test from 'node:test';
import type { Vec2 } from '../../src/office3d/logic/layout.ts';
import type { Activity, Phase } from '../../src/office3d/logic/members.ts';
import { pathLength } from '../../src/office3d/logic/layout.ts';
import { walkDuration } from '../../src/office3d/logic/motion.ts';
import { planOffice, type OfficePlan, type OfficeWorld } from '../../src/office3d/logic/officePlan.ts';
import {
  IDLE_END_MARGIN_MS, IDLE_PERIOD_SLOTS, IDLE_SLOT_MS, IDLE_WARMUP_MS, MAX_IDLE_WALKERS,
  canBeVisited, canIdle, idleDue, idlePlan, idleTargets, idleWalkers, nextIdleChange,
  type IdleInput, type IdleMember,
} from '../../src/office3d/logic/idle.ts';

const PATTERN: readonly Activity[] = [
  'working', 'resting', 'waitingUser', 'working', 'resting', 'waitingColleague',
  'working', 'resting', 'working', 'waitingUser', 'resting', 'working',
  'working', 'waitingColleague', 'resting', 'working', 'offline', 'working', 'resting', 'working',
];
const T0: OfficeWorld = { level: 0 };
const HALL: OfficeWorld = { level: 1 };

interface Row { id: string; activity: Activity; phase?: Phase; isSupervisor?: boolean }

function team(n: number, pattern: readonly Activity[] = PATTERN, phases: Record<number, Phase> = {}): Row[] {
  return Array.from({ length: n }, (_, i) => ({
    id: 'm' + String(i).padStart(2, '0'), activity: pattern[i % pattern.length], phase: phases[i], isSupervisor: i === 0,
  }));
}

function scene(rows: readonly Row[], world: OfficeWorld = T0): { plan: OfficePlan; members: IdleMember[] } {
  const layout = planOffice(world, rows);
  const members = rows.filter(r => layout.spots.has(r.id))
    .map(r => ({ id: r.id, activity: r.activity, phase: r.phase, spot: layout.spots.get(r.id)! }));
  return { plan: layout.plan, members };
}

const input = (s: ReturnType<typeof scene>, now: number, enabled = true): IdleInput => ({ now, plan: s.plan, members: s.members, enabled });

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

const SLOTS = 400;
const slotTime = (slot: number) => slot * IDLE_SLOT_MS + 1;

test('the same moment always gives the same plan, whatever the member order', () => {
  const s = scene(team(20));
  for (let slot = 0; slot < 60; slot++) {
    const a = idlePlan(input(s, slotTime(slot)));
    const b = idlePlan(input(s, slotTime(slot) + 12345));
    const c = idlePlan({ ...input(s, slotTime(slot)), members: shuffled(s.members, slot + 1) });
    assert.deepEqual(b, a, 'any time inside the slot');
    assert.deepEqual(c, a, 'member order');
  }
});

test('the schedule is alive: all three kinds happen in a 20-person office', () => {
  const s = scene(team(20));
  const kinds = new Map<string, number>();
  for (let slot = 0; slot < SLOTS; slot++) {
    for (const a of idlePlan(input(s, slotTime(slot))).actions) kinds.set(a.kind, (kinds.get(a.kind) ?? 0) + 1);
  }
  assert.deepEqual([...kinds.keys()].sort(), ['coffee', 'visit', 'wander']);
});

test('at most three people walk at any moment; every action starts and ends inside its slot', () => {
  for (const world of [T0, HALL]) {
    // All resting: the lounge is full (8) and the rest overflow to desks, the busiest case for the cap.
    for (const rows of [team(20), team(20, ['resting'])]) {
      const s = scene(rows, world);
      for (let slot = 0; slot < SLOTS; slot++) {
        const plan = idlePlan(input(s, slotTime(slot)));
        assert.ok(plan.actions.length <= MAX_IDLE_WALKERS, `slot ${slot}: ${plan.actions.length} actions`);
        const start = slot * IDLE_SLOT_MS;
        for (const a of plan.actions) {
          assert.ok(a.start >= start && a.start < a.arrive && a.arrive < a.leave && a.leave < a.end, JSON.stringify(a));
          assert.ok(a.end <= start + IDLE_SLOT_MS - IDLE_END_MARGIN_MS, `slot ${slot}: ${a.id} ends at ${a.end - start}`);
        }
        for (let t = start; t < start + IDLE_SLOT_MS; t += 250) {
          assert.ok(idleWalkers(plan, t).length <= MAX_IDLE_WALKERS);
        }
      }
    }
  }
});

test('busy members never move: only resting members without a phase, from the lounge', () => {
  const rows = team(20, PATTERN, { 0: 'reviewing', 3: 'reworking', 2: 'failed', 1: 'reworking' });
  const s = scene(rows);
  const byId = new Map(s.members.map(m => [m.id, m]));
  let actions = 0;
  for (let slot = 0; slot < SLOTS; slot++) {
    for (const a of idlePlan(input(s, slotTime(slot))).actions) {
      actions++;
      const m = byId.get(a.id)!;
      assert.equal(m.activity, 'resting', a.id);
      assert.equal(m.phase, undefined, a.id);
      assert.ok(m.spot.kind === 'lounge' || m.spot.kind === 'coffee', a.id + ' sits at ' + m.spot.kind);
      if (a.visiting) assert.ok(canBeVisited(byId.get(a.visiting)!), 'visits ' + a.visiting);
    }
  }
  assert.ok(actions > 0);
  assert.equal(canIdle({ activity: 'resting', phase: 'reworking', spot: s.members[1].spot }), false);
  // Nobody resting: nothing ever moves.
  const busy = scene(team(20, ['working', 'waitingUser', 'waitingColleague', 'offline']));
  for (let slot = 0; slot < SLOTS; slot++) assert.equal(idlePlan(input(busy, slotTime(slot))).actions.length, 0);
});

test('each member acts at most once per period of 2–4 minutes', () => {
  const s = scene(team(20, ['resting', 'working']));
  const last = new Map<string, number>();
  for (let slot = 0; slot < SLOTS; slot++) {
    for (const a of idlePlan(input(s, slotTime(slot))).actions) {
      const prev = last.get(a.id);
      if (prev !== undefined) assert.ok(slot - prev >= IDLE_PERIOD_SLOTS.min, `${a.id}: slots ${prev} and ${slot}`);
      last.set(a.id, slot);
      assert.ok(idleDue(a.id, slot));
    }
  }
  assert.ok(IDLE_PERIOD_SLOTS.min * IDLE_SLOT_MS >= 120_000 && IDLE_PERIOD_SLOTS.max * IDLE_SLOT_MS <= 240_000);
});

/** True when p is strictly inside a piece of furniture (touching an edge is allowed). */
function inFurniture(p: Vec2, plan: OfficePlan, eps = 0.01): string | null {
  for (const o of plan.obstacles) {
    if (p.x > o.minX + eps && p.x < o.maxX - eps && p.z > o.minZ + eps && p.z < o.maxZ - eps) return o.what;
  }
  return null;
}

function walk(path: readonly Vec2[], step = 0.02): Vec2[] {
  const out: Vec2[] = [];
  for (let i = 1; i < path.length; i++) {
    const a = path[i - 1];
    const b = path[i];
    const n = Math.max(1, Math.ceil(Math.hypot(b.x - a.x, b.z - a.z) / step));
    for (let k = 0; k <= n; k++) out.push({ x: a.x + ((b.x - a.x) * k) / n, z: a.z + ((b.z - a.z) * k) / n });
  }
  return out;
}

test('routes keep to the corridor: no point of a walk there or back is inside a desk or other furniture', () => {
  for (const world of [T0, HALL]) {
    for (let n = 1; n <= 20; n++) {
      const s = scene(team(n), world);
      for (let slot = 0; slot < 120; slot++) {
        for (const a of idlePlan(input(s, slotTime(slot))).actions) {
          for (const [name, path] of [['go', a.go], ['back', a.back]] as const) {
            for (const p of walk(path)) {
              const hit = inFurniture(p, s.plan);
              assert.equal(hit, null, `${n} people, slot ${slot}, ${a.id} ${a.kind} ${name} crosses ${hit} at ${p.x.toFixed(2)},${p.z.toFixed(2)}`);
              assert.ok(Math.abs(p.x) < s.plan.halfW && Math.abs(p.z) < s.plan.halfD, 'inside the room');
            }
          }
          // The route ends where it should, and the timeline matches the walking speed Person uses.
          assert.deepEqual(a.go[a.go.length - 1], { x: a.target.x, z: a.target.z });
          const home = s.members.find(m => m.id === a.id)!.spot;
          assert.deepEqual(a.back[a.back.length - 1], { x: home.x, z: home.z });
          assert.equal(a.arrive - a.start, Math.round(walkDuration(pathLength(a.go)) * 1000));
          // Nobody is sent onto someone else's place.
          for (const m of s.members) assert.ok(Math.hypot(m.spot.x - a.target.x, m.spot.z - a.target.z) >= 0.3, `${a.id} onto ${m.id}`);
        }
      }
    }
  }
});

test('the furniture check itself: a straight line from the lounge to the far desks does cross furniture', () => {
  const s = scene(team(20));
  const sofa = s.members.find(m => m.spot.kind === 'lounge')!.spot;
  const far = s.plan.desks[s.plan.desks.length - 1];
  assert.ok(walk([sofa, { x: far.x, z: far.z - 0.6 }]).some(p => inFurniture(p, s.plan) !== null));
});

test('targets of one slot are all different, and a visit goes to a different colleague each', () => {
  const s = scene(team(20, ['resting', 'working', 'working']));
  for (let slot = 0; slot < SLOTS; slot++) {
    const plan = idlePlan(input(s, slotTime(slot)));
    const keys = plan.actions.map(a => `${a.target.x},${a.target.z}`);
    assert.equal(new Set(keys).size, keys.length);
    const hosts = plan.actions.flatMap(a => (a.visiting ? [a.visiting] : []));
    assert.equal(new Set(hosts).size, hosts.length);
    for (const a of plan.actions) assert.notEqual(a.visiting, a.id);
  }
});

test('turned off (reduced motion, hidden view, lowest quality): the plan is empty', () => {
  const s = scene(team(20));
  for (let slot = 0; slot < SLOTS; slot++) {
    const plan = idlePlan(input(s, slotTime(slot), false));
    assert.deepEqual(plan.actions, []);
    assert.equal(idleTargets(plan, slotTime(slot) + 5000).size, 0);
  }
});

test('nobody starts before resting a while in view', () => {
  const s = scene(team(20));
  for (let slot = 10; slot < SLOTS; slot++) {
    const now = slotTime(slot);
    const fresh = s.members.map(m => ({ ...m, restingSince: now - IDLE_WARMUP_MS + IDLE_SLOT_MS }));
    assert.equal(idlePlan({ ...input(s, now), members: fresh }).actions.length, 0);
    const rested = s.members.map(m => ({ ...m, restingSince: slot * IDLE_SLOT_MS - IDLE_WARMUP_MS }));
    assert.deepEqual(idlePlan({ ...input(s, now), members: rested }), idlePlan(input(s, now)));
  }
});

test('targets follow the timeline, and the next change is the next start, leave or slot', () => {
  const s = scene(team(20));
  let checked = 0;
  for (let slot = 0; slot < SLOTS && checked < 20; slot++) {
    const plan = idlePlan(input(s, slotTime(slot)));
    for (const a of plan.actions) {
      checked++;
      assert.equal(idleTargets(plan, a.start - 1).has(a.id), false);
      assert.equal(idleTargets(plan, a.start).get(a.id), a.target);
      assert.equal(idleTargets(plan, a.leave - 1).get(a.id), a.target);
      assert.equal(idleTargets(plan, a.leave).has(a.id), false);
      assert.ok(idleWalkers(plan, a.start).includes(a.id));
      assert.ok(!idleWalkers(plan, a.arrive).includes(a.id), 'standing at the target');
      assert.ok(idleWalkers(plan, a.leave).includes(a.id));
      assert.ok(!idleWalkers(plan, a.end).includes(a.id), 'back home');
    }
    const start = slot * IDLE_SLOT_MS;
    const times = plan.actions.flatMap(a => [a.start, a.leave]).filter(t => t > start).sort((x, y) => x - y);
    assert.equal(nextIdleChange(plan, start), times[0] ?? start + IDLE_SLOT_MS);
  }
  assert.ok(checked >= 20);
});

test('1 to 20 people: the plan never fails, a lone resting member still strolls or fetches coffee', () => {
  for (let n = 0; n <= 20; n++) {
    const s = scene(team(n));
    for (let slot = 0; slot < 40; slot++) idlePlan(input(s, slotTime(slot)));
  }
  const alone = scene(team(1, ['resting']));
  const kinds = new Set<string>();
  for (let slot = 0; slot < SLOTS; slot++) for (const a of idlePlan(input(alone, slotTime(slot))).actions) kinds.add(a.kind);
  assert.ok(kinds.size > 0 && !kinds.has('visit'), [...kinds].join());
  // Duplicate ids count once.
  const s = scene(team(20));
  for (let slot = 0; slot < 60; slot++) {
    const doubled = idlePlan({ ...input(s, slotTime(slot)), members: [...s.members, ...s.members] });
    assert.deepEqual(doubled, idlePlan(input(s, slotTime(slot))));
  }
});

// scripts/verify-desk-browser.py (check_idle_motion) opens the 20-person stand-in team with
// window.__AO_OFFICE3D_IDLE_CLOCK__ = BROWSER_CHECK_CLOCK and expects droid to set off about 4 s later
// and nobody else to be scheduled before. Change both together.
const BROWSER_CHECK_CLOCK = 1797595349383;

test('the browser check clock: the stand-in team has droid stroll about 4 s in, and nothing before', async () => {
  const { demoTeam } = await import('../../src/office3d/logic/demoTeam.ts');
  const { memberZoneOf } = await import('../../src/office3d/logic/members.ts');
  const rows = demoTeam(20);
  const layout = planOffice(null, rows, { zoneOf: memberZoneOf });
  const members = rows.filter(r => layout.spots.has(r.id)).map(r => ({ id: r.id, activity: r.activity, phase: r.phase, spot: layout.spots.get(r.id)! }));
  const before = idlePlan({ now: BROWSER_CHECK_CLOCK, plan: layout.plan, members, enabled: true });
  assert.ok(before.actions.every(a => a.end <= BROWSER_CHECK_CLOCK), 'nothing scheduled in the slot the check opens in');
  const plan = idlePlan({ now: BROWSER_CHECK_CLOCK + 4000, plan: layout.plan, members, enabled: true });
  const droid = plan.actions.find(a => a.id === 'droid');
  assert.ok(droid, JSON.stringify(plan.actions.map(a => a.id)));
  assert.ok(droid.start - BROWSER_CHECK_CLOCK >= 3000 && droid.start - BROWSER_CHECK_CLOCK <= 5000, String(droid.start - BROWSER_CHECK_CLOCK));
  assert.ok(droid.leave - droid.start >= 6000, 'away long enough to be seen moving');
});

test('a long way with a purpose may take until the next slot, but only for one person of each slot', () => {
  const s = scene(team(20, ['resting']), { level: 6, facilities: new Set(['facility.rooftop-garden', 'facility.front-desk']) });
  // Everybody would like the far end of the terrace: there and back is longer than what is left of the slot.
  const far = s.plan.facilities.flatMap(f => f.spots.filter(x => x.use === 'swing' || x.use === 'garden').map(x => x.spot));
  let withOne = 0;
  let wanted = 0;
  for (let slot = 0; slot < SLOTS; slot++) {
    const actions = idlePlan({ ...input(s, slotTime(slot)), errands: { choices: () => [{ kind: 'garden', weight: 1, spots: far }], busy: new Set(), walkers: MAX_IDLE_WALKERS, taken: [] } }).actions;
    const late = actions.filter(a => a.end > (slot + 1) * IDLE_SLOT_MS - IDLE_END_MARGIN_MS);
    assert.ok(late.length <= 1, `slot ${slot}: ${late.map(a => a.id).join()} all come back late`);
    withOne += late.length;
    if (s.members.filter(m => canIdle(m) && idleDue(m.id, slot)).length >= 2) wanted++;
  }
  assert.ok(withOne > 50 && wanted > 50, `${withOne} late ones, ${wanted} slots with two who would like to`);
});
