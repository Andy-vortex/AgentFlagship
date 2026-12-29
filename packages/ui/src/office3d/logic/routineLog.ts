// What the resting people have set out to do in this view (hooks/useIdleMotion.ts). logic/routine.ts draws lots from the
// members as they are now; drawn anew whenever somebody gets work, the lots of the others would change under their feet:
// a book put down half way, a fourth person on the move. So each slot's errands and each block's stays are drawn once, when the
// slot begins, and kept. Afterwards an entry only goes away with its own member, and nobody sets out late.
// Pure but for its own memory (the time comes with the input); test/office3d/routineLog.test.ts.
import { canIdle, idleSlot, type IdleAction } from './idle.ts';
import type { OfficePlan } from './officePlan.ts';
import { LOOK_BACK_SLOTS, STAY_BLOCK, errandsOf, goesWith, staysOf, type RoutineInput, type RoutineStay } from './routine.ts';

type LaneStay = RoutineStay & { lane: number };

/** Woken up this much after somebody should have set out, they still go; later they stay where they are. */
const LATE_MS = 1000;

const blockOf = (slot: number) => Math.floor(slot / STAY_BLOCK);
/** Another room: every place in it has moved. A facility bought on the way moves nothing. */
const roomOf = (plan: OfficePlan) => `${plan.level}:${plan.origin.x},${plan.origin.z}`;

/**
 * The clock the day in this view runs on: the system's, but it never goes back. Turned back an hour, everything that is
 * written down with a time (this log, since when somebody rests, who carries a folder over) would lie in the future
 * and nobody would get up until the hour had passed again. The day goes on from where it was instead; `wall` says what
 * the system's clock shows then, for the hour of the day.
 */
export class ForwardClock {
  private readonly read: () => number;
  private last = -Infinity;
  /** How far this clock is ahead of the system's. */
  private ahead = 0;

  constructor(read: () => number) {
    this.read = read;
  }

  now(): number {
    const t = this.read() + this.ahead;
    if (t < this.last) this.ahead += this.last - t;
    this.last = Math.max(this.last, t);
    return this.last;
  }

  wall(t: number): number {
    return t - this.ahead;
  }

  /** The system's last local midnight before `t`, on this clock. */
  dayStart(t: number): number {
    return new Date(this.wall(t)).setHours(0, 0, 0, 0) + this.ahead;
  }
}

export class RoutineLog {
  private readonly catchUp: boolean;
  private room = '';
  /** Nothing drawn yet since the view opened, motion came back or the room changed. */
  private fresh = true;
  /** The last slot drawn for, and the latest moment asked for. */
  private slot = 0;
  private last = -Infinity;
  private readonly stays = new Map<number, readonly LaneStay[]>();
  private readonly errands = new Map<number, readonly IdleAction[]>();

  /**
   * `catchUp`: begin in the middle, as if the view had been open all along (the page switch that sets the clock).
   * Otherwise only what begins from now on takes place, so motion switched back on does not send everybody off at once.
   */
  constructor(catchUp: boolean) {
    this.catchUp = catchUp;
  }

  /** Once before reading: drops what is off, draws for the slots that began since. The same time twice changes nothing. */
  update(input: RoutineInput): void {
    const room = roomOf(input.plan);
    if (!input.enabled || room !== this.room) {
      this.room = room;
      this.fresh = true;
      this.last = -Infinity;
      this.stays.clear();
      this.errands.clear();
      if (!input.enabled) return;
    }
    const able = new Set(input.members.filter(canIdle).map(m => m.id));
    // Set out while nobody was looking (the page slept): that time is gone, they stay.
    const missed = (x: { start: number }) => !this.fresh && x.start > this.last && x.start < input.now - LATE_MS;
    for (const kept of [this.stays, this.errands] as Array<Map<number, ReadonlyArray<{ id: string; start: number }>>>) {
      const off = (x: { id: string; start: number }) => !able.has(x.id) || missed(x);
      for (const [k, list] of kept) if (list.some(off)) kept.set(k, list.filter(x => !off(x)));
    }
    // Whoever has just taken a wheelchair or a cane gets up from where it does not go.
    const aids = new Map(input.members.map(m => [m.id, m.aid]));
    for (const [k, list] of this.stays) if (list.some(x => !goesWith(aids.get(x.id), x.use, x.target.pose))) this.stays.set(k, list.filter(x => goesWith(aids.get(x.id), x.use, x.target.pose)));
    this.last = Math.max(this.last, input.now);
    if (able.size === 0) return;

    const now = idleSlot(input.now);
    const all = this.fresh && this.catchUp;
    const first = this.fresh ? now - (all ? LOOK_BACK_SLOTS : 0) : Math.max(this.slot + 1, now - LOOK_BACK_SLOTS);
    const inTime = (x: { start: number }) => all || x.start >= input.now - LATE_MS;
    for (let s = first; s <= now; s++) {
      const block = blockOf(s);
      if (!this.stays.has(block)) this.stays.set(block, staysOf(input, s).filter(inTime));
      this.errands.set(s, errandsOf(input, s, this.stays.get(block)).actions.filter(inTime));
      this.slot = s;
      this.fresh = false;
    }
    for (const s of this.errands.keys()) if (s < now - LOOK_BACK_SLOTS) this.errands.delete(s);
    for (const b of this.stays.keys()) if (b < blockOf(now - LOOK_BACK_SLOTS)) this.stays.delete(b);
  }

  staysAt(slot: number): readonly LaneStay[] {
    return this.stays.get(blockOf(slot)) ?? [];
  }

  errandsAt(slot: number): readonly IdleAction[] {
    return this.errands.get(slot) ?? [];
  }
}
