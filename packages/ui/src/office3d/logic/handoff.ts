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
//   vanish from their places as before.
import type { OfficeMember } from './members.ts';
import { pathLength, walkPath, type Spot } from './layout.ts';
import { walkDuration } from './motion.ts';
import type { OfficePlan } from './officePlan.ts';

/** Someone who comes in stands at the door this long (waving) before walking to their place. */
export const ENTER_DOOR_MS = 1500;
/** Someone who leaves is drawn this long after the change while walking to the door; then they are gone. */
export const LEAVE_MS = 8000;
/** The giver picks the folder up at their place for this long before walking over. */
export const PICK_MS = 1200;
/** The giver stays beside the colleague's desk this long after arriving (hands it over), then walks back. */
export const HANDOVER_MS = 2500;
/** At most this many hand-overs at the same time. */
export const MAX_HANDOFFS = 2;

export type Episode =
  | { kind: 'enter'; id: string; start: number }
  | { kind: 'leave'; id: string; start: number }
  | { kind: 'handoff'; id: string; to: string; start: number };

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
export function doorSpot(plan: Pick<OfficePlan, 'door' | 'waiting'>): Spot {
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

export interface EpisodeView {
  /** Where the member should be now (Person walks there by itself). */
  spot: Spot;
  /** Carries a folder (the giver of a hand-over, from picking it up until handing it over). */
  carrying: boolean;
}

/** End of an episode, given the places it involves. */
export function episodeEnd(e: Episode, places: ReadonlyMap<string, Spot>): number {
  if (e.kind === 'enter') return e.start + ENTER_DOOR_MS;
  if (e.kind === 'leave') return e.start + LEAVE_MS;
  const home = places.get(e.id);
  const target = places.get(e.to);
  if (!home || !target) return e.start;
  const there = handoffSpot(target);
  return e.start + PICK_MS + walkMs(home, there) + HANDOVER_MS + walkMs(there, home);
}

/** The moment the giver of a hand-over arrives beside the colleague (for the nod and the hand-over gesture). */
export function handoffArrival(e: Extract<Episode, { kind: 'handoff' }>, places: ReadonlyMap<string, Spot>): number | null {
  const home = places.get(e.id);
  const target = places.get(e.to);
  if (!home || !target) return null;
  return e.start + PICK_MS + walkMs(home, handoffSpot(target));
}

/**
 * What every member in a running episode does at `now`: `places` are the spots the layout gives (for a leaving
 * member, the last spot they had). Episodes that ended, or whose places are gone, are left out.
 */
export function episodeViews(
  episodes: readonly Episode[],
  now: number,
  places: ReadonlyMap<string, Spot>,
  plan: Pick<OfficePlan, 'door' | 'waiting'>,
): Map<string, EpisodeView> {
  const out = new Map<string, EpisodeView>();
  const door = doorSpot(plan);
  for (const e of episodes) {
    if (now < e.start || now >= episodeEnd(e, places)) continue;
    if (e.kind === 'enter') out.set(e.id, { spot: door, carrying: false });
    else if (e.kind === 'leave') out.set(e.id, { spot: door, carrying: false });
    else {
      const home = places.get(e.id);
      const target = places.get(e.to);
      if (!home || !target) continue;
      const there = handoffSpot(target);
      const arrive = e.start + PICK_MS + walkMs(home, there);
      const back = arrive + HANDOVER_MS;
      if (now < e.start + PICK_MS) out.set(e.id, { spot: home, carrying: true });
      else if (now < back) out.set(e.id, { spot: there, carrying: now < arrive + HANDOVER_MS / 2 });
      else out.set(e.id, { spot: home, carrying: false });
    }
  }
  return out;
}

/** The next moment after `now` at which episodeViews can change, or null when nothing is running. */
export function nextEpisodeChange(episodes: readonly Episode[], now: number, places: ReadonlyMap<string, Spot>): number | null {
  let next: number | null = null;
  const consider = (t: number) => { if (t > now && (next === null || t < next)) next = t; };
  for (const e of episodes) {
    consider(episodeEnd(e, places));
    if (e.kind === 'handoff') {
      const arrive = handoffArrival(e, places);
      if (arrive !== null) {
        consider(e.start + PICK_MS);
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
