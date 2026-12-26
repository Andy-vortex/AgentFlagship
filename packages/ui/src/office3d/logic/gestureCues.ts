// When people make their small gestures (block SW-F, design 3.1 P3–P7 and P16): decided from what the data shows
// (two snapshots of the members, or a state that lasts), never by chance alone. Pure (no three, no React, no clock);
// covered by test/office3d/gestureCues.test.ts. hooks/useGestures.ts plays them (scene/gestures.ts).
//
// Rules:
// - nothing on the first snapshot, nothing around an offline snapshot;
// - never everybody at once: at most MAX_DONE people celebrate one change, one after the other; at most AUDIENCE
//   colleagues look up at somebody's news;
// - what lasts (waiting for the user, waiting for a colleague) is in logic/waitingCues.ts.
import type { LedgerEntry } from '@agent-office/shared';
import type { Gesture } from '../scene/gestures.ts';
import { idleHash } from './idle.ts';
import { PLAN, type Spot, type Vec2 } from './layout.ts';
import { isHalted, type OfficeMember } from './members.ts';

type Snapshot = Pick<OfficeMember, 'id' | 'activity' | 'phase' | 'threadId' | 'taskTitle' | 'doneThreads'>;

const byId = (a: { id: string }, b: { id: string }) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);
const offline = (list: readonly Snapshot[]) => list.some(m => m.activity === 'offline');

/** Whose work went wrong: they look worried. */
export function worriedOf(members: readonly Pick<OfficeMember, 'id' | 'phase'>[], forced: ReadonlySet<string>): ReadonlySet<string> {
  return new Set(members.filter(m => m.phase === 'failed' || forced.has(m.id)).map(m => m.id));
}

/** Members whose own current task turned DONE between the two snapshots, by id, with the title it had. */
export function doneBetween(before: readonly Snapshot[] | null, after: readonly Snapshot[]): Array<{ id: string; title: string | null }> {
  if (before === null || offline(before) || offline(after)) return [];
  const prev = new Map(before.map(m => [m.id, m]));
  return [...after].sort(byId).flatMap(m => {
    const p = prev.get(m.id);
    // The very thread they were on: threads of another run coming into view finished long ago.
    if (!p?.threadId || (p.activity !== 'working' && p.activity !== 'waitingUser' && !isHalted(p.activity))) return [];
    if (p.doneThreads?.includes(p.threadId) || !m.doneThreads?.includes(p.threadId)) return [];
    return [{ id: m.id, title: p.taskTitle ?? null }];
  });
}

/** Members who began a rework, failed or came in. */
export function startedBetween(before: readonly Snapshot[] | null, after: readonly Snapshot[]): { rework: string[]; failed: string[]; arrived: string[] } {
  const out = { rework: [] as string[], failed: [] as string[], arrived: [] as string[] };
  if (before === null || offline(before) || offline(after)) return out;
  const prev = new Map(before.map(m => [m.id, m]));
  for (const m of [...after].sort(byId)) {
    const p = prev.get(m.id);
    if (!p) continue;
    // Going on after a pause is no new rework (the same as with the bubble of a start, logic/bubbles.ts).
    if (m.phase === 'reworking' && p.phase !== 'reworking' && !isHalted(p.activity)) out.rework.push(m.id);
    if (m.phase === 'failed' && p.phase !== 'failed') out.failed.push(m.id);
    if (p.activity === 'absent' && m.activity !== 'absent') out.arrived.push(m.id);
  }
  return out;
}

// ---- Done, and once more: what a person stays in their place for ----

export const MAX_DONE = 3;
/** The next one starts this much later. */
export const DONE_STEP_MS = 450;
/** First they get up and turn round. */
export const DONE_DELAY_MS = 350;
/** A person who just finished stays where they are for the gesture, then goes where they go. */
export const DONE_HOLD_MS = 2350;

/** The gesture after a finished task: the fist, or both arms in the air; fixed by member and task. */
export function doneGesture(id: string, thread: string): Extract<Gesture, 'pump' | 'cheer'> {
  return idleHash(id, thread, 'done') % 2 === 0 ? 'cheer' : 'pump';
}

/** How long each of `ids` (the first MAX_DONE) stays put, from the moment of the change. */
export function doneHolds(ids: readonly string[]): Map<string, number> {
  return new Map(ids.slice(0, MAX_DONE).map((id, i) => [id, i * DONE_STEP_MS + DONE_HOLD_MS]));
}

/** This many people roll up their sleeves standing, for all to see; anybody else does it at the desk. */
export const MAX_SLEEVES = 3;
export const SLEEVES_STEP_MS = 400;
/** The head shake comes first (hooks/useIdleMotion.ts). */
export const SLEEVES_DELAY_MS = 1450;
export const SLEEVES_HOLD_MS = 3900;

/** The same for those who begin a rework: up from the chair (or still at the board), sleeves up, then to work. */
export function reworkHolds(ids: readonly string[]): Map<string, number> {
  return new Map(ids.slice(0, MAX_SLEEVES).map((id, i) => [id, i * SLEEVES_STEP_MS + SLEEVES_HOLD_MS]));
}

/** Everybody who stays in their place because of a change of the team, and for how long. */
export function holdsBetween(before: readonly Snapshot[] | null, after: readonly Snapshot[]): Map<string, number> {
  return new Map([...reworkHolds(startedBetween(before, after).rework), ...doneHolds(doneBetween(before, after).map(d => d.id))]);
}

export interface NewsCue { id: string; gesture: Gesture; /** Seconds. */ delay: number; /** Whom they look at; without it, the user. */ to?: string }

/** What a change of the team makes people do. `busy`: they have something else to do. `lookUp`: whether colleagues look over at it. */
export function newsCues(before: readonly Snapshot[] | null, after: readonly Snapshot[], places: ReadonlyMap<string, Vec2>, busy: { has(id: string): boolean }, lookUp: boolean): NewsCue[] {
  const done = doneBetween(before, after).filter(d => !busy.has(d.id));
  const threads = new Map((before ?? []).map(m => [m.id, m.threadId ?? '']));
  const started = startedBetween(before, after);
  const cues: NewsCue[] = [
    ...[...doneHolds(done.map(d => d.id)).keys()].map((id, i) => ({ id, gesture: doneGesture(id, threads.get(id) ?? ''), delay: (DONE_DELAY_MS + i * DONE_STEP_MS) / 1000 })),
    ...started.rework.map((id, i) => ({ id, gesture: 'sleeves' as const, delay: (SLEEVES_DELAY_MS + i * SLEEVES_STEP_MS) / 1000 })),
  ];
  const news = started.failed[0] ?? done[0]?.id ?? started.arrived[0];
  if (news && lookUp) {
    const taken = new Set([...done.map(d => d.id), ...started.rework, ...started.failed, ...after.filter(m => m.phase === 'failed' || busy.has(m.id)).map(m => m.id)]);
    cues.push(...audienceOf(news, places, taken).map((id, i) => ({ id, gesture: 'glance' as const, to: news, delay: 0.35 + i * 0.3 })));
  }
  return cues;
}

// ---- Getting up from the desk for it, and the chair ----

/** Sideways out of the desk: past the chair that was pushed back, and not into whoever sits at the next desk. */
const STEP_ASIDE = 0.33;
/** The chair is rolled in again this long after somebody got up and left: they are past it by then. */
export const CHAIR_AFTER_MS = 900;

/**
 * Where somebody who sits at a desk of the hall stands up for a gesture: on the spot, the chair rolled back behind them
 * (scene/instancing.ts), facing the room. They leave sideways, past the chair. Null: not sitting at such a desk.
 */
export function standingAtDesk(spot: Spot, desks: readonly Vec2[]): Spot | null {
  if (spot.kind !== 'desk' || spot.pose !== 'sit' || !desks.some(d => Math.hypot(d.x - spot.x, d.z + PLAN.seat - spot.z) < 0.01)) return null;
  const x = spot.x - STEP_ASIDE;
  return { ...spot, pose: 'stand', rotationY: 0, way: [{ x, z: spot.z }, { x, z: spot.way[0]?.z ?? spot.z }, ...spot.way.slice(1)] };
}

export interface Hold {
  spot: Spot;
  /** They stay until then. */
  until: number;
  /** They got up from their desk: the chair stays rolled back until then. Null: no chair in it. */
  chairUntil: number | null;
}

/** The place kept for each of `ids`, from `places`, at `now`. `seatFixed`: they never get up; they stay as they are, and no chair rolls. */
export function placesKept(ids: ReadonlyMap<string, number>, places: ReadonlyMap<string, Spot>, desks: readonly Vec2[], now: number, seatFixed: ReadonlySet<string> = new Set()): Map<string, Hold> {
  return new Map([...ids].flatMap(([id, ms]): Array<[string, Hold]> => {
    const at = places.get(id);
    if (!at) return [];
    const up = seatFixed.has(id) ? null : standingAtDesk(at, desks);
    return [[id, { spot: up ?? at, until: now + ms, chairUntil: up ? now + ms + CHAIR_AFTER_MS : null }]];
  }));
}

/** Holds that still matter at `now`; the same map when nothing ended. */
export function holdsAt(holds: ReadonlyMap<string, Hold>, now: number): ReadonlyMap<string, Hold> {
  const left = [...holds].filter(([, h]) => Math.max(h.until, h.chairUntil ?? 0) > now);
  return left.length === holds.size ? holds : new Map(left);
}

/** The next moment one of `holds` changes something, after `now`; null: never. */
export function nextHoldChange(holds: ReadonlyMap<string, Hold>, now: number): number | null {
  const times = [...holds.values()].flatMap(h => [h.until, h.chairUntil ?? 0]).filter(t => t > now);
  return times.length ? Math.min(...times) : null;
}

/** Whose chair is rolled back at `now`: they stand in front of it, or have just left. Whoever sits down again takes it along. */
export function chairsBack(holds: ReadonlyMap<string, Hold>, places: ReadonlyMap<string, Spot>, now: number): string[] {
  return [...holds].filter(([id, h]) => {
    if (h.chairUntil === null || h.chairUntil <= now) return false;
    const next = places.get(id);
    return h.until > now || !(next && next.kind === 'desk' && next.pose === 'sit' && next.x === h.spot.x && next.z === h.spot.z);
  }).map(([id]) => id);
}

// ---- Payday ----

/** Members paid for a task of difficulty 3 that came through without a rework: they hop (design P7); each once. */
export function cleanPaydays(entries: readonly LedgerEntry[]): string[] {
  const out: string[] = [];
  for (const e of entries) {
    if (e.kind !== 'salary' || e.agentId === null || !e.salary) continue;
    if (e.salary.baseTier === 3 && e.salary.reworkCount === 0 && !out.includes(e.agentId)) out.push(e.agentId);
  }
  return out;
}

/** Drops of sweat drawn at once: one draw call for all of them (scene/hanging.ts), 84 triangles each. */
export const MAX_SWEATING = 6;

/** Who sweats: those whose task went wrong, the first few; the name tag tells of all of them. */
export function sweatingOf(members: readonly OfficeMember[], forced: ReadonlySet<string>): ReadonlySet<string> {
  return new Set(members.filter(m => m.phase === 'failed' || forced.has(m.id)).slice(0, MAX_SWEATING).map(m => m.id));
}

export const MAX_HOPS = 3;

// ---- Looking up at somebody's news ----

export const AUDIENCE = 3;
export const AUDIENCE_REACH = 4;
/** Between two pieces of news people look up at. */
export const AUDIENCE_GAP_MS = 6000;

/** The nearest colleagues who look over at `who`: standing or sitting close by, by distance. */
export function audienceOf(who: string, places: ReadonlyMap<string, Vec2>, busy: ReadonlySet<string> = new Set()): string[] {
  const at = places.get(who);
  if (!at) return [];
  return [...places]
    .filter(([id]) => id !== who && !busy.has(id))
    .map(([id, p]) => ({ id, d: Math.hypot(p.x - at.x, p.z - at.z) }))
    .filter(p => p.d <= AUDIENCE_REACH)
    .sort((a, b) => a.d - b.d || byId(a, b))
    .slice(0, AUDIENCE)
    .map(p => p.id);
}

// ---- Test switch ----

export type ForcedCue = { id: string; afterMs: number; to?: string } & ({ cue: Gesture } | { cue: 'sweat' });
const FORCEABLE: ReadonlySet<string> = new Set<Gesture | 'sweat'>(['pump', 'cheer', 'stretch', 'sleeves', 'wave', 'sorry', 'hop', 'nod', 'glance', 'sweat']);

/**
 * Test-only: `window.__AO_OFFICE3D_CUES__ = [{ id, cue, to?, afterMs }]`, set before the view opens, plays those
 * gestures `afterMs` (a whole number, 0–60000) after the view mounts (`sweat`: from then on), so a browser check can
 * see one without a real change of the team. Malformed entries are ignored; at most 20. The same kind of page global
 * as __AO_OFFICE3D_EPISODES__; nothing from the kernel, storage or the URL is read into it.
 */
export function cuesOverride(globalObject: unknown): ForcedCue[] {
  const raw = (globalObject as { __AO_OFFICE3D_CUES__?: unknown } | undefined)?.__AO_OFFICE3D_CUES__;
  if (!Array.isArray(raw)) return [];
  const out: ForcedCue[] = [];
  for (const e of raw) {
    const r = e as { id?: unknown; cue?: unknown; to?: unknown; afterMs?: unknown } | null;
    if (!r || typeof r.id !== 'string' || !r.id || typeof r.cue !== 'string' || !FORCEABLE.has(r.cue)) continue;
    if (typeof r.afterMs !== 'number' || !Number.isInteger(r.afterMs) || r.afterMs < 0 || r.afterMs > 60_000) continue;
    out.push({ id: r.id, cue: r.cue as Gesture, afterMs: r.afterMs, ...(typeof r.to === 'string' && r.to ? { to: r.to } : {}) });
    if (out.length === 20) break;
  }
  return out;
}
