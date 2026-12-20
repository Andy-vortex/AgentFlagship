// Feeds the idle schedule (logic/idle.ts) into the scene: resting people get a different spot while an
// idle action runs, and Person walks there and back by itself. Also starts the head shake when a member
// enters rework or fails (design 2.3). Wakes up only at the moments the schedule changes (a timer, not a
// render loop), and hands back the very same `people` array when nothing changes, so a still office
// renders nothing.
import { useEffect, useMemo, useRef, useState } from 'react';
import { idlePlan, idleTargets, nextIdleChange, type IdleMember } from '../logic/idle.ts';
import type { Spot } from '../logic/layout.ts';
import type { OfficeMember } from '../logic/members.ts';
import type { OfficePlan } from '../logic/officePlan.ts';
import type { ScenePerson } from '../scene/OfficeCanvas';
import { emoteForPhaseChange, playEmote } from '../scene/personMotion';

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

export interface IdleOptions {
  /** False with reduced motion, a hidden view or the lowest picture quality. */
  enabled: boolean;
}

export function useIdleMotion(
  people: readonly ScenePerson[],
  members: readonly OfficeMember[],
  plan: OfficePlan,
  { enabled }: IdleOptions,
): readonly ScenePerson[] {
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
        setNow(t);
        return;
      }
      const next = nextIdleChange(idlePlan({ now: t, plan, members: idleMembers, enabled }), t);
      timer = window.setTimeout(check, Math.max(0, next - clock.now()) + 5);
    };
    timer = window.setTimeout(check, 0);
    return () => window.clearTimeout(timer);
  }, [key, plan, idleMembers, enabled, clock]);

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

  return useMemo(() => {
    if (targets.size === 0) return people;
    return people.map(p => {
      const spot = targets.get(p.id);
      return spot ? { ...p, spot, working: false } : p;
    });
    // `targets` is rebuilt each render; `key` says when it really changed.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [people, key]);
}
