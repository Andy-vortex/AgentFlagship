// Feeds the idle schedule (logic/idle.ts, and the day around it: logic/routine.ts) into the scene: resting people get
// a different spot, a pose and something to hold while an idle action runs, and Person walks there and back by itself. Also starts the head shake when a member
// enters rework or fails (design 2.3). Wakes up only at the moments the schedule changes (a timer, not a
// render loop), and hands back the very same `people` array when nothing changes, so a still office
// renders nothing. Also says when the door leaf stands open (block WU6b: somebody comes in or goes out).
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { MemberAid } from '@agent-office/shared';
import { arrivedNow, doorOpenAt, doorOverride, episodeEnd, episodeOverride, episodesBetween, handoffArrival, keepWaiting, nextEpisodeChange, PRINT_MS, shownEpisodeViews, stopArrival, withStops, type Episode } from '../logic/handoff.ts';
import type { HabitId } from '../logic/habits.ts';
import type { Spot } from '../logic/layout.ts';
import { clockOverride } from '../logic/lighting.ts';
import { benchOverride } from '../logic/demoTeam.ts';
import { routineAt, type RoutineGesture, type RoutineInput, type RoutineMember, type RoutineProp, type RoutineView } from '../logic/routine.ts';
import { ForwardClock, RoutineLog } from '../logic/routineLog.ts';
import { isHalted, type OfficeMember } from '../logic/members.ts';
import type { OfficePlan } from '../logic/officePlan.ts';
import type { ScenePerson } from '../scene/OfficeCanvas';
import { CLIPS, emoteForPhaseChange, isOnTheWay, onArrival, playEmote, type Emote } from '../scene/personMotion';
import { useGestures } from './useGestures';

/**
 * Test-only: a whole number of milliseconds on `window.__AO_OFFICE3D_IDLE_CLOCK__`, set before the view
 * opens, starts the idle schedule's clock at that time (it then runs at real speed) and skips the warm-up,
 * so a browser check can see an idle walk without waiting minutes. Same kind of page global as the light
 * clock; nothing from the kernel, storage or the URL is read into it. Unset, the schedule runs on Date.now(), except that it never goes back (logic/routineLog.ts).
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
  private readonly system = new ForwardClock(Date.now);
  private readonly base: number | null;
  private readonly t0: number;
  private readonly since = new Map<string, number>();
  private readonly working = new Map<string, number>();
  /** Light fixed to an hour of the day by the page switch: the day began this long before the clock's start. */
  private readonly fixedDay: number | null;
  private checked: number;

  /** Benchmark mode (__AO_OFFICE3D_BENCH__): the clock stands still, so every frame has the same people in the same places. */
  readonly still: boolean;
  /** What is under way, so nobody is called back because somebody else got work; none on a clock that stands still. */
  readonly log: RoutineLog | undefined;

  constructor(base: number | null, minutes: number | null, still = false) {
    this.base = base;
    this.still = still;
    this.fixed = base !== null;
    this.log = still ? undefined : new RoutineLog(this.fixed);
    this.t0 = performance.now();
    const t = this.now();
    this.checked = t;
    this.fixedDay = minutes === null ? null : t - minutes * 60_000;
  }

  /** The last local midnight before `t`. */
  dayStart(t: number): number {
    return this.fixedDay ?? this.system.dayStart(t);
  }

  now(): number {
    return this.base === null ? this.system.now() : this.still ? this.base : this.base + Math.round(performance.now() - this.t0);
  }

  /** The last moment the schedule was checked at. */
  last(): number {
    return this.checked;
  }

  mark(t: number): number {
    if (t > this.checked) this.checked = t;
    return t;
  }

  /** Records first sightings of resting members, forgets the others; returns the warm-up start per id. */
  restingSince(resting: ReadonlySet<string>): ReadonlyMap<string, number> {
    return this.track(this.since, resting);
  }

  /** The same for members at work without a break (the stretch of logic/routine.ts). */
  workingSince(working: ReadonlySet<string>): ReadonlyMap<string, number> {
    return this.track(this.working, working);
  }

  private track(since: Map<string, number>, now: ReadonlySet<string>): ReadonlyMap<string, number> {
    const t = this.now();
    for (const id of [...since.keys()]) if (!now.has(id)) since.delete(id);
    for (const id of now) if (!since.has(id)) since.set(id, t);
    return new Map(since);
  }
}

const GESTURE_CLIP: Readonly<Record<RoutineGesture, Emote>> = { reach: CLIPS.wave, pick: CLIPS.pickUp, nod: CLIPS.yes };

/** What is in the hand on the way to where it is used; the other things are taken up there. */
const CARRIED: Readonly<Partial<Record<RoutineProp, RoutineProp>>> = { cup: 'cup', can: 'can', pour: 'can' };

export const routineKey = (view: Pick<RoutineView, 'spots' | 'acts' | 'props'>): string =>
  JSON.stringify([[...view.spots], [...view.acts], [...view.props]]);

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
  /** What each member likes to do while resting (logic/habits.ts), and their own desk. */
  habits: ReadonlyMap<string, HabitId>;
  desks: ReadonlyMap<string, Spot>;
  /** A pet is out in the office (hooks/usePetsOut.ts). */
  pets: boolean;
  /** Who uses which aid (hooks/useMemberProfile.ts useAids). */
  aids: ReadonlyMap<string, MemberAid>;
}

export interface IdleMotion {
  /** The people as the scene draws them now (the same array as `people` while nothing moves). */
  people: readonly ScenePerson[];
  /** The door leaf stands open (block WU6b); always false with motion off. */
  doorOpen: boolean;
  /** Whose desk chair is rolled back (hooks/useGestures.ts, block SW-F). */
  chairsBack: readonly string[];
}

export function useIdleMotion(
  people: readonly ScenePerson[],
  members: readonly OfficeMember[],
  plan: OfficePlan,
  { enabled, habits, desks, pets, aids }: IdleOptions,
): IdleMotion {
  const [clock] = useState(() => (typeof window === 'undefined' ? new IdleClock(null, null) : new IdleClock(idleClockOverride(window), clockOverride(window), benchOverride(window))));
  const [now, setNow] = useState(() => clock.last());

  const idleMembers = useMemo<RoutineMember[]>(() => {
    const byId = new Map(members.map(m => [m.id, m]));
    const inView = people.flatMap(p => {
      const m = byId.get(p.id);
      return m ? [{ p, m }] : [];
    });
    const since = clock.restingSince(new Set(inView.filter(({ m }) => m.activity === 'resting' && !m.phase).map(({ p }) => p.id)));
    const working = clock.workingSince(new Set(inView.filter(({ m }) => m.activity === 'working').map(({ p }) => p.id)));
    return inView.map(({ p, m }) => ({
      id: p.id, activity: m.activity, phase: m.phase, spot: p.spot, restingSince: clock.fixed ? undefined : since.get(p.id),
      workingSince: working.get(p.id), habit: habits.get(p.id) ?? 'chatty', desk: desks.get(p.id), aid: aids.get(p.id),
    }));
  }, [people, members, clock, habits, desks, aids]);

  // Episodes (logic/handoff.ts): coming in, leaving, handing a folder over. Derived from each change of
  // `members` during render (the "adjust state when a prop changes" pattern), so no effect sets state.
  const [track, setTrack] = useState<EpisodeTrack>(() => ({ members: null, lastPeople: new Map(), places: new Map(), ghosts: new Map(), episodes: [] }));
  if (track.members !== members) {
    const t = clock.mark(clock.now());
    // The last look of everyone drawn so far; a leaving member is no longer laid out, so this is where they were.
    const previous = new Map([...track.ghosts, ...track.lastPeople]);
    const places = new Map(people.map(p => [p.id, p.spot]));
    for (const [id, p] of previous) if (!places.has(id)) places.set(id, p.spot);
    const live = keepWaiting(track.episodes, t, places, isOnTheWay, plan).filter(e => t < episodeEnd(e, places, plan));
    const fresh = enabled
      ? withStops(episodesBetween(track.members, members, t, new Set(live.map(e => e.id)), live.filter(e => e.kind === 'handoff').length), live, plan)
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
    clock.mark(t);
    setTrack(tr => {
      const episodes = keepWaiting(tr.episodes, t, tr.places, isOnTheWay, plan);
      return episodes === tr.episodes ? tr : { ...tr, episodes };
    });
    setNow(t);
  }, [plan, clock]);
  const waiting = enabled && track.episodes.length > 0;
  useEffect(() => {
    if (!waiting) return;
    return onArrival(id => {
      const t = clock.mark(clock.now());
      setTrack(tr => {
        const episodes = arrivedNow(tr.episodes, t, tr.places, id, plan);
        return episodes === tr.episodes ? tr : { ...tr, episodes };
      });
      goOn(t);
    });
  }, [waiting, clock, goOn, plan]);
  // Motion back on: read the clock at once, so an episode that ran on meanwhile is drawn where it is now (or not at
  // all once it is over), not where it was when motion stopped (block WU6b).
  const [motionOn, setMotionOn] = useState(enabled);
  if (motionOn !== enabled) {
    setMotionOn(enabled);
    if (enabled) setNow(clock.now());
    // Everybody was put back meanwhile: nobody is waited for at a moment that has passed.
    const t = clock.mark(clock.now());
    setTrack(tr => ({ ...tr, episodes: keepWaiting(tr.episodes, t, tr.places, () => false, plan) }));
  }
  // With motion off nobody is held by an episode and leaving members are gone (block WU6b).
  const views = shownEpisodeViews(enabled, track.episodes, now, track.places, plan);
  const doorOpen = enabled && doorOpenAt(track.episodes, now, track.places, plan);

  const routine = useCallback((t: number): RoutineInput => ({ now: t, plan, members: idleMembers, enabled: enabled && (clock.fixed || !clock.still), dayStart: clock.dayStart(t), pets }), [plan, idleMembers, enabled, clock, pets]);
  const at = Math.max(now, clock.last());
  const schedule = useMemo(() => routineAt(routine(at), clock.log), [routine, at, clock]);
  const { spots: targets, acts, props } = schedule;
  const key = useMemo(() => routineKey(schedule), [schedule]);
  // What the routine has them do somewhere begins when they are there, however long the way took (a wheelchair that goes
  // round others): until then nobody sleeps, reads or waters. Their arrival draws the picture anew.
  const late = [...acts.keys()].filter(isOnTheWay).join('|');
  useEffect(() => {
    if (!late) return;
    const ids = new Set(late.split('|'));
    const again = () => setNow(clock.mark(clock.now()));
    // Somebody may have got there since the picture was made.
    const timer = [...ids].every(isOnTheWay) ? 0 : window.setTimeout(again, 0);
    const off = onArrival(id => { if (ids.has(id)) again(); });
    return () => {
      window.clearTimeout(timer);
      off();
    };
  }, [late, clock]);

  // Wake up at the next change of the schedule (or the next slot), never in between, and re-render only
  // when somebody's target really changes (a slot with nothing in it renders nothing). Also checks right
  // away after any change of the members, so `now` is never stale for long.
  useEffect(() => {
    if (!enabled) return;
    let timer = 0;
    // The gestures of whatever goes on now (reaching for the kettle, bending down to the bowls), each at its moment.
    const beats = new Map<string, number>();
    const late: Array<() => void> = [];
    // Nobody waters the flowers from half way: who is still on their way does it when they are there.
    const whenThere = (id: string, play: () => void) => {
      if (!isOnTheWay(id)) return play();
      const off = onArrival(who => {
        if (who !== id) return;
        off();
        play();
      });
      late.push(off);
    };
    const check = () => {
      const t = clock.mark(clock.now());
      const view = routineAt(routine(t), clock.log);
      if (routineKey(view) !== key) {
        goOn(t);
        return;
      }
      for (const b of view.beats) {
        const k = `${b.id}@${b.at}`;
        if (!beats.has(k)) beats.set(k, window.setTimeout(() => whenThere(b.id, () => playEmote(b.id, GESTURE_CLIP[b.gesture])), b.at - t));
      }
      timer = window.setTimeout(check, Math.max(0, view.next - clock.now()) + 5);
    };
    timer = window.setTimeout(check, 0);
    return () => {
      window.clearTimeout(timer);
      for (const id of beats.values()) window.clearTimeout(id);
      for (const off of late) off();
    };
  }, [key, routine, enabled, clock, goOn]);

  // Test switches (logic/handoff.ts episodeOverride, doorOverride): hand-overs and people walking out through the
  // door, started a fixed time after the view mounts.
  const planRef = useRef(plan);
  useEffect(() => { planRef.current = plan; }, [plan]);
  const [forced] = useState(() => (typeof window === 'undefined' ? [] : [
    ...episodeOverride(window).map(f => ({ ...f, make: (start: number): Episode => ({ kind: 'handoff', id: f.id, to: f.to, start }) })),
    ...doorOverride(window).map(f => ({ ...f, make: (start: number): Episode => ({ kind: 'leave', id: f.id, start }) })),
  ]));
  useEffect(() => {
    if (!enabled || forced.length === 0) return;
    const timers = forced.map(f => window.setTimeout(() => {
      const t = clock.mark(clock.now());
      setTrack(tr => (tr.episodes.some(e => e.id === f.id) ? tr : { ...tr, episodes: [...tr.episodes, ...withStops([f.make(t)], tr.episodes, planRef.current)] }));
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
    const playOnce = (e: Episode, who: string, emote: typeof CLIPS.wave | typeof CLIPS.pickUp | typeof CLIPS.yes, step = '') => {
      const k = `${e.kind}:${e.id}:${e.start}:${emote}${step}`;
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
        if (e.kind === 'handoff' && !e.via) playOnce(e, e.id, CLIPS.pickUp);
      }
      // At the printer the paper is taken out, at the front desk a hand goes up.
      const stopAt = stopArrival(e, track.places, plan);
      if (stopAt !== null) {
        const at = stopAt + (e.kind === 'enter' ? 300 : PRINT_MS / 3);
        const step = e.kind === 'enter' ? 'desk' : 'printer';
        // Not there yet: once they are, the episode says so and this runs again.
        const stop = () => { if (!isOnTheWay(e.id)) playOnce(e, e.id, CLIPS.wave, step); };
        if (at > t0) timers.push(window.setTimeout(stop, at - t0));
      }
      if (e.kind === 'handoff') {
        const arrive = handoffArrival(e, track.places);
        if (arrive !== null) {
          const onArrive = () => {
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
    // Going on after a pause is no new rework: whoever is halted keeps the step they were at.
    phases.current = new Map(members.map(m => [m.id, isHalted(m.activity) ? before?.get(m.id) : m.phase]));
    if (!before || !enabled) return;
    for (const m of members) {
      if (!before.has(m.id)) continue;
      const emote = emoteForPhaseChange(before.get(m.id), m.phase);
      if (emote) playEmote(m.id, emote);
    }
  }, [members, enabled]);

  const viewKey = [...views].map(([id, v]) => `${id}@${v.spot.x},${v.spot.z}${v.carrying ? '+' : ''}`).join('|');
  const shown = useMemo(() => {
    if (targets.size === 0 && acts.size === 0 && props.size === 0 && views.size === 0) return people;
    const out = people.map(p => {
      const v = views.get(p.id);
      if (v) return { ...p, spot: v.spot, working: false, carrying: v.carrying };
      const spot = targets.get(p.id);
      const going = acts.has(p.id) && late.split('|').includes(p.id);
      const act = going ? undefined : acts.get(p.id);
      const prop = going ? CARRIED[props.get(p.id) ?? 'book'] : props.get(p.id);
      return spot || act || prop ? { ...p, spot: spot ?? p.spot, working: p.working && !spot && !act, act, prop } : p;
    });
    // Leaving members are drawn walking to the door until their episode ends.
    for (const [id, ghost] of track.ghosts) {
      const v = views.get(id);
      if (v && !out.some(p => p.id === id)) out.push({ ...ghost, spot: v.spot, working: false });
    }
    return out;
    // `targets`, `acts`, `props` and `views` are rebuilt each render; `key` and `viewKey` say when they really changed.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [people, key, late, viewKey, track.ghosts]);
  // ---- SW-F: small gestures (hooks/useGestures.ts) ----
  const gesturing = useGestures({ members, people, shown, inEpisode: views, visits: schedule.actions, clock, desks: plan.desks, enabled });
  // ---- /SW-F ----
  return { ...gesturing, doorOpen };
}
