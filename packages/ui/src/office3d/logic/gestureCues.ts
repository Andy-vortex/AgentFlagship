// When people make their small gestures (block SW-F, design 3.1 P3–P7 and P16): decided from what the data shows
// (two snapshots of the members, or a state that lasts), never by chance alone. Pure (no three, no React, no clock);
// covered by test/office3d/gestureCues.test.ts. hooks/useGestures.ts plays them (scene/gestures.ts).
//
// Rules:
// - nothing on the first snapshot, nothing around an offline snapshot;
// - never everybody at once: at most MAX_DONE people celebrate one change, one after the other; at most MAX_WAVING
//   people wave in a slot; at most AUDIENCE colleagues look up at somebody's news;
// - what lasts (waiting for the user, waiting for a colleague) repeats only every 20–40 seconds per person.
import type { LedgerEntry } from '@agent-office/shared';
import type { Gesture } from '../scene/gestures.ts';
import { idleHash } from './idle.ts';
import type { Vec2 } from './layout.ts';
import type { OfficeMember } from './members.ts';

type Snapshot = Pick<OfficeMember, 'id' | 'activity' | 'phase' | 'threadId' | 'taskTitle' | 'doneThreads'>;

const byId = (a: { id: string }, b: { id: string }) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);
const offline = (list: readonly Snapshot[]) => list.some(m => m.activity === 'offline');

/** Members whose own current task turned DONE between the two snapshots, by id, with the title it had. */
export function doneBetween(before: readonly Snapshot[] | null, after: readonly Snapshot[]): Array<{ id: string; title: string | null }> {
  if (before === null || offline(before) || offline(after)) return [];
  const prev = new Map(before.map(m => [m.id, m]));
  return [...after].sort(byId).flatMap(m => {
    const p = prev.get(m.id);
    // The very thread they were on: threads of another run coming into view finished long ago.
    if (!p?.threadId || (p.activity !== 'working' && p.activity !== 'waitingUser')) return [];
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
    if (m.phase === 'reworking' && p.phase !== 'reworking') out.rework.push(m.id);
    if (m.phase === 'failed' && p.phase !== 'failed') out.failed.push(m.id);
    if (p.activity === 'absent' && m.activity !== 'absent') out.arrived.push(m.id);
  }
  return out;
}

// ---- Done ----

export const MAX_DONE = 3;
/** The next one starts this much later. */
export const DONE_STEP_MS = 450;
/** A person who just finished stays where they are for the gesture, then goes where they go. */
export const DONE_HOLD_MS = 1900;

/** The gesture after a finished task: mostly the fist, now and then a good stretch; fixed by member and task. */
export function doneGesture(id: string, thread: string): Extract<Gesture, 'pump' | 'stretch'> {
  return idleHash(id, thread, 'done') % 3 === 0 ? 'stretch' : 'pump';
}

/** How long each of `ids` (the first MAX_DONE) stays put, from the moment of the change. */
export function doneHolds(ids: readonly string[]): Map<string, number> {
  return new Map(ids.slice(0, MAX_DONE).map((id, i) => [id, i * DONE_STEP_MS + DONE_HOLD_MS]));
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

/** Drops of sweat drawn at once: each is a draw call of its own (scripts/verify-office3d-perf.mjs caps them). */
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

// ---- What lasts: waving to the user, looking at the colleague one waits for ----

/** Every slot some of the waiting people have their turn. */
export const CUE_SLOT_MS = 10_000;
/** A person's turn comes every 2 to 4 slots (20–40 s), fixed by the id. */
export const CUE_PERIOD = { min: 2, max: 4 } as const;
/** A turn starts within this much of its slot, so it is over (scene/gestures.ts GESTURE_SECONDS) before the next slot. */
export const CUE_SPREAD_MS = 6000;
export const MAX_WAVING = 2;
export const MAX_LOOKING = 3;

export interface TimedCue { id: string; gesture: Extract<Gesture, 'wave' | 'glance'>; /** Whom they look at (glance). */ to?: string; /** ms, the caller's clock. */ at: number }

export const cueSlot = (now: number) => Math.floor(now / CUE_SLOT_MS);

function due(id: string, slot: number): boolean {
  const period = CUE_PERIOD.min + (idleHash(id, 'cue period') % (CUE_PERIOD.max - CUE_PERIOD.min + 1));
  return (slot + (idleHash(id, 'cue offset') % period)) % period === 0;
}

/** The waves and looks of one slot, in order of time. */
export function lastingCues(members: readonly Pick<OfficeMember, 'id' | 'activity' | 'waitingForId'>[], slot: number): TimedCue[] {
  const turn = members.filter(m => due(m.id, slot));
  const order = (m: { id: string }) => idleHash(m.id, slot, 'cue order');
  const pick = (list: typeof turn, most: number) => [...list].sort((a, b) => order(a) - order(b) || byId(a, b)).slice(0, most);
  const start = (id: string, i: number, n: number) =>
    // Each in their own part of the slot: two waves never start together.
    slot * CUE_SLOT_MS + Math.floor(((i + (idleHash(id, slot, 'cue start') % 100) / 100) * CUE_SPREAD_MS) / n);
  const waves = pick(turn.filter(m => m.activity === 'waitingUser'), MAX_WAVING)
    .map((m, i, all): TimedCue => ({ id: m.id, gesture: 'wave', at: start(m.id, i, all.length) }));
  const looks = pick(turn.filter(m => m.activity === 'waitingColleague' && m.waitingForId), MAX_LOOKING)
    .map((m, i, all): TimedCue => ({ id: m.id, gesture: 'glance', to: m.waitingForId, at: start(m.id, i, all.length) }));
  return [...waves, ...looks].sort((a, b) => a.at - b.at || byId(a, b));
}

// ---- Test switch ----

export type ForcedCue = { id: string; afterMs: number; to?: string } & ({ cue: Gesture } | { cue: 'sweat' });
const FORCEABLE: ReadonlySet<string> = new Set<Gesture | 'sweat'>(['pump', 'stretch', 'sleeves', 'wave', 'hop', 'nod', 'glance', 'sweat']);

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
