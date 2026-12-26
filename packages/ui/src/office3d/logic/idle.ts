// Idle moves of resting people (design 2.2): now and then one of them takes a short walk along the
// corridor, drops by a colleague's desk, or fetches a coffee, and comes back to where they sat.
// Pure (no three, no React, no clock, no Math.random); covered by test/office3d/idle.test.ts.
//
// The schedule is cut into 30-second slots. Whether a member does something in a slot, what and where
// to depends only on the member's id and the slot number (a fixed hash), so the same moment always
// gives the same picture. Rules:
// - only resting members (no phase) sitting or standing in the lounge take part; working, reviewing,
//   reworking, failed, waiting and offline members never move for this;
// - each member at most once every 2–4 minutes (a period of 4–8 slots fixed by the id), and then only
//   every other time or so (IDLE_CHANCE);
// - at most MAX_IDLE_WALKERS actions per slot, and every action starts and ends inside its slot, so at
//   most three people are ever walking for it at the same time;
// - routes are walkPath routes (out along the place's way, along the corridor, in along the target's
//   way), so nobody cuts across the desks;
// - nobody starts before resting IDLE_WARMUP_MS in the view; off entirely when the caller says so
//   (reduced motion, hidden view, lowest picture quality).
// With `errands` (logic/routine.ts: the hour, habits and what the company bought) the kinds are weighted instead of
// even, and there are more of them; one errand per slot may take until the next one to come back.
import type { Activity, Phase } from './members.ts';
import { pathLength, walkPath, type Spot, type Vec2 } from './layout.ts';
import { walkDuration } from './motion.ts';
import type { OfficePlan } from './officePlan.ts';

/** Length of one schedule slot. */
export const IDLE_SLOT_MS = 30_000;
/** At most this many idle actions per slot (so at most this many people walk for it at once). */
export const MAX_IDLE_WALKERS = 3;
/** A member rests this long in view before the first idle action. */
export const IDLE_WARMUP_MS = 60_000;
/** Each member acts at most once every this many slots (4–8 slots = 2–4 minutes), fixed by the id. */
export const IDLE_PERIOD_SLOTS = { min: 4, max: 8 } as const;
/** In its slot of the period a member acts with this chance (fixed by id and slot), so it stays occasional. */
export const IDLE_CHANCE = 0.5;
/** An action starts within this much of its slot's start and ends at least `IDLE_END_MARGIN_MS` before the slot ends. */
export const IDLE_START_SPREAD_MS = 4000;
export const IDLE_END_MARGIN_MS = 3000;

export type IdleKind = 'wander' | 'visit' | 'coffee' | 'tea' | 'browse' | 'garden' | 'grill' | 'pet' | 'water' | 'tidy';
/** The kinds every office has. */
export const IDLE_KINDS: readonly IdleKind[] = ['wander', 'visit', 'coffee'];
/** How long a person stays at the target before walking back. */
export const IDLE_DWELL_MS: Record<IdleKind, number> = {
  wander: 3000, visit: 6000, coffee: 8000, tea: 9000, browse: 9000, garden: 6500, grill: 8000, pet: 8000, water: 6500, tidy: 7000,
};

/** What idlePlan needs of a member drawn in the room. */
export interface IdleMember {
  id: string;
  activity: Activity;
  phase?: Phase;
  /** Where the layout puts the member now (their home for the idle action). */
  spot: Spot;
  /** Since when (ms, the caller's clock) the member has been resting in view; absent = not tracked (no warm-up). */
  restingSince?: number;
}

export interface IdleInput {
  /** The caller's time in ms. The plan is for the slot containing it. */
  now: number;
  plan: OfficePlan;
  members: readonly IdleMember[];
  /** False with reduced motion, a hidden view or the lowest picture quality: the plan is empty. */
  enabled: boolean;
  /** Absent: the three kinds of IDLE_KINDS, all alike. */
  errands?: IdleErrands;
}

/** One kind a member may choose. `spots`: where, for the kinds that are not of every office. */
export interface IdleChoice { kind: IdleKind; weight: number; spots?: readonly Spot[] }

/** What logic/routine.ts adds to the schedule of one slot. */
export interface IdleErrands {
  choices: (member: IdleMember) => readonly IdleChoice[];
  /** Members who have something else to do in this slot (asleep, reading in a beanbag). */
  busy: ReadonlySet<string>;
  /** How many may set out in this slot. */
  walkers: number;
  /** Places the three common kinds keep away from. */
  taken: readonly Spot[];
}

export interface IdleAction {
  id: string;
  kind: IdleKind;
  slot: number;
  /** Where the member stands during the dwell. */
  target: Spot;
  /** For a visit: whose desk. */
  visiting?: string;
  /** Route there and back (walkPath). */
  go: Vec2[];
  back: Vec2[];
  /** Times in ms: leaves home, arrives, leaves the target, is back home. */
  start: number;
  arrive: number;
  leave: number;
  end: number;
}

export interface IdlePlan {
  slot: number;
  slotStart: number;
  actions: IdleAction[];
}

/** 32-bit FNV-1a of the parts joined; the only source of "chance" in the schedule. */
export function idleHash(...parts: ReadonlyArray<string | number>): number {
  let h = 0x811c9dc5;
  const s = parts.join('\u0001');
  for (let i = 0; i < s.length; i++) {
    h ^= s.charCodeAt(i);
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  return h >>> 0;
}

export function idleSlot(now: number): number {
  return Math.floor(now / IDLE_SLOT_MS);
}

/** Resting, nothing finer going on, and in the lounge (a resting member who overflowed to a desk stays put). */
export function canIdle(m: Pick<IdleMember, 'activity' | 'phase' | 'spot'>): boolean {
  return m.activity === 'resting' && !m.phase && (m.spot.kind === 'lounge' || m.spot.kind === 'coffee');
}

/** A member one may drop by: working at their desk with no finer phase (not reviewing, reworking or failed). */
export function canBeVisited(m: Pick<IdleMember, 'activity' | 'phase' | 'spot'>): boolean {
  return m.activity === 'working' && !m.phase && m.spot.kind === 'desk';
}

/** The member's period in slots (4–8) and the slot offset within it. */
export function idlePeriod(id: string): { period: number; offset: number } {
  const span = IDLE_PERIOD_SLOTS.max - IDLE_PERIOD_SLOTS.min + 1;
  const period = IDLE_PERIOD_SLOTS.min + (idleHash(id, 'period') % span);
  return { period, offset: idleHash(id, 'offset') % period };
}

/** True in the one slot of each period in which the member may act, and then only by IDLE_CHANCE. */
export function idleDue(id: string, slot: number): boolean {
  const { period, offset } = idlePeriod(id);
  if ((((slot + offset) % period) + period) % period !== 0) return false;
  return idleHash(id, slot, 'chance') % 1000 < IDLE_CHANCE * 1000;
}

/** The choices in the order a member would like them: a weighted draw without putting back, fixed by the seed. */
export function weightedOrder<T extends { weight: number }>(choices: readonly T[], ...seed: ReadonlyArray<string | number>): T[] {
  const left = choices.filter(c => c.weight > 0);
  const out: T[] = [];
  while (left.length > 0) {
    let at = (idleHash(...seed, 'draw', out.length) % 100_000) / 100_000 * left.reduce((sum, c) => sum + c.weight, 0);
    let i = 0;
    while (i < left.length - 1 && at >= left[i].weight) at -= left[i++].weight;
    out.push(...left.splice(i, 1));
  }
  return out;
}

const round = (v: number) => Math.round(v * 1000) / 1000;
const near = (a: Vec2, b: Vec2, d = 0.3) => Math.hypot(a.x - b.x, a.z - b.z) < d;

/** Standing next to a colleague's chair, a little behind and to the right, looking at them. */
export function visitSpot(seat: Spot): Spot {
  const x = round(seat.x + 0.34);
  const z = round(seat.z + 0.16);
  const aisle = seat.way.length > 0 ? seat.way[0].z : round(seat.z + 0.42);
  const corridorX = seat.way.length > 1 ? seat.way[seat.way.length - 1].x : x;
  return {
    x, z, kind: 'desk', pose: 'stand', rotationY: Math.atan2(seat.x - x, seat.z - z),
    way: [{ x, z: aisle }, { x: corridorX, z: aisle }],
  };
}

/** Points to stroll to: along the corridor's long leg and the main aisle, one per grid cell. */
export function wanderSpots(plan: OfficePlan): Spot[] {
  const k = plan.corridor;
  const out: Spot[] = [];
  const step = plan.cell;
  for (let z = k.fromZ + step; z < k.toZ - step / 2; z += step) {
    out.push({ x: k.x, z: round(z), kind: 'waiting', pose: 'stand', rotationY: Math.PI / 2, way: [] });
  }
  for (let x = k.x + step * 2; x <= k.aisleEndX + 1e-6; x += step) {
    out.push({ x: round(x), z: k.aisleZ, kind: 'waiting', pose: 'stand', rotationY: Math.PI, way: [{ x: k.x, z: k.aisleZ }], aisle: true });
  }
  return out;
}

/** Spots of the coffee corner. */
export function coffeeSpots(plan: OfficePlan): Spot[] {
  return plan.lounge.filter(s => s.kind === 'coffee');
}

function timeline(home: Spot, target: Spot, kind: IdleKind, start: number) {
  const go = walkPath({ x: home.x, z: home.z, way: home.way }, target);
  const back = walkPath({ x: target.x, z: target.z, way: target.way }, home);
  const arrive = start + Math.round(walkDuration(pathLength(go)) * 1000);
  const leave = arrive + IDLE_DWELL_MS[kind];
  const end = leave + Math.round(walkDuration(pathLength(back)) * 1000);
  return { go, back, arrive, leave, end };
}

/**
 * The idle actions of the slot containing `now`. Same input, same plan; member order does not matter.
 * Empty when disabled. Actions never overlap their own slot's edges, so a slot's walkers are its own.
 */
export function idlePlan(input: IdleInput): IdlePlan {
  const slot = idleSlot(input.now);
  const slotStart = slot * IDLE_SLOT_MS;
  const result: IdlePlan = { slot, slotStart, actions: [] };
  if (!input.enabled) return result;

  const { errands } = input;
  const seen = new Set<string>();
  const members = input.members.filter(m => (seen.has(m.id) ? false : (seen.add(m.id), true)));
  const homes = members.map(m => m.spot);
  const order = (id: string) => idleHash(id, slot, 'order');
  const candidates = members
    .filter(m => canIdle(m) && !errands?.busy.has(m.id) && idleDue(m.id, slot) && (m.restingSince === undefined || slotStart >= m.restingSince + IDLE_WARMUP_MS))
    .sort((a, b) => order(a.id) - order(b.id) || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
  const hosts = members.filter(canBeVisited).sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
  const coffee = coffeeSpots(input.plan);
  const strolls = wanderSpots(input.plan);
  const usedTargets: Spot[] = [];
  const usedHosts = new Set<string>();
  const free = (s: Spot) => !homes.some(h => near(h, s)) && !usedTargets.some(t => near(t, s));
  const slotEnd = slotStart + IDLE_SLOT_MS - IDLE_END_MARGIN_MS;
  const common = (s: Spot) => free(s) && !errands?.taken.some(t => near(t, s));
  let late = false;

  for (const m of candidates) {
    if (result.actions.length >= (errands?.walkers ?? MAX_IDLE_WALKERS)) break;
    const start = slotStart + (idleHash(m.id, slot, 'start') % IDLE_START_SPREAD_MS);
    const first = idleHash(m.id, slot, 'kind') % IDLE_KINDS.length;
    const kinds: readonly IdleChoice[] = errands
      ? weightedOrder(errands.choices(m), m.id, slot)
      : IDLE_KINDS.map((_, k) => ({ kind: IDLE_KINDS[(first + k) % IDLE_KINDS.length], weight: 1 }));
    for (const { kind, spots } of kinds) {
      let target: Spot | undefined;
      let visiting: string | undefined;
      if (kind === 'coffee') {
        if (m.spot.kind === 'coffee') continue;
        target = coffee.find(common);
      } else if (kind === 'visit') {
        const open = hosts.filter(h => h.id !== m.id && !usedHosts.has(h.id) && common(visitSpot(h.spot)));
        const host = open.length > 0 ? open[idleHash(m.id, slot, 'host') % open.length] : undefined;
        if (host) {
          target = visitSpot(host.spot);
          visiting = host.id;
        }
      } else if (spots) {
        target = spots.find(free);
      } else if (kind === 'wander') {
        const open = strolls.filter(common);
        target = open.length > 0 ? open[idleHash(m.id, slot, 'stroll') % open.length] : undefined;
      }
      if (!target) continue;
      const t = timeline(m.spot, target, kind, start);
      if (t.end > slotEnd) {
        // A long way: stay a little longer and come back in the next slot. One at a time, so few walk at once.
        if (!spots || late || t.arrive + IDLE_DWELL_MS[kind] / 2 > slotEnd) continue;
        const walk = t.end - t.leave;
        t.leave = Math.max(t.leave, slotStart + IDLE_SLOT_MS + (idleHash(m.id, slot, 'back') % IDLE_START_SPREAD_MS));
        t.end = t.leave + walk;
        if (t.end > slotEnd + IDLE_SLOT_MS) continue;
        late = true;
      }
      usedTargets.push(target);
      if (visiting) usedHosts.add(visiting);
      result.actions.push({ id: m.id, kind, slot, target, visiting, start, ...t });
      break;
    }
  }
  return result;
}

/** Where each acting member should be at `now`: the target from start until leave, else home (not listed). */
export function idleTargets(plan: IdlePlan, now: number): Map<string, Spot> {
  const out = new Map<string, Spot>();
  for (const a of plan.actions) if (now >= a.start && now < a.leave) out.set(a.id, a.target);
  return out;
}

/** Ids walking for an idle action at `now` (on the way there or back). */
export function idleWalkers(plan: IdlePlan, now: number): string[] {
  return plan.actions.filter(a => (now >= a.start && now < a.arrive) || (now >= a.leave && now < a.end)).map(a => a.id);
}

/** The next time after `now` at which idleTargets can change: an action's start or leave, or the next slot. */
export function nextIdleChange(plan: IdlePlan, now: number): number {
  let next = plan.slotStart + IDLE_SLOT_MS;
  for (const a of plan.actions) {
    for (const t of [a.start, a.leave]) if (t > now && t < next) next = t;
  }
  return next;
}
