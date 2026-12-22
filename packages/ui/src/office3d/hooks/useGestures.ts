// Plays the small gestures of logic/gestureCues.ts on the people of the scene (block SW-F), and says who stays put for
// a moment after finishing a task and who sweats. Timers only at the moments something starts; the scene renders while
// a gesture runs and rests again after it.
import { useEffect, useMemo, useRef, useState } from 'react';
import { subscribeLedgerAppended } from '../../world/store.ts';
import type { IdleAction } from '../logic/idle.ts';
import type { Spot } from '../logic/layout.ts';
import type { OfficeMember } from '../logic/members.ts';
import {
  AUDIENCE_GAP_MS, CUE_SLOT_MS, DONE_STEP_MS, MAX_HOPS, audienceOf, cleanPaydays, cueSlot, cuesOverride, doneBetween, doneGesture, doneHolds, lastingCues, startedBetween,
} from '../logic/gestureCues.ts';
import type { ScenePerson } from '../scene/OfficeCanvas';
import { playGesture } from '../scene/gestures.ts';

export interface GestureInput {
  members: readonly OfficeMember[];
  /** Where the layout puts everybody (before idle walks and episodes). */
  people: readonly ScenePerson[];
  /** The people as they would be drawn without this hook. */
  shown: readonly ScenePerson[];
  /** Members in an episode (coming in, leaving, bringing a folder): they have something else to do. */
  inEpisode: { has(id: string): boolean };
  /** The idle visits of this slot: the host looks at the visitor. */
  visits: readonly IdleAction[];
  /** The clock of `visits`. */
  clock: { now(): number };
  /** False with reduced motion, a hidden view or the lowest picture quality: nobody moves; sweat still shows. */
  enabled: boolean;
}

interface Hold { spot: Spot; until: number }
interface Track { members: readonly OfficeMember[]; places: ReadonlyMap<string, Spot>; holds: ReadonlyMap<string, Hold> }

const placesOf = (people: readonly ScenePerson[]) => new Map(people.map(p => [p.id, p.spot]));

export function useGestures({ members, people, shown, inEpisode, visits, clock, enabled }: GestureInput): readonly ScenePerson[] {
  // Who just finished keeps their place for the gesture. Derived during render, like the episodes: an effect would
  // come after the person has already set off.
  const [track, setTrack] = useState<Track>(() => ({ members, places: placesOf(people), holds: new Map() }));
  if (track.members !== members) {
    const t = clock.now();
    const holds = new Map([...track.holds].filter(([, h]) => h.until > t));
    if (enabled) {
      for (const [id, ms] of doneHolds(doneBetween(track.members, members).map(d => d.id))) {
        const spot = track.places.get(id);
        if (spot) holds.set(id, { spot, until: t + ms });
      }
    }
    setTrack({ members, places: placesOf(people), holds });
  }
  useEffect(() => {
    if (track.holds.size === 0) return;
    const next = Math.min(...[...track.holds.values()].map(h => h.until));
    const timer = window.setTimeout(() => setTrack(tr => {
      const t = clock.now();
      return { ...tr, holds: new Map([...tr.holds].filter(([, h]) => h.until > t)) };
    }), Math.max(0, next - clock.now()) + 5);
    return () => window.clearTimeout(timer);
  }, [track.holds, clock]);

  const now = useRef({ people, members, inEpisode });
  useEffect(() => { now.current = { people, members, inEpisode }; });

  // News: done, back to work on it, failed, somebody came in.
  const seen = useRef<readonly OfficeMember[] | null>(null);
  const lookedUp = useRef(-Infinity);
  useEffect(() => {
    const before = seen.current;
    seen.current = members;
    if (!before || before === members || !enabled) return;
    const done = doneBetween(before, members).filter(d => !inEpisode.has(d.id));
    const threads = new Map(before.map(m => [m.id, m.threadId ?? '']));
    const holds = doneHolds(done.map(d => d.id));
    [...holds.keys()].forEach((id, i) => playGesture(id, { gesture: doneGesture(id, threads.get(id) ?? ''), delay: 0.1 + (i * DONE_STEP_MS) / 1000 }));
    const started = startedBetween(before, members);
    // After the head shake (useIdleMotion), and after walking back to the desk.
    started.rework.forEach((id, i) => playGesture(id, { gesture: 'sleeves', delay: 0.2 + i * 0.4 }));
    const news = started.failed[0] ?? done[0]?.id ?? started.arrived[0];
    const t = clock.now();
    if (news && t - lookedUp.current >= AUDIENCE_GAP_MS) {
      lookedUp.current = t;
      const busy = new Set([...done.map(d => d.id), ...started.rework, ...started.failed, ...members.filter(m => m.phase === 'failed' || inEpisode.has(m.id)).map(m => m.id)]);
      audienceOf(news, placesOf(people), busy).forEach((id, i) => playGesture(id, { gesture: 'glance', at: { id: news }, delay: 0.35 + i * 0.3 }));
    }
    // `people` and `inEpisode` belong to the same render as `members`.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [members, enabled]);

  // Payday without a rework: a hop after the nod (ui/CoinFloat.tsx), one after the other.
  useEffect(() => {
    if (!enabled) return;
    return subscribeLedgerAppended(news => {
      cleanPaydays(news.entries).slice(0, MAX_HOPS).forEach((id, i) => playGesture(id, { gesture: 'hop', delay: 0.2 + i * 0.35 }));
    });
  }, [enabled]);

  // What lasts: once per slot, the waves and looks of that slot.
  const waiting = members.some(m => m.activity === 'waitingUser' || (m.activity === 'waitingColleague' && m.waitingForId));
  useEffect(() => {
    if (!enabled || !waiting) return;
    let timers: number[] = [];
    const slot = () => {
      const t = Date.now();
      const s = cueSlot(t);
      timers = lastingCues(now.current.members, s).filter(c => c.at >= t).map(c => window.setTimeout(() => {
        const state = now.current.members.find(m => m.id === c.id);
        // Still waiting when their turn comes?
        if (!state || now.current.inEpisode.has(c.id) || state.activity !== (c.gesture === 'wave' ? 'waitingUser' : 'waitingColleague')) return;
        playGesture(c.id, { gesture: c.gesture, at: c.to ? { id: c.to } : 'user' });
      }, c.at - t));
      timers.push(window.setTimeout(slot, (s + 1) * CUE_SLOT_MS - t + 5));
    };
    slot();
    return () => { for (const t of timers) window.clearTimeout(t); };
  }, [enabled, waiting]);

  // Somebody drops by: the host looks round to them when they have arrived.
  const visitKey = visits.filter(v => v.visiting).map(v => `${v.id}>${v.visiting}@${v.arrive}`).join('|');
  useEffect(() => {
    if (!enabled || !visitKey) return;
    const t = clock.now();
    const timers = visits.flatMap(v => (v.visiting && v.arrive >= t
      ? [window.setTimeout(() => playGesture(v.visiting!, { gesture: 'glance', at: { id: v.id }, delay: 0.2 }), v.arrive - t)] : []));
    return () => { for (const x of timers) window.clearTimeout(x); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [visitKey, enabled, clock]);

  // Test switch (logic/gestureCues.ts cuesOverride).
  const [forced] = useState(() => (typeof window === 'undefined' ? [] : cuesOverride(window)));
  const [forcedSweat, setForcedSweat] = useState<ReadonlySet<string>>(new Set());
  useEffect(() => {
    const timers = forced.map(f => window.setTimeout(() => {
      if (f.cue === 'sweat') setForcedSweat(s => new Set([...s, f.id]));
      else playGesture(f.id, { gesture: f.cue, at: f.to ? { id: f.to } : f.cue === 'wave' ? 'user' : undefined });
    }, f.afterMs));
    return () => { for (const t of timers) window.clearTimeout(t); };
  }, [forced]);

  return useMemo(() => {
    const failed = new Set([...members.filter(m => m.phase === 'failed').map(m => m.id), ...forcedSweat]);
    const held = (id: string) => (enabled && !inEpisode.has(id) ? track.holds.get(id) : undefined);
    if (!shown.some(p => failed.has(p.id) || held(p.id))) return shown;
    return shown.map(p => {
      const hold = held(p.id);
      if (!hold && !failed.has(p.id)) return p;
      return { ...p, ...(hold ? { spot: hold.spot, working: false } : {}), ...(failed.has(p.id) ? { sweating: true } : {}) };
    });
    // `inEpisode` is rebuilt each render; `shown` changes whenever it really does.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [shown, members, forcedSweat, track.holds, enabled]);
}
