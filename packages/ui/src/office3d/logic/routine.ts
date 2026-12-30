// The day of the office (block U8, design ext-world-complete.md 3.1 P12–P15 and 3.4) and what resting people do with
// the facilities the company bought (block U10). Pure (no three, no React, no clock, no Math.random): the same time,
// members, habits and facilities always give the same picture. Covered by test/office3d/routine.test.ts.
//
// On top of the short walks of logic/idle.ts (its slots of 30 seconds, its rules):
// - errands: tea, a book off the shelf, watering, a look at the cat's bowls, tidying the own desk. Weighed by the
//   member's habit and the hour, and offered only where the thing stands;
// - stays of about two and a half minutes: a nap, a book in the beanbag, a game, the treadmill, the swing. A block of
//   eight slots has three of them; the i-th sets out in slot i and comes back in slot 5 + i, so at most one stay
//   walks in any slot and, with the errands, never more than MAX_IDLE_WALKERS people altogether;
// - in place: dozing on the sofa at lunch and at night, sipping what they brought back;
// - the only thing for people at work: a stretch after 45 minutes at the desk in this view, at most once an hour.
// Nobody who works, reviews, waits or failed is ever sent anywhere, and nothing here says anything: no bubble, no
// progress, no "nearly done", and a night with work going on is not called overtime.
import type { MemberAid } from '@agent-office/shared';
import { footingOf, howTo } from './aids.ts';
import type { FacilityUse } from './facilities.ts';
import { facilitySpots } from './facilities.ts';
import type { HabitId } from './habits.ts';
import {
  IDLE_SLOT_MS, IDLE_START_SPREAD_MS, IDLE_WARMUP_MS, MAX_IDLE_WALKERS, canIdle, idleDue, idleHash, idlePlan, idleSlot, visitSpot, weightedOrder,
  type IdleAction, type IdleChoice, type IdleInput, type IdleKind, type IdleMember, type IdlePlan,
} from './idle.ts';
import { pathLength, walkPath, type Spot, type Vec2 } from './layout.ts';
import { phaseAt } from './lighting.ts';
import { walkDuration } from './motion.ts';
import type { RoutineLog } from './routineLog.ts';

/** What the body does while standing or sitting somewhere (played by scene/personMotion.ts). */
export type RoutineAct = 'stretch' | 'doze' | 'nap' | 'sip' | 'read' | 'play' | 'run' | 'lift' | 'sway' | 'water';
/** Acts that move all the time while they last. */
export const LOOPING_ACTS: ReadonlySet<RoutineAct> = new Set<RoutineAct>(['play', 'run', 'lift', 'sway']);
/** Really asleep: the Zz over the name tag goes with these and with nothing else (logic/bubbles.ts persistentMoods). */
export const SLEEPING_ACTS: ReadonlySet<RoutineAct> = new Set<RoutineAct>(['doze', 'nap']);
/**
 * What moves all the time in the room now, as part of the view's activity token: when somebody begins to run, play or
 * swing, the loops of a quiet office run a little faster for a while (logic/framePace.ts).
 */
export function loopsNow(people: ReadonlyArray<{ id: string; spot: Vec2; act?: RoutineAct }>, plan: Pick<IdleInput['plan'], 'facilities'>): string {
  const swing = facilitySpots(plan.facilities, 'swing');
  return people.flatMap(p => {
    if (p.act && LOOPING_ACTS.has(p.act)) return [`${p.id}:${p.act}`];
    return swing.some(s => s.x === p.spot.x && s.z === p.spot.z) ? [`${p.id}:swing`] : [];
  }).join();
}
/** What somebody has in the hand for it (scene/RoutineProps.tsx). */
export type RoutineProp = 'cup' | 'book' | 'can' | 'pour' | 'dumbbell' | 'pad' | 'tongs';
/** A single gesture: reach out, bend down to something, nod at it. */
export type RoutineGesture = 'reach' | 'pick' | 'nod';
/** What somebody stays at for a while. */
export type StayUse = Extract<FacilityUse, 'nap' | 'read' | 'game' | 'run' | 'lift' | 'swing' | 'music'>;

export const LUNCH_REST = { from: 12 * 60, to: 13 * 60 + 30 } as const;
export const MORNING = { from: 8 * 60, to: 10 * 60 } as const;
/** Before going home: more people put their desk in order. */
export const PACK_UP = { from: 17 * 60 + 30, to: 18 * 60 + 30 } as const;

/** A block of stays, how many it has, how often one takes place, and the slot in which the first comes back. */
export const STAY_BLOCK = 8;
export const STAYS_PER_BLOCK = 3;
export const STAY_CHANCE = 0.8;
export const STAY_BACK = 5;
/** What was fetched stays in the hand this long after coming back, with a sip now and then. */
export const CUP_MS = 120_000;
/** So far back an errand may still show: two slots of its own, then CUP_MS. */
export const LOOK_BACK_SLOTS = 2 + Math.ceil(CUP_MS / IDLE_SLOT_MS);
export const SIP_MS = 2600;
const SIPS_AT = [7000, 46_000, 88_000] as const;
/** Continuous work before a stretch, for everybody and for somebody who likes stretching; then once an hour. */
export const STRETCH_AFTER_MS = 45 * 60_000;
export const STRETCH_SOONER_MS = 30 * 60_000;
export const STRETCH_EVERY_MS = 60 * 60_000;
export const STRETCH_MS = 3600;

const STAY_ACT: Readonly<Record<StayUse, RoutineAct | null>> = { nap: 'nap', read: 'read', game: 'play', run: 'run', lift: 'lift', swing: null, music: 'sway' };
const STAY_PROP: Readonly<Partial<Record<StayUse, RoutineProp>>> = { read: 'book', game: 'pad', lift: 'dumbbell' };
const STAY_WEIGHT: Readonly<Record<StayUse, number>> = { nap: 0, read: 3, game: 3, run: 2, lift: 2, swing: 2, music: 2 };
const STAY_USES = Object.keys(STAY_WEIGHT) as StayUse[];

/** How much each habit cares: the factor on the weights of errands and stays. */
const LIKES: Readonly<Record<HabitId, Partial<Record<IdleKind | StayUse, number>>>> = {
  coffee: { coffee: 6, tea: 6 },
  plants: { water: 8, garden: 5 },
  chatty: { visit: 2.5 },
  tidy: { tidy: 8 },
  owl: {},
  stretch: { run: 3, lift: 3 },
  music: { music: 4 },
  pets: { pet: 7 },
};

export interface RoutineMember extends IdleMember {
  habit: HabitId;
  /** Their own desk, for tidying it. */
  desk?: Spot;
  /** Since when they have been working without a break in this view; absent: not known, no stretch. */
  workingSince?: number;
  /** The aid they use: a stay it does not go with is not offered (logic/aids.ts MOVES). */
  aid?: MemberAid | null;
}

export interface RoutineInput extends Omit<IdleInput, 'members' | 'errands'> {
  members: readonly RoutineMember[];
  /** The caller's time of the last local midnight (ms), so the hour of any moment follows from the moment. */
  dayStart: number;
  /** A pet is out in the office (hooks/usePetsOut.ts). Without one nobody bends down to the empty nest: they look at its sign. */
  pets: boolean;
}

export interface RoutineStay { id: string; use: StayUse; target: Spot; start: number; arrive: number; leave: number; end: number }

/** Minutes since local midnight at `t`. */
export function minutesAt(t: number, dayStart: number): number {
  const m = ((t - dayStart) / 60_000) % 1440;
  return m < 0 ? m + 1440 : m;
}

const within = (m: number, w: { from: number; to: number }) => m >= w.from && m < w.to;

/** Asleep-ish in their seat for this stretch of five minutes: many at lunch, more at night, never by day. */
export function dozes(m: Pick<IdleMember, 'id' | 'activity' | 'phase' | 'spot'>, slot: number, dayStart: number): boolean {
  if (!canIdle(m) || m.spot.pose !== 'sit') return false;
  const block = Math.floor(slot / 10);
  const minutes = minutesAt(block * 10 * IDLE_SLOT_MS, dayStart);
  const share = within(minutes, LUNCH_REST) ? 45 : phaseAt(minutes) === 'night' ? 70 : 0;
  return idleHash(m.id, block, 'doze') % 100 < share;
}

const liked = (m: RoutineMember, what: IdleKind | StayUse) => LIKES[m.habit][what] ?? 1;

/** Single places are used in every other slot, pairs in turns: whoever comes back late never meets the next one there. */
function inTurn(spots: readonly Spot[], slot: number): Spot[] {
  return spots.filter((_, i) => i % 2 === ((slot % 2) + 2) % 2);
}

/** Beside the plant at the head of the corridor. */
export function plantSpot(plan: IdleInput['plan']): Spot | null {
  const k = plan.corridor;
  const plant = plan.plants[1];
  if (!plant) return null;
  return { x: k.x, z: k.fromZ, kind: 'waiting', pose: 'stand', rotationY: Math.atan2(plant.x - k.x, plant.z - k.fromZ), way: [] };
}

/** What a member may do on their feet in this slot, by habit, hour and what stands in the room. */
export function errandChoices(m: RoutineMember, plan: IdleInput['plan'], slot: number, dayStart: number): IdleChoice[] {
  const minutes = minutesAt(slot * IDLE_SLOT_MS, dayStart);
  const morning = within(minutes, MORNING) ? 2 : 1;
  const quiet = phaseAt(minutes) === 'night' ? 0.3 : 1;
  const at = (use: FacilityUse) => inTurn(facilitySpots(plan.facilities, use), slot);
  const plant = plantSpot(plan);
  const own = m.desk ? { ...visitSpot(m.desk), rotationY: m.desk.rotationY } : null;
  const all: IdleChoice[] = [
    { kind: 'wander', weight: 3 * quiet },
    { kind: 'visit', weight: 2 * quiet },
    { kind: 'coffee', weight: 2 * morning },
    { kind: 'tea', weight: 3 * morning, spots: at('tea') },
    { kind: 'browse', weight: 2, spots: at('browse') },
    { kind: 'garden', weight: 2 * quiet, spots: at('garden') },
    { kind: 'grill', weight: quiet, spots: at('grill') },
    { kind: 'pet', weight: 2, spots: at('pet') },
    { kind: 'water', weight: 0.8, spots: plant ? inTurn([plant], slot) : [] },
    { kind: 'tidy', weight: within(minutes, PACK_UP) ? 8 : 0.8, spots: own ? [own] : [] },
  ];
  return all.filter(c => !c.spots || c.spots.length > 0).map(c => ({ ...c, weight: c.weight * liked(m, c.kind) }));
}

const walkMs = (from: Spot, to: Spot) => Math.round(walkDuration(pathLength(walkPath({ x: from.x, z: from.z, way: from.way }, to))) * 1000);
const byId = (a: { id: string }, b: { id: string }) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);

/** Whether somebody with this aid can be at something they do in this pose (logic/aids.ts MOVES). */
export function goesWith(aid: MemberAid | null | undefined, use: StayUse, pose: Spot['pose'] | undefined): boolean {
  return howTo(use, footingOf(aid, pose === 'sit')) !== 'not';
}

/** The stays of the block that contains `slot`, the i-th at index i of the block (missing ones left out). */
export function staysOf(input: RoutineInput, slot: number): Array<RoutineStay & { lane: number }> {
  if (!input.enabled || input.plan.facilities.length === 0) return [];
  const block = Math.floor(slot / STAY_BLOCK);
  const first = block * STAY_BLOCK;
  const blockStart = first * IDLE_SLOT_MS;
  const minutes = minutesAt(blockStart, input.dayStart);
  const nap = within(minutes, LUNCH_REST) ? 14 : phaseAt(minutes) === 'night' ? 6 : 0;
  const night = phaseAt(minutes) === 'night';
  // Whoever may still be on the way back from an errand of the slot before is left out.
  const able = [...input.members].filter(m => canIdle(m) && !idleDue(m.id, first - 1)
    && (m.restingSince === undefined || blockStart >= m.restingSince + IDLE_WARMUP_MS)).sort(byId);
  const out: Array<RoutineStay & { lane: number }> = [];
  const usedSpots = new Set<Spot>();
  for (let lane = 0; lane < STAYS_PER_BLOCK; lane++) {
    if (idleHash('stay', block, lane) % 1000 >= STAY_CHANCE * 1000) continue;
    // Drawn per lane; that nobody is drawn anew later is up to logic/routineLog.ts.
    const who = able.filter(m => !out.some(s => s.id === m.id))
      .sort((a, b) => idleHash(a.id, block, lane) - idleHash(b.id, block, lane) || byId(a, b))[0];
    if (!who) continue;
    const uses = weightedOrder(STAY_USES.filter(use => goesWith(who.aid, use, facilitySpots(input.plan.facilities, use)[0]?.pose)).map(use => ({
      use, weight: (use === 'nap' ? nap : night && use !== 'read' ? 0 : STAY_WEIGHT[use]) * liked(who, use),
    })), who.id, block, 'stay');
    for (const { use } of uses) {
      const target = facilitySpots(input.plan.facilities, use).find(s => !usedSpots.has(s));
      if (!target) continue;
      const start = blockStart + lane * IDLE_SLOT_MS + (idleHash(who.id, block, 'start') % IDLE_START_SPREAD_MS);
      const leave = blockStart + (STAY_BACK + lane) * IDLE_SLOT_MS + (idleHash(who.id, block, 'leave') % IDLE_START_SPREAD_MS);
      const walk = walkMs(who.spot, target);
      if (walk + IDLE_START_SPREAD_MS > IDLE_SLOT_MS) continue;
      usedSpots.add(target);
      out.push({ id: who.id, use, target, lane, start, arrive: start + walk, leave, end: leave + walkMs(target, who.spot) });
      break;
    }
  }
  return out;
}

/** Everybody who sets out for something short in this slot (idlePlan with the routine's choices), next to the block's `stays`. */
export function errandsOf(input: RoutineInput, slot: number, stays: ReadonlyArray<RoutineStay & { lane: number }> = staysOf(input, slot)): IdlePlan {
  const members = new Map(input.members.map(m => [m.id, m]));
  const at = ((slot % STAY_BLOCK) + STAY_BLOCK) % STAY_BLOCK;
  const stayWalks = stays.some(s => s.lane === at || s.lane + STAY_BACK === at) ? 1 : 0;
  return idlePlan({
    now: slot * IDLE_SLOT_MS, plan: input.plan, members: input.members, enabled: input.enabled,
    errands: {
      choices: m => errandChoices(members.get(m.id)!, input.plan, slot, input.dayStart),
      busy: new Set([...stays.map(s => s.id), ...input.members.filter(m => dozes(m, slot, input.dayStart)).map(m => m.id)]),
      // One of the slot before may still be coming back.
      walkers: MAX_IDLE_WALKERS - 1 - stayWalks,
      taken: input.plan.facilities.flatMap(f => f.spots.map(s => s.spot)),
    },
  });
}

/** Something that lasts: from, until, and what is seen meanwhile. */
interface Span { id: string; from: number; to: number; spot?: Spot; act?: RoutineAct; prop?: RoutineProp }
export interface RoutineBeat { id: string; at: number; gesture: RoutineGesture }

/** The order of small things in one errand: first reach, then wait, then take. */
function errandDetail(a: IdleAction, pets: boolean): { spans: Span[]; beats: RoutineBeat[] } {
  const spans: Span[] = [];
  const beat = (after: number, gesture: RoutineGesture): RoutineBeat => ({ id: a.id, at: a.arrive + after, gesture });
  switch (a.kind) {
    case 'coffee':
    case 'tea':
      spans.push({ id: a.id, from: a.arrive + 6000, to: a.end + CUP_MS, prop: 'cup' });
      for (const at of SIPS_AT) {
        const from = a.end + at + (idleHash(a.id, a.slot, at) % 5000);
        spans.push({ id: a.id, from, to: from + SIP_MS, act: 'sip' });
      }
      return { spans, beats: a.kind === 'tea' ? [beat(700, 'reach'), beat(3900, 'reach')] : [beat(2200, 'reach')] };
    case 'browse':
      spans.push({ id: a.id, from: a.arrive + 1500, to: a.leave - 1500, act: 'read', prop: 'book' });
      return { spans, beats: [beat(600, 'reach'), { id: a.id, at: a.leave - 1400, gesture: 'reach' }] };
    case 'garden':
    case 'water':
      spans.push({ id: a.id, from: a.start, to: a.end, prop: 'can' }, { id: a.id, from: a.arrive + 900, to: a.arrive + 5100, act: 'water', prop: 'pour' });
      return { spans, beats: [] };
    case 'pet': return { spans, beats: pets ? [beat(900, 'pick'), beat(4600, 'pick')] : [beat(1800, 'nod')] };
    case 'tidy': return { spans, beats: [beat(700, 'pick'), beat(3600, 'pick')] };
    case 'grill':
      spans.push({ id: a.id, from: a.arrive + 300, to: a.leave - 300, prop: 'tongs' });
      return { spans, beats: [] };
    default: return { spans, beats: [] };
  }
}

/** The stretches of somebody at work that end after `now`: the last one begun and the next. */
function stretches(m: RoutineMember, now: number): Span[] {
  if (m.workingSince === undefined || m.activity !== 'working' || m.phase || m.spot.kind !== 'desk' || m.spot.pose !== 'sit') return [];
  // Not everybody at the same second.
  const first = m.workingSince + (m.habit === 'stretch' ? STRETCH_SOONER_MS : STRETCH_AFTER_MS) + (idleHash(m.id, 'stretch') % 180_000);
  const n = Math.max(0, Math.floor((now - first) / STRETCH_EVERY_MS));
  return [n, n + 1].map(k => first + k * STRETCH_EVERY_MS).map(from => ({ id: m.id, from, to: from + STRETCH_MS, act: 'stretch' as const }));
}

export interface RoutineView {
  /** Where somebody is instead of at home. */
  spots: Map<string, Spot>;
  acts: Map<string, RoutineAct>;
  props: Map<string, RoutineProp>;
  /** Single gestures still to come before `next`, in order. */
  beats: RoutineBeat[];
  /** The walks of this slot and those still coming back from the one before (whom somebody visits, for the looks). */
  actions: IdleAction[];
  stays: RoutineStay[];
  /** When the picture may change next. */
  next: number;
}

/** The picture at `input.now`. With a `log` (logic/routineLog.ts) what is under way stays as it was drawn, whatever the others do. */
export function routineAt(input: RoutineInput, log?: RoutineLog): RoutineView {
  const { now } = input;
  const slot = idleSlot(now);
  const view: RoutineView = { spots: new Map(), acts: new Map(), props: new Map(), beats: [], actions: [], stays: [], next: (slot + 1) * IDLE_SLOT_MS };
  log?.update(input);
  if (!input.enabled) return view;

  const spans: Span[] = [];
  const beats: RoutineBeat[] = [];
  const stays = log ? log.staysAt(slot) : staysOf(input, slot);
  // Back as far as a cup may still be in somebody's hand.
  for (let s = slot - LOOK_BACK_SLOTS; s <= slot; s++) {
    for (const a of log ? log.errandsAt(s) : errandsOf(input, s).actions) {
      if (a.end + CUP_MS <= now) continue;
      const detail = errandDetail(a, input.pets);
      spans.push(...detail.spans);
      beats.push(...detail.beats);
      if (a.end > now) {
        view.actions.push(a);
        spans.push({ id: a.id, from: a.start, to: a.leave, spot: a.target });
      }
    }
  }
  for (const s of stays) {
    view.stays.push(s);
    spans.push({ id: s.id, from: s.start, to: s.leave, spot: s.target });
    spans.push({ id: s.id, from: s.arrive, to: s.leave, act: STAY_ACT[s.use] ?? undefined, prop: STAY_PROP[s.use] });
  }
  for (const m of input.members) spans.push(...stretches(m, now));

  // Whatever began last wins. Setting out puts the cup away, and comes before what is taken along (the watering can).
  for (const s of spans.sort((a, b) => a.from - b.from || Number(!a.spot) - Number(!b.spot) || byId(a, b))) {
    if (now >= s.from && now < s.to) {
      if (s.spot) {
        view.spots.set(s.id, s.spot);
        view.props.delete(s.id);
      }
      if (s.act) view.acts.set(s.id, s.act);
      if (s.prop) view.props.set(s.id, s.prop);
    }
    for (const t of [s.from, s.to]) if (t > now && t < view.next) view.next = t;
  }
  // Back in their seat, somebody may nod off again.
  for (const s of [...view.actions, ...stays]) for (const t of [s.start, s.end]) if (t > now && t < view.next) view.next = t;
  // On the way to a stay nothing is in the hand yet, and nobody nods off on their feet.
  const out = new Set([...view.actions.map(a => a.id), ...stays.filter(s => now >= s.start && now < s.end).map(s => s.id)]);
  for (const m of input.members) if (!out.has(m.id) && !view.acts.has(m.id) && !view.props.has(m.id) && dozes(m, slot, input.dayStart)) view.acts.set(m.id, 'doze');
  view.beats = beats.filter(b => b.at > now).sort((a, b) => a.at - b.at || byId(a, b));
  return view;
}
