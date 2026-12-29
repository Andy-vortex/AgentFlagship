// What people do again and again while they wait (block SW-F, design 3.1 P5 and P6): a wave to the user, an
// embarrassed look up from somebody whose work went wrong, a look round at the colleague one waits for. It comes in
// bursts: everybody whose turn it is moves within BURST_MS, then nobody does for the rest of CUE_GAP_MS, so an office in
// which somebody waits is still most of the time and draws nothing (a laptop on battery stays cool). With the user away
// the bursts are AWAY_GAP_MS apart; back at the mouse or keyboard, the next one comes soon.
// No React, no three; the clock and the timers are handed in. Covered by test/office3d/waitingCues.test.ts.
import type { Gesture } from '../scene/gestures.ts';
import { idleHash } from './idle.ts';
import type { OfficeMember } from './members.ts';

/** From one burst to the next. */
export const CUE_GAP_MS = 60_000;
/** No mouse, wheel, touch or key for this long: the user is away. */
export const AWAY_AFTER_MS = 120_000;
/** From one burst to the next while the user is away. */
export const AWAY_GAP_MS = 240_000;
/** The first burst comes this long after somebody began to wait: they have walked to their place by then. */
export const FIRST_CUE_MS = 6000;
/** A burst that is due already (the user has just come back) starts this much later. */
const SOON_MS = 500;
/** All gestures of a burst are over this long after it began. */
export const BURST_MS = 3400;
export const MAX_WAVING = 2;
export const MAX_LOOKING = 3;
/** Within a burst: the second wave, and the looks in between, so that no two people start together. */
const WAVE_STEP_MS = 500;
const LOOK_START_MS = 150;
const LOOK_STEP_MS = 300;

export type WaitingMember = Pick<OfficeMember, 'id' | 'activity' | 'phase' | 'waitingForId'>;

export interface WaitingCue {
  id: string;
  gesture: Extract<Gesture, 'wave' | 'sorry' | 'glance'>;
  /** Whom they look at (glance). */
  to?: string;
  /** ms after the burst began. */
  after: number;
}

/** What somebody who waits does; null: they do not wait. Whoever failed does not wave as if all were well. */
export function waitingGesture(m: WaitingMember): Pick<WaitingCue, 'gesture' | 'to'> | null {
  if (m.activity === 'waitingUser') return { gesture: m.phase === 'failed' ? 'sorry' : 'wave' };
  if (m.activity === 'waitingColleague' && m.waitingForId) return { gesture: 'glance', to: m.waitingForId };
  return null;
}

/** Who has their turn in a burst: those whose last turn (`last`, ms) is longest ago; whoever never had one goes first. */
export function burstCues(members: readonly WaitingMember[], last: ReadonlyMap<string, number>): WaitingCue[] {
  const waiting = members.flatMap(m => {
    const g = waitingGesture(m);
    return g ? [{ id: m.id, ...g }] : [];
  }).sort((a, b) => (last.get(a.id) ?? -Infinity) - (last.get(b.id) ?? -Infinity) || idleHash(a.id, 'cue order') - idleHash(b.id, 'cue order') || (a.id < b.id ? -1 : 1));
  const looks = waiting.filter(c => c.gesture === 'glance').slice(0, MAX_LOOKING);
  const waves = waiting.filter(c => c.gesture !== 'glance').slice(0, MAX_WAVING);
  return [
    ...waves.map((c, i) => ({ ...c, after: i * WAVE_STEP_MS })),
    ...looks.map((c, i) => ({ ...c, after: LOOK_START_MS + i * LOOK_STEP_MS })),
  ].sort((a, b) => a.after - b.after);
}

/** When the next burst is due: `since` somebody has been waiting, `last` the last burst (null: none yet), `input` the user's last touch. */
export function nextBurstAt({ since, last, input }: { since: number; last: number | null; input: number }): number {
  if (last === null) return since + FIRST_CUE_MS;
  const soon = last + CUE_GAP_MS;
  return soon - input < AWAY_AFTER_MS ? soon : last + AWAY_GAP_MS;
}

export interface WaitingHost {
  now(): number;
  setTimer(run: () => void, ms: number): number;
  clearTimer(timer: number): void;
  /** The team as it is now. */
  members(): readonly WaitingMember[];
  /** Has something else to do (comes in, leaves, carries a folder). */
  busy(id: string): boolean;
  play(cue: WaitingCue): void;
}

/** Plays the bursts while somebody waits: `start` and `stop`, and `touched` on every sign of the user. */
export class WaitingCues {
  private readonly host: WaitingHost;
  private readonly turns = new Map<string, number>();
  private since: number | null = null;
  private last: number | null = null;
  private input: number;
  private dueAt = 0;
  private timer: number | null = null;
  private cues: number[] = [];

  constructor(host: WaitingHost) {
    this.host = host;
    this.input = host.now();
  }

  start(): void {
    this.stop();
    this.since = this.host.now();
    this.plan();
  }

  stop(): void {
    this.since = null;
    if (this.timer !== null) this.host.clearTimer(this.timer);
    this.timer = null;
    for (const t of this.cues) this.host.clearTimer(t);
    this.cues = [];
  }

  /** The user is here. */
  touched(): void {
    this.input = this.host.now();
    if (this.since !== null && this.due() !== this.dueAt) this.plan();
  }

  private due(): number {
    return nextBurstAt({ since: this.since ?? 0, last: this.last, input: this.input });
  }

  private plan(): void {
    if (this.timer !== null) this.host.clearTimer(this.timer);
    this.dueAt = this.due();
    const now = this.host.now();
    this.timer = this.host.setTimer(() => this.burst(), this.dueAt > now ? this.dueAt - now : SOON_MS);
  }

  private burst(): void {
    const now = this.host.now();
    this.last = now;
    this.cues = burstCues(this.host.members().filter(m => !this.host.busy(m.id)), this.turns).map(cue => {
      this.turns.set(cue.id, now + cue.after);
      return this.host.setTimer(() => {
        // Still waiting, and for the same reason, when their turn comes?
        const m = this.host.members().find(x => x.id === cue.id);
        const g = m && !this.host.busy(cue.id) ? waitingGesture(m) : null;
        if (g && g.gesture === cue.gesture) this.host.play({ ...cue, ...g });
      }, cue.after);
    });
    this.plan();
  }
}
