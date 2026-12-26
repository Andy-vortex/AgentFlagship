// Plays the small gestures of logic/gestureCues.ts on the people of the scene (block SW-F), and says who stays put for
// a moment after finishing a task and who sweats. Timers only at the moments something starts; the scene renders while
// a gesture runs and rests again after it.
import { useEffect, useMemo, useRef, useState } from 'react';
import { subscribeLedgerAppended } from '../../world/store.ts';
import type { IdleAction } from '../logic/idle.ts';
import type { Spot } from '../logic/layout.ts';
import { isHalted, type OfficeMember } from '../logic/members.ts';
import {
  AUDIENCE_GAP_MS, MAX_HOPS, chairsBack, cleanPaydays, cuesOverride, holdsAt, holdsBetween, newsCues, nextHoldChange, placesKept, sweatingOf, worriedOf, type Hold,
} from '../logic/gestureCues.ts';
import type { Vec2 } from '../logic/layout.ts';
import { WaitingCues, waitingGesture } from '../logic/waitingCues.ts';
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
  /** The desks of the hall, whose chairs roll. */
  desks: readonly Vec2[];
  /** False with reduced motion, a hidden view or the lowest picture quality: nobody moves; sweat still shows. */
  enabled: boolean;
}

export interface Gestures {
  /** The people as the scene draws them now (the same array as `shown` while nobody is different). */
  people: readonly ScenePerson[];
  /** Whose desk chair is rolled back: they got up for a gesture. The same array while nothing changes. */
  chairsBack: readonly string[];
}

interface Track { members: readonly OfficeMember[]; places: ReadonlyMap<string, Spot>; holds: ReadonlyMap<string, Hold>; /** The clock when `holds` was last looked at. */ now: number }

const NOBODY: readonly string[] = [];
/** Anywhere in the window: the user is there. */
const USER_SIGNS = ['pointermove', 'pointerdown', 'wheel', 'keydown'] as const;

const placesOf = (people: readonly ScenePerson[]) => new Map(people.map(p => [p.id, p.spot]));

export function useGestures({ members, people, shown, inEpisode, visits, clock, desks, enabled }: GestureInput): Gestures {
  // Who just finished, or begins once more, keeps their place for the gesture. Derived during render, like the episodes: an effect would
  // come after the person has already set off.
  const [track, setTrack] = useState<Track>(() => ({ members, places: placesOf(people), holds: new Map(), now: 0 }));
  if (track.members !== members) {
    const t = clock.now();
    // A task that stops takes whoever got up for it back to their place at once.
    const stopped = new Set(members.filter(m => isHalted(m.activity)).map(m => m.id));
    const fresh = enabled ? placesKept(holdsBetween(track.members, members), track.places, desks, t, new Set(people.filter(p => p.seatFixed).map(p => p.id))) : new Map<string, Hold>();
    setTrack({ members, places: placesOf(people), holds: new Map([...holdsAt(track.holds, t), ...fresh].filter(([id]) => !stopped.has(id))), now: t });
  }
  useEffect(() => {
    const next = nextHoldChange(track.holds, track.now);
    if (next === null) return;
    const timer = window.setTimeout(() => setTrack(tr => {
      const t = clock.now();
      return { ...tr, holds: holdsAt(tr.holds, t), now: t };
    }), Math.max(0, next - clock.now()) + 5);
    return () => window.clearTimeout(timer);
  }, [track.holds, track.now, clock]);

  const now = useRef({ people, members, inEpisode });
  useEffect(() => { now.current = { people, members, inEpisode }; });

  // News: done, back to work on it, failed, somebody came in.
  const seen = useRef<readonly OfficeMember[] | null>(null);
  const lookedUp = useRef(-Infinity);
  useEffect(() => {
    const before = seen.current;
    seen.current = members;
    if (!before || before === members || !enabled) return;
    const t = clock.now();
    const cues = newsCues(before, members, placesOf(people), inEpisode, t - lookedUp.current >= AUDIENCE_GAP_MS);
    if (cues.some(c => c.to)) lookedUp.current = t;
    for (const c of cues) playGesture(c.id, { gesture: c.gesture, at: c.to ? { id: c.to } : 'user', delay: c.delay });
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

  // What lasts: a burst of waves and looks now and then while somebody waits (logic/waitingCues.ts), rarer while the
  // user is away.
  const waiting = members.some(m => waitingGesture(m) !== null);
  const bursts = useRef<WaitingCues | null>(null);
  useEffect(() => {
    if (!enabled || !waiting) return;
    const cues = bursts.current ??= new WaitingCues({
      now: () => clock.now(),
      setTimer: (run, ms) => window.setTimeout(run, ms),
      clearTimer: timer => window.clearTimeout(timer),
      members: () => now.current.members,
      busy: id => now.current.inEpisode.has(id),
      play: c => { playGesture(c.id, { gesture: c.gesture, at: c.to ? { id: c.to } : 'user' }); },
    });
    cues.start();
    return () => cues.stop();
  }, [enabled, waiting, clock]);
  useEffect(() => {
    const here = () => bursts.current?.touched();
    for (const type of USER_SIGNS) window.addEventListener(type, here, { capture: true, passive: true });
    return () => { for (const type of USER_SIGNS) window.removeEventListener(type, here, { capture: true }); };
  }, []);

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
      else playGesture(f.id, { gesture: f.cue, at: f.to ? { id: f.to } : 'user' });
    }, f.afterMs));
    return () => { for (const t of timers) window.clearTimeout(t); };
  }, [forced]);

  const out = useMemo(() => {
    const sweating = sweatingOf(members, forcedSweat);
    const worried = worriedOf(members, forcedSweat);
    const held = (id: string) => {
      const hold = enabled && !inEpisode.has(id) ? track.holds.get(id) : undefined;
      return hold && hold.until > track.now ? hold : undefined;
    };
    if (!shown.some(p => worried.has(p.id) || held(p.id))) return shown;
    return shown.map(p => {
      const hold = held(p.id);
      if (!hold && !worried.has(p.id)) return p;
      return { ...p, ...(hold ? { spot: hold.spot, working: false } : {}), ...(worried.has(p.id) ? { worried: true } : {}), ...(sweating.has(p.id) ? { sweating: true } : {}) };
    });
    // `inEpisode` is rebuilt each render; `shown` changes whenever it really does.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [shown, members, forcedSweat, track.holds, track.now, enabled]);

  const chairKey = enabled ? chairsBack(track.holds, track.places, track.now).filter(id => !inEpisode.has(id)).join('|') : '';
  const chairs = useMemo(() => (chairKey ? chairKey.split('|') : NOBODY), [chairKey]);
  return { people: out, chairsBack: chairs };
}
