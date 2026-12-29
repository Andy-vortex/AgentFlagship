// Short scripted walks that come from real changes between two member snapshots (block WU6, design 3.1 P8–P10):
// somebody comes in through the door (P9), somebody leaves through it (P10), and a colleague who just finished
// brings a folder to the one who was waiting for them (P8). Pure (no three, no React, no clock):
// covered by test/office3d/handoff.test.ts. The hook (hooks/useIdleMotion.ts) turns them into spots.
//
// Rules:
// - only from a change the data shows; nothing on the first snapshot, nothing around an offline snapshot;
// - a hand-over only when B was waiting for exactly A (`waitingForId`), B now works, A was working and now
//   rests or waits for a colleague (A's thread just ended; a failed A waits for the user instead and brings
//   nothing); A must not be the supervisor;
// - at most MAX_HANDOFFS hand-overs at once, at most one per giver; a member in an episode is not given another;
// - with motion off (reduced motion, hidden view, lowest quality) there are no episodes: people appear at and
//   vanish from their places as before, and an episode under way when motion goes off is not drawn any more
//   (shownEpisodeViews; block WU6b);
// - the door leaf swings open while somebody stands in the doorway coming in, and from just before a leaving
//   member reaches it until they are gone (doorOpenAt; block WU6b);
// - with the matching facility bought (block U10, `via` from withStops): the giver fetches the paper at the printer
//   first, and somebody coming in says hello at the front desk before walking on;
// - nobody vanishes, hands over or fetches anything half way: who is not there yet when the timetable says so (a long
//   way, a wheelchair that goes round others) is waited for until they are, at each stop of the episode by itself, and
//   everything after it moves back (keepWaiting, arrivedNow; block SW-C). They do get there: whoever finds no way for
//   too long goes straight on (scene/traffic.ts).
import type { OfficeMember } from './members.ts';
import { pathLength, walkPath, type Spot } from './layout.ts';
import { walkDuration } from './motion.ts';
import type { OfficePlan } from './officePlan.ts';
import { facilitySpots } from './facilities.ts';

/** Someone who comes in stands at the door this long (waving) before walking to their place. */
export const ENTER_DOOR_MS = 1500;
/** Someone who leaves is drawn this long after the change while walking to the door; then they are gone. */
export const LEAVE_MS = 8000;
/** The giver picks the folder up at their place for this long before walking over. */
export const PICK_MS = 1200;
/** The giver stays beside the colleague's desk this long after arriving (hands it over), then walks back. */
export const HANDOVER_MS = 2500;
/** How long the stop on the way takes: at the printer, or at the front desk. */
export const PRINT_MS = 2400;
export const WELCOME_MS = 2000;
/** At most this many hand-overs at the same time. */
export const MAX_HANDOFFS = 2;
/** The door starts to open this long before a leaving member reaches it. */
export const DOOR_EARLY_MS = 400;
/** Who is not there on time says so on arrival; should that ever be missed, they are looked for this often. */
export const LOOK_AGAIN_MS = 30_000;
/** What the name tag of a member carrying a folder says instead of their state (block WU6b; the card keeps it). */
export const HANDOFF_TAG_LABEL = '送文件夹';

export type Episode =
  | ({ kind: 'enter'; id: string; start: number; via?: Spot } & Late)
  | ({ kind: 'leave'; id: string; start: number } & Late)
  | ({ kind: 'handoff'; id: string; to: string; start: number; via?: Spot } & Late);
/**
 * `lates`: how much later than planned they were at each stop so far, in their order (the front desk; the door; the
 * printer, if any, then the colleague); `awaited`: at the last one of these they are still on their way.
 */
interface Late { lates?: readonly number[]; awaited?: boolean }

/** The part of the plan that says where the door is. */
type DoorPlan = Pick<OfficePlan, 'door' | 'waiting'>;

type Snapshot = Pick<OfficeMember, 'id' | 'activity' | 'isSupervisor' | 'waitingForId'>;

const inRoom = (m: Snapshot | undefined): boolean => !!m && m.activity !== 'absent' && m.activity !== 'offline';

/**
 * Episodes that start at `now` because of the change from `before` to `after`. `busy` holds members already in
 * an episode (they get no new one); `handoffsRunning` is how many hand-overs are under way.
 */
export function episodesBetween(
  before: readonly Snapshot[] | null,
  after: readonly Snapshot[],
  now: number,
  busy: ReadonlySet<string> = new Set(),
  handoffsRunning = 0,
): Episode[] {
  if (before === null) return [];
  if (before.some(m => m.activity === 'offline') || after.some(m => m.activity === 'offline')) return [];
  const prev = new Map(before.map(m => [m.id, m]));
  const next = new Map(after.map(m => [m.id, m]));
  const out: Episode[] = [];
  const taken = new Set(busy);
  for (const m of [...after].sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0))) {
    const p = prev.get(m.id);
    if (!p || taken.has(m.id)) continue;
    if (p.activity === 'absent' && inRoom(m)) {
      out.push({ kind: 'enter', id: m.id, start: now });
      taken.add(m.id);
    } else if (inRoom(p) && m.activity === 'absent') {
      out.push({ kind: 'leave', id: m.id, start: now });
      taken.add(m.id);
    }
  }
  let running = handoffsRunning;
  for (const b of [...after].sort((x, y) => (x.id < y.id ? -1 : x.id > y.id ? 1 : 0))) {
    if (running >= MAX_HANDOFFS) break;
    const pb = prev.get(b.id);
    const giver = pb?.waitingForId;
    if (!pb || pb.activity !== 'waitingColleague' || !giver || b.activity !== 'working') continue;
    const a = next.get(giver);
    const pa = prev.get(giver);
    if (!a || !pa || a.isSupervisor || pa.activity !== 'working' || (a.activity !== 'resting' && a.activity !== 'waitingColleague')) continue;
    if (taken.has(a.id) || taken.has(b.id)) continue;
    out.push({ kind: 'handoff', id: a.id, to: b.id, start: now });
    taken.add(a.id);
    running++;
  }
  return out;
}

/** Where people come in and go out: in front of the door, facing into the room, leaving by the board's way. */
export function doorSpot(plan: DoorPlan): Spot {
  const way = plan.waiting[0]?.way ?? [];
  return { x: plan.door.x, z: plan.door.z + 0.3, rotationY: 0, pose: 'stand', kind: 'waiting', way: [...way] };
}

/** Where the giver stands to hand over: the first point of the way out of the colleague's place, facing them. */
export function handoffSpot(target: Spot): Spot {
  const at = target.way[0] ?? { x: target.x, z: target.z + 0.4 };
  return {
    x: at.x, z: at.z, pose: 'stand', kind: target.kind,
    rotationY: Math.atan2(target.x - at.x, target.z - at.z),
    way: target.way.slice(1),
  };
}

/** Milliseconds a walk between two places takes (logic/motion.ts walkDuration over the walkPath route). */
export function walkMs(from: Spot, to: Spot): number {
  return Math.round(walkDuration(pathLength(walkPath(from, to))) * 1000);
}

/**
 * Gives new episodes their stop on the way, when the company has the place for it and nobody of `running` or of the
 * list before them uses it; the others go straight on.
 */
export function withStops(fresh: readonly Episode[], running: readonly Episode[], plan: Pick<OfficePlan, 'facilities'>): Episode[] {
  const used = new Set(running.map(e => (e.kind === 'leave' ? undefined : e.via)));
  return fresh.map(e => {
    if (e.kind === 'leave') return e;
    const via = facilitySpots(plan.facilities, e.kind === 'enter' ? 'welcome' : 'print')
      .find(s => ![...used].some(u => u && Math.hypot(u.x - s.x, u.z - s.z) < 0.3));
    if (!via) return e;
    used.add(via);
    return { ...e, via };
  });
}

/** The moments of a hand-over: sets out, is at the printer (if any) and leaves it, arrives, leaves, is back home. */
function handoffTimes(e: Extract<Episode, { kind: 'handoff' }>, home: Spot, target: Spot) {
  const there = handoffSpot(target);
  const go = e.start + PICK_MS;
  const [lateVia, lateThere] = e.via ? [e.lates?.[0] ?? 0, e.lates?.[1] ?? 0] : [0, e.lates?.[0] ?? 0];
  const atVia = e.via ? go + walkMs(home, e.via) + lateVia : go;
  const leaveVia = e.via ? atVia + PRINT_MS : go;
  const arrive = leaveVia + walkMs(e.via ?? home, there) + lateThere;
  const back = arrive + HANDOVER_MS;
  return { there, go, atVia, leaveVia, arrive, back, end: back + walkMs(there, home) };
}

/** When somebody coming in reaches the front desk; the walk there starts at the door. */
function welcomeAt(e: Extract<Episode, { kind: 'enter' }>, door: Spot): number {
  return e.start + ENTER_DOOR_MS + (e.via ? walkMs(door, e.via) + (e.lates?.[0] ?? 0) : 0);
}

export interface EpisodeView {
  /** Where the member should be now (Person walks there by itself). */
  spot: Spot;
  /** Carries a folder (the giver of a hand-over, from picking it up until handing it over). */
  carrying: boolean;
}

/** End of an episode, given the places it involves. */
/** End of an episode, given the places it involves. */
export function episodeEnd(e: Episode, places: ReadonlyMap<string, Spot>, plan?: DoorPlan): number {
  if (e.kind === 'enter') return e.via && plan ? welcomeAt(e, doorSpot(plan)) + WELCOME_MS : e.start + ENTER_DOOR_MS;
  if (e.kind === 'leave') return e.start + LEAVE_MS + (e.lates?.[0] ?? 0);
  const home = places.get(e.id);
  const target = places.get(e.to);
  if (!home || !target) return e.start;
  return handoffTimes(e, home, target).end;
}

/** The moment the giver of a hand-over arrives beside the colleague (for the nod and the hand-over gesture). */
export function handoffArrival(e: Extract<Episode, { kind: 'handoff' }>, places: ReadonlyMap<string, Spot>): number | null {
  const home = places.get(e.id);
  const target = places.get(e.to);
  if (!home || !target) return null;
  return handoffTimes(e, home, target).arrive;
}

/** The moment somebody gets to the stop on the way: the printer, or the front desk (which takes the plan to tell); null: they have none. */
export function stopArrival(e: Episode, places: ReadonlyMap<string, Spot>, plan?: DoorPlan): number | null {
  if (e.kind === 'leave' || !e.via) return null;
  if (e.kind === 'enter') return plan ? welcomeAt(e, doorSpot(plan)) : null;
  const home = places.get(e.id);
  const target = places.get(e.to);
  return home && target ? handoffTimes(e, home, target).atVia : null;
}

/** When the timetable has them at the first stop they were not at yet, as late as the ones before were; null: at all of them. */
function dueAt(e: Episode, places: ReadonlyMap<string, Spot>, plan?: DoorPlan): number | null {
  const lates = (e.lates ?? []).slice(0, e.awaited ? -1 : undefined);
  const known = { ...e, lates };
  if (known.kind === 'leave') return lates.length === 0 ? episodeEnd(known, places) : null;
  if (known.kind === 'enter') return lates.length === 0 ? stopArrival(known, places, plan) : null;
  const home = places.get(known.id);
  const target = places.get(known.to);
  if (!home || !target) return null;
  const { atVia, arrive } = handoffTimes(known, home, target);
  return ([...(known.via ? [atVia] : []), arrive] as const)[lates.length] ?? null;
}

/** How late they are at the stop they are due at. */
const lateBy = <E extends Episode>(e: E, late: number, awaited: boolean): E =>
  ({ ...e, lates: [...(e.lates ?? []).slice(0, e.awaited ? -1 : undefined), late], awaited });
/** They are there at `now`, `due` was planned; at the door it takes a moment to open. */
const there = <E extends Episode>(e: E, now: number, due: number): E =>
  lateBy(e, Math.max(0, now - due + (e.kind === 'leave' ? DOOR_EARLY_MS : 0)), false);

/**
 * The episodes at `now`: whoever is still on their way (`going`) at the moment they were due at a stop is waited for.
 * Asked once per stop, so the walk back is not taken for it, and then every LOOK_AGAIN_MS. Without the plan nobody is
 * waited for at the front desk. The same array when nothing changes.
 */
export function keepWaiting(episodes: readonly Episode[], now: number, places: ReadonlyMap<string, Spot>, going: (id: string) => boolean, plan?: DoorPlan): readonly Episode[] {
  let changed = false;
  const next = episodes.map(first => {
    let e = first;
    for (;;) {
      const due = dueAt(e, places, plan);
      if (due === null || now < due + (e.awaited ? e.lates?.at(-1) ?? 0 : 0)) return e;
      changed = true;
      if (going(e.id)) return lateBy(e, now - due + LOOK_AGAIN_MS, true);
      e = e.awaited ? there(e, now, due) : lateBy(e, 0, false);
    }
  });
  return changed ? next : episodes;
}

/** `id` got where they were going at `now`: if they were waited for, their episode goes on from here. */
export function arrivedNow(episodes: readonly Episode[], now: number, places: ReadonlyMap<string, Spot>, id: string, plan?: DoorPlan): readonly Episode[] {
  let changed = false;
  const next = episodes.map(e => {
    if (e.id !== id || !e.awaited) return e;
    const due = dueAt(e, places, plan);
    if (due === null) return e;
    changed = true;
    return there(e, now, due);
  });
  return changed ? next : episodes;
}

/**
 * What every member in a running episode does at `now`: `places` are the spots the layout gives (for a leaving
 * member, the last spot they had). Episodes that ended, or whose places are gone, are left out.
 */
export function episodeViews(
  episodes: readonly Episode[],
  now: number,
  places: ReadonlyMap<string, Spot>,
  plan: DoorPlan,
): Map<string, EpisodeView> {
  const out = new Map<string, EpisodeView>();
  const door = doorSpot(plan);
  for (const e of episodes) {
    if (now < e.start || now >= episodeEnd(e, places, plan)) continue;
    if (e.kind === 'enter') out.set(e.id, { spot: e.via && now >= e.start + ENTER_DOOR_MS ? e.via : door, carrying: false });
    else if (e.kind === 'leave') out.set(e.id, { spot: door, carrying: false });
    else {
      const home = places.get(e.id);
      const target = places.get(e.to);
      if (!home || !target) continue;
      const { there, go, atVia, leaveVia, arrive, back } = handoffTimes(e, home, target);
      // With a printer there is nothing to carry until the paper is out of it.
      if (now < go) out.set(e.id, { spot: home, carrying: !e.via });
      else if (e.via && now < leaveVia) out.set(e.id, { spot: e.via, carrying: now >= atVia + PRINT_MS / 2 });
      else if (now < back) out.set(e.id, { spot: there, carrying: now < arrive + HANDOVER_MS / 2 });
      else out.set(e.id, { spot: home, carrying: false });
    }
  }
  return out;
}

/**
 * episodeViews when motion is on; nothing at all when it is off (reduced motion, hidden view, lowest quality):
 * everybody is drawn at their layout place and leaving members are gone, also for an episode that was under way
 * when motion went off (it would otherwise hold the person where the episode had them until the next change).
 */
export function shownEpisodeViews(
  enabled: boolean,
  episodes: readonly Episode[],
  now: number,
  places: ReadonlyMap<string, Spot>,
  plan: DoorPlan,
): Map<string, EpisodeView> {
  return enabled ? episodeViews(episodes, now, places, plan) : new Map();
}

/** When the door stands open for an episode: [from, to) in the episode's clock, or null (a hand-over). */
export function doorWindow(
  e: Episode,
  places: ReadonlyMap<string, Spot>,
  plan: DoorPlan,
): { from: number; to: number } | null {
  if (e.kind === 'enter') return { from: e.start, to: e.start + ENTER_DOOR_MS };
  if (e.kind === 'leave') {
    const end = episodeEnd(e, places);
    const from = places.get(e.id);
    const arrive = from ? e.start + walkMs(from, doorSpot(plan)) : e.start;
    return { from: Math.min(Math.max(e.start, arrive - DOOR_EARLY_MS), end - DOOR_EARLY_MS), to: end };
  }
  return null;
}

/** Whether the door leaf is open at `now`: somebody coming in stands in the doorway, or a leaving member is at it. */
export function doorOpenAt(
  episodes: readonly Episode[],
  now: number,
  places: ReadonlyMap<string, Spot>,
  plan: DoorPlan,
): boolean {
  return episodes.some(e => {
    const w = doorWindow(e, places, plan);
    return w !== null && now >= w.from && now < w.to;
  });
}

/**
 * The next moment after `now` at which episodeViews (or, given the plan, doorOpenAt) can change, or null when
 * nothing is running.
 */
export function nextEpisodeChange(
  episodes: readonly Episode[],
  now: number,
  places: ReadonlyMap<string, Spot>,
  plan?: DoorPlan,
): number | null {
  let next: number | null = null;
  const consider = (t: number) => { if (t > now && (next === null || t < next)) next = t; };
  for (const e of episodes) {
    consider(episodeEnd(e, places, plan));
    if (e.kind === 'enter') {
      consider(e.start + ENTER_DOOR_MS);
      const desk = stopArrival(e, places, plan);
      if (desk !== null) consider(desk);
    }
    const door = plan ? doorWindow(e, places, plan) : null;
    if (door) consider(door.from);
    if (e.kind === 'handoff') {
      const arrive = handoffArrival(e, places);
      if (arrive !== null) {
        consider(e.start + PICK_MS);
        const atVia = stopArrival(e, places, plan);
        if (atVia !== null) {
          consider(atVia);
          consider(atVia + PRINT_MS / 2);
          consider(atVia + PRINT_MS);
        }
        consider(arrive);
        consider(arrive + HANDOVER_MS / 2);
        consider(arrive + HANDOVER_MS);
      }
    }
  }
  return next;
}

/** A hand-over the test switch asks for: giver, receiver and when, after the view mounts. */
export interface ForcedHandoff { id: string; to: string; afterMs: number }

/**
 * Test-only: `window.__AO_OFFICE3D_EPISODES__ = [{ kind: 'handoff', id, to, afterMs }]`, set before the view opens,
 * starts those hand-overs `afterMs` (a whole number, 0–60000) after the view mounts, so a browser check can see one
 * without a real change of the team. Only hand-overs; malformed entries are ignored; at most MAX_HANDOFFS. The same
 * kind of page global as __AO_OFFICE3D_SAY__; nothing from the kernel, storage or the URL is read into it.
 */
export function episodeOverride(globalObject: unknown): ForcedHandoff[] {
  const raw = (globalObject as { __AO_OFFICE3D_EPISODES__?: unknown } | undefined)?.__AO_OFFICE3D_EPISODES__;
  if (!Array.isArray(raw)) return [];
  const out: ForcedHandoff[] = [];
  for (const e of raw) {
    const r = e as { kind?: unknown; id?: unknown; to?: unknown; afterMs?: unknown } | null;
    if (!r || r.kind !== 'handoff' || typeof r.id !== 'string' || typeof r.to !== 'string' || !r.id || !r.to || r.id === r.to) continue;
    if (typeof r.afterMs !== 'number' || !Number.isInteger(r.afterMs) || r.afterMs < 0 || r.afterMs > 60_000) continue;
    out.push({ id: r.id, to: r.to, afterMs: r.afterMs });
    if (out.length === MAX_HANDOFFS) break;
  }
  return out;
}

/** Somebody the test switch draws walking out through the door, and when, after the view mounts. */
export interface ForcedLeave { id: string; afterMs: number }

/**
 * Test-only (block WU6b): `window.__AO_OFFICE3D_DOOR__ = [{ id, afterMs }]`, set before the view opens, draws that
 * member walking out through the door (a leave episode) `afterMs` (a whole number, 0–60000) after the view mounts,
 * so a browser check can see the door open as they reach it without a real change of the team (they are still in
 * the team, so after LEAVE_MS they walk back to their place). Malformed entries are ignored; at most 2. The same
 * kind of page global as __AO_OFFICE3D_EPISODES__; nothing from the kernel, storage or the URL is read into it.
 */
export function doorOverride(globalObject: unknown): ForcedLeave[] {
  const raw = (globalObject as { __AO_OFFICE3D_DOOR__?: unknown } | undefined)?.__AO_OFFICE3D_DOOR__;
  if (!Array.isArray(raw)) return [];
  const out: ForcedLeave[] = [];
  for (const e of raw) {
    const r = e as { id?: unknown; afterMs?: unknown } | null;
    if (!r || typeof r.id !== 'string' || !r.id) continue;
    if (typeof r.afterMs !== 'number' || !Number.isInteger(r.afterMs) || r.afterMs < 0 || r.afterMs > 60_000) continue;
    out.push({ id: r.id, afterMs: r.afterMs });
    if (out.length === 2) break;
  }
  return out;
}
