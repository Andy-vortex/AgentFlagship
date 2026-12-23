// Feeds the idle schedule (logic/idle.ts) into the scene: resting people get a different spot while an
// idle action runs, and Person walks there and back by itself. Also starts the head shake when a member
// enters rework or fails (design 2.3). Wakes up only at the moments the schedule changes (a timer, not a
// render loop), and hands back the very same `people` array when nothing changes, so a still office
// renders nothing. Also says when the door leaf stands open (block WU6b: somebody comes in or goes out).
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { arrivedNow, doorOpenAt, doorOverride, episodeEnd, episodeOverride, episodesBetween, handoffArrival, keepWaiting, nextEpisodeChange, shownEpisodeViews, type Episode } from '../logic/handoff.ts';
import { idlePlan, idleTargets, nextIdleChange, type IdleMember } from '../logic/idle.ts';
import type { Spot } from '../logic/layout.ts';
import type { OfficeMember } from '../logic/members.ts';
import type { OfficePlan } from '../logic/officePlan.ts';
import type { ScenePerson } from '../scene/OfficeCanvas';
import { CLIPS, emoteForPhaseChange, isOnTheWay, onArrival, playEmote } from '../scene/personMotion';

/**
 * Test-only: a whole number of milliseconds on `window.__AO_OFFICE3D_IDLE_CLOCK__`, set before the view
 * opens, starts the idle schedule's clock at that time (it then runs at real speed) and skips the warm-up,
 * so a browser check can see an idle walk without waiting minutes. Same kind of page global as the light
 * clock; nothing from the kernel, storage or the URL is read into it. Unset, the schedule runs on Date.now().
 */
export function idleClockOverride(globalObject: unknown): number | null {
  const v = (globalObject as { __AO_OFFICE3D_IDLE_CLOCK__?: unknown } | undefined)?.__AO_OFFICE3D_IDLE_CLOCK__;
  return typeof v === 'number' && Number.isInteger(v) && v >= 0 ? v : null;
}

/**
 * The idle schedule's clock and, with it, since when each member has been resting in this view (for the
 * warm-up). Kept outside React state: it only ever records first sightings, never causes a render.
 */
class IdleClock {
  readonly fixed: boolean;
  private readonly base: number | null;
  private readonly t0: number;
  private readonly since = new Map<string, number>();

  constructor(base: number | null) {
    this.base = base;
    this.fixed = base !== null;
    this.t0 = performance.now();
  }

  now(): number {
    return this.base === null ? Date.now() : this.base + Math.round(performance.now() - this.t0);
  }

  /** Records first sightings of resting members, forgets the others; returns the warm-up start per id. */
  restingSince(resting: ReadonlySet<string>): ReadonlyMap<string, number> {
    const t = this.now();
    for (const id of [...this.since.keys()]) if (!resting.has(id)) this.since.delete(id);
    for (const id of resting) if (!this.since.has(id)) this.since.set(id, t);
    return new Map(this.since);
  }
}

function targetsKey(targets: ReadonlyMap<string, Spot>): string {
  return [...targets].map(([id, s]) => `${id}@${s.x},${s.z}`).join('|');
}

interface EpisodeTrack {
  /** The members the episodes were last derived from (null before the first snapshot). */
  members: readonly OfficeMember[] | null;
  /** Places of the members at that moment, including the last place of members who are leaving. */
  places: ReadonlyMap<string, Spot>;
  /** Members who are leaving, as they were last drawn. */
  ghosts: ReadonlyMap<string, ScenePerson>;
  episodes: readonly Episode[];
  /** Everyone drawn when the episodes were last derived. */
  lastPeople: ReadonlyMap<string, ScenePerson>;
}

export interface IdleOptions {
  /** False with reduced motion, a hidden view or the lowest picture quality. */
  enabled: boolean;
}

export interface IdleMotion {
  /** The people as the scene draws them now (the same array as `people` while nothing moves). */
  people: readonly ScenePerson[];
  /** The door leaf stands open (block WU6b); always false with motion off. */
  doorOpen: boolean;
}

export function useIdleMotion(
  people: readonly ScenePerson[],
  members: readonly OfficeMember[],
  plan: OfficePlan,
  { enabled }: IdleOptions,
): IdleMotion {
  const [clock] = useState(() => new IdleClock(typeof window === 'undefined' ? null : idleClockOverride(window)));
  const [now, setNow] = useState(() => clock.now());

  const idleMembers = useMemo<IdleMember[]>(() => {
    const byId = new Map(members.map(m => [m.id, m]));
    const inView = people.flatMap(p => {
      const m = byId.get(p.id);
      return m ? [{ p, m }] : [];
    });
    const since = clock.restingSince(new Set(inView.filter(({ m }) => m.activity === 'resting' && !m.phase).map(({ p }) => p.id)));
    return inView.map(({ p, m }) => ({
      id: p.id, activity: m.activity, phase: m.phase, spot: p.spot, restingSince: clock.fixed ? undefined : since.get(p.id),
    }));
  }, [people, members, clock]);

  // Episodes (logic/handoff.ts): coming in, leaving, handing a folder over. Derived from each change of
  // `members` during render (the "adjust state when a prop changes" pattern), so no effect sets state.
  const [track, setTrack] = useState<EpisodeTrack>(() => ({ members: null, lastPeople: new Map(), places: new Map(), ghosts: new Map(), episodes: [] }));
  if (track.members !== members) {
    const t = clock.now();
    // The last look of everyone drawn so far; a leaving member is no longer laid out, so this is where they were.
    const previous = new Map([...track.ghosts, ...track.lastPeople]);
    const places = new Map(people.map(p => [p.id, p.spot]));
    for (const [id, p] of previous) if (!places.has(id)) places.set(id, p.spot);
    const live = keepWaiting(track.episodes, t, places, isOnTheWay).filter(e => t < episodeEnd(e, places));
    const fresh = enabled
      ? episodesBetween(track.members, members, t, new Set(live.map(e => e.id)), live.filter(e => e.kind === 'handoff').length)
      : [];
    const episodes = [...live, ...fresh];
    // Drawn walking out: members with a running leave episode who are no longer laid out.
    const ghosts = new Map([...previous].filter(([id]) => !people.some(p => p.id === id)
      && episodes.some(e => e.kind === 'leave' && e.id === id)));
    setTrack({ members, lastPeople: new Map(people.map(p => [p.id, p])), places, ghosts, episodes });
    if (fresh.length > 0) setNow(t);
  }
  // Time goes on: whoever should be there by now and is not is waited for, so nobody vanishes or hands over half way.
  const goOn = useCallback((t: number) => {
    setTrack(tr => {
      const episodes = keepWaiting(tr.episodes, t, tr.places, isOnTheWay);
      return episodes === tr.episodes ? tr : { ...tr, episodes };
    });
    setNow(t);
  }, []);
  const waiting = enabled && track.episodes.length > 0;
  useEffect(() => {
    if (!waiting) return;
    return onArrival(id => {
      const t = clock.now();
      setTrack(tr => {
        const episodes = arrivedNow(tr.episodes, t, tr.places, id);
        return episodes === tr.episodes ? tr : { ...tr, episodes };
      });
      goOn(t);
    });
  }, [waiting, clock, goOn]);
  // Motion back on: read the clock at once, so an episode that ran on meanwhile is drawn where it is now (or not at
  // all once it is over), not where it was when motion stopped (block WU6b).
  const [motionOn, setMotionOn] = useState(enabled);
  if (motionOn !== enabled) {
    setMotionOn(enabled);
    if (enabled) setNow(clock.now());
    // Everybody was put back meanwhile: nobody is waited for at a moment that has passed.
    const t = clock.now();
    setTrack(tr => ({ ...tr, episodes: keepWaiting(tr.episodes, t, tr.places, () => false) }));
  }
  // With motion off nobody is held by an episode and leaving members are gone (block WU6b).
  const views = shownEpisodeViews(enabled, track.episodes, now, track.places, plan);
  const doorOpen = enabled && doorOpenAt(track.episodes, now, track.places, plan);

  const schedule = useMemo(() => idlePlan({ now, plan, members: idleMembers, enabled }), [now, plan, idleMembers, enabled]);
  const targets = idleTargets(schedule, now);
  const key = targetsKey(targets);

  // Wake up at the next change of the schedule (or the next slot), never in between, and re-render only
  // when somebody's target really changes (a slot with nothing in it renders nothing). Also checks right
  // away after any change of the members, so `now` is never stale for long.
  useEffect(() => {
    if (!enabled) return;
    let timer = 0;
    const targetsAt = (t: number) => targetsKey(idleTargets(idlePlan({ now: t, plan, members: idleMembers, enabled }), t));
    const check = () => {
      const t = clock.now();
      if (targetsAt(t) !== key) {
        goOn(t);
        return;
      }
      const next = nextIdleChange(idlePlan({ now: t, plan, members: idleMembers, enabled }), t);
      timer = window.setTimeout(check, Math.max(0, next - clock.now()) + 5);
    };
    timer = window.setTimeout(check, 0);
    return () => window.clearTimeout(timer);
  }, [key, plan, idleMembers, enabled, clock, goOn]);

  // Test switches (logic/handoff.ts episodeOverride, doorOverride): hand-overs and people walking out through the
  // door, started a fixed time after the view mounts.
  const [forced] = useState(() => (typeof window === 'undefined' ? [] : [
    ...episodeOverride(window).map(f => ({ ...f, make: (start: number): Episode => ({ kind: 'handoff', id: f.id, to: f.to, start }) })),
    ...doorOverride(window).map(f => ({ ...f, make: (start: number): Episode => ({ kind: 'leave', id: f.id, start }) })),
  ]));
  useEffect(() => {
    if (!enabled || forced.length === 0) return;
    const timers = forced.map(f => window.setTimeout(() => {
      const t = clock.now();
      setTrack(tr => (tr.episodes.some(e => e.id === f.id) ? tr : { ...tr, episodes: [...tr.episodes, f.make(t)] }));
      setNow(t);
    }, f.afterMs));
    return () => { for (const t of timers) window.clearTimeout(t); };
  }, [forced, enabled, clock]);

  // Wake up when an episode step changes; the gestures of an episode (a wave at the door, picking the folder
  // up, handing it over and the colleague's nod) are played at their moments.
  const playedEmotes = useRef<Set<string>>(new Set());
  useEffect(() => {
    const active = new Set(track.episodes.map(e => `${e.kind}:${e.id}:${e.start}:`));
    for (const k of [...playedEmotes.current]) {
      const sep = k.lastIndexOf(':');
      if (sep < 0 || !active.has(k.slice(0, sep + 1))) playedEmotes.current.delete(k);
    }
    if (!enabled || track.episodes.length === 0) return;
    const playOnce = (e: Episode, who: string, emote: typeof CLIPS.wave | typeof CLIPS.pickUp | typeof CLIPS.yes) => {
      const k = `${e.kind}:${e.id}:${e.start}:${emote}`;
      if (playedEmotes.current.has(k)) return;
      playedEmotes.current.add(k);
      playEmote(who, emote);
    };
    const timers: number[] = [];
    const t0 = clock.now();
    const next = nextEpisodeChange(track.episodes, t0, track.places, plan);
    if (next !== null) timers.push(window.setTimeout(() => goOn(clock.now()), Math.max(0, next - t0) + 5));
    for (const e of track.episodes) {
      if (e.start + 50 >= t0 && e.start <= t0) {
        if (e.kind === 'enter') playOnce(e, e.id, CLIPS.wave);
        if (e.kind === 'handoff') playOnce(e, e.id, CLIPS.pickUp);
      }
      if (e.kind === 'handoff') {
        const arrive = handoffArrival(e, track.places);
        if (arrive !== null) {
          const onArrive = () => {
            // Not there yet: once they are, the episode says so and this runs again.
            if (isOnTheWay(e.id)) return;
            playOnce(e, e.id, CLIPS.wave);
            playOnce(e, e.to, CLIPS.yes);
          };
          if (arrive > t0) timers.push(window.setTimeout(onArrive, arrive - t0));
          else if (arrive + 200 >= t0) onArrive();
        }
      }
    }
    return () => { for (const t of timers) window.clearTimeout(t); };
  }, [track, now, enabled, plan, clock, goOn]);

  // Head shake on entering rework or failure; nothing on first sight or with motion off.
  const phases = useRef<Map<string, string | undefined> | null>(null);
  useEffect(() => {
    const before = phases.current;
    phases.current = new Map(members.map(m => [m.id, m.phase]));
    if (!before || !enabled) return;
    for (const m of members) {
      if (!before.has(m.id)) continue;
      const emote = emoteForPhaseChange(before.get(m.id), m.phase);
      if (emote) playEmote(m.id, emote);
    }
  }, [members, enabled]);

  const viewKey = [...views].map(([id, v]) => `${id}@${v.spot.x},${v.spot.z}${v.carrying ? '+' : ''}`).join('|');
  const shown = useMemo(() => {
    if (targets.size === 0 && views.size === 0) return people;
    const out = people.map(p => {
      const v = views.get(p.id);
      if (v) return { ...p, spot: v.spot, working: false, carrying: v.carrying };
      const spot = targets.get(p.id);
      return spot ? { ...p, spot, working: false } : p;
    });
    // Leaving members are drawn walking to the door until their episode ends.
    for (const [id, ghost] of track.ghosts) {
      const v = views.get(id);
      if (v && !out.some(p => p.id === id)) out.push({ ...ghost, spot: v.spot, working: false });
    }
    return out;
    // `targets` and `views` are rebuilt each render; `key` and `viewKey` say when they really changed.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [people, key, viewKey, track.ghosts]);
  return { people: shown, doorOpen };
}
