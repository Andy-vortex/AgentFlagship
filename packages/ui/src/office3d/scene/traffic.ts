// Who goes when, and which way, in an office with wheelchairs (block SW-C): nobody rolls through somebody, and nobody
// walks through somebody in a wheelchair. Whoever sets off later looks at where the others are and will be: they wait a
// moment, or go round (logic/wheelRoute.ts). Without a wheelchair everybody walks as they always did, from the first
// frame on. One of these per mounted scene (sceneContext.ts); Person.tsx asks it every frame. No React, no clock of its
// own; test/office3d/traffic.test.ts.
import type { Spot } from '../logic/layout.ts';
import { WHEELCHAIR } from '../logic/wheelRoom.ts';
import { BODY, SKIN, TUCKED, grown, hits, searchRoute, type Floor, type Foot, type Pose, type Still } from '../logic/wheelRoute.ts';
import { angleDelta } from '../logic/motion.ts';
import { MAX_STEP_SECONDS, TURNING, advanceMotion, restingAt, routeWalk, startWalk, walkPose, type MotionState, type Walk } from './personMotion.ts';

/** They let others pass for at most this long before they set off, in steps of WAIT_STEP seconds. */
const MOST_WAIT = 4;
const WAIT_STEP = 0.4;
/** How finely two ways are compared, in seconds. */
const LOOK = 0.05;
/** On the way: this far ahead somebody unexpected makes them stop, and after PAUSE seconds look for another way. */
const AHEAD = 0.45;
/** Who is further away than this is not met within AHEAD seconds. */
const NEAR = 2;
const PAUSE = 0.5;
/** After a search that found nothing: the next one, and how many of them until they squeeze through. */
const AGAIN = 0.6;
const TRIES = 14;
/** How much of a search is done in a frame (logic/wheelRoute.ts SLICE poses each). */
const SLICES = 2;

interface Asked {
  /** The place they leave; null: they are in the middle of the floor. */
  from: Spot | null;
  /** They hurry when the way would take more seconds than this, and do not wait long. */
  longest?: number;
  /** 0: round those who stay where they are, 1: also round the ways of the others, 2: through, if need be. */
  attempt: 0 | 1 | 2;
  search: ReturnType<typeof searchRoute> | null;
}

export interface Traveller {
  readonly id: string;
  readonly state: MotionState;
  /** Where they are or are going to; null before the first frame. */
  at: Spot | null;
  wheels: boolean;
  /** They want to go to `at` and have no way yet. */
  asked: Asked | null;
  tries: number;
  nextTry: number;
  stoodFor: number;
  /** The place they are in, until they move; null: they are in the middle of the floor. */
  place: Spot | null;
  /** They have waited long enough and stop for nobody on this walk. */
  through: boolean;
}

const seen = { a: { x: 0, z: 0, heading: 0 }, b: { x: 0, z: 0, heading: 0 } };

export function traveller(id: string, spot: Spot): Traveller {
  return { id, state: restingAt(spot), at: null, wheels: false, asked: null, tries: 0, nextTry: 0, stoodFor: 0, place: null, through: false };
}

/** On their way right now: not while they wait for a way or for somebody to pass. */
export function underWay(one: Traveller): boolean {
  return !!one.state.walk && !one.state.walk.wait && one.stoodFor === 0;
}

/** Where they are to be drawn as being: as long as they have not set off, in the place they leave. */
export function placeOf(one: Traveller): Spot | null {
  return one.asked || one.state.walk?.wait ? one.place ?? ON_THE_WAY : one.at;
}
const ON_THE_WAY: Spot = { x: 0, z: 0, rotationY: 0, pose: 'stand', kind: 'waiting', way: [] };

export class Traffic {
  private floor: Floor | null = null;
  private readonly all = new Map<string, Traveller>();
  private now = 0;
  private searched = -1;
  private searching: Traveller | null = null;
  /** How often somebody found no way at all and went straight through (for the tests). */
  squeezed = 0;

  setFloor(floor: Floor): void {
    this.floor = floor;
  }

  join(one: Traveller): void {
    this.all.set(one.id, one);
  }

  leave(one: Traveller): void {
    if (this.all.get(one.id) === one) this.all.delete(one.id);
  }

  /** The others anybody has to look out for: for somebody in a wheelchair everybody, on foot only wheelchairs. */
  private others(one: Traveller): Traveller[] {
    return [...this.all.values()].filter(o => o !== one && o.at && (one.wheels || o.wheels));
  }

  /** They are to be at `spot` now. `cut`: without a walk (reduced motion, first seen). */
  aim(one: Traveller, spot: Spot, wheels: boolean, cut: boolean, longest?: number): void {
    const { state, at } = one;
    one.wheels = wheels;
    one.at = spot;
    if (!at || cut) {
      one.asked = null;
      Object.assign(state, restingAt(spot));
      one.place = spot;
    } else if (Math.hypot(at.x - spot.x, at.z - spot.z) > 1e-3) {
      if (this.floor && this.others(one).length > 0) {
        one.asked = { from: one.place, longest, attempt: 0, search: null };
        one.tries = 0;
        one.nextTry = 0;
        one.stoodFor = 0;
        state.walk = null;
      } else {
        one.asked = null;
        state.walk = startWalk(state, at, spot, longest);
        one.place = null;
      }
    }
  }

  /** One frame of them, like advanceMotion. `now`: seconds, the same for everybody in a frame. */
  frame(one: Traveller, rawDt: number, now: number): Readonly<{ arrived: boolean; settled: boolean }> {
    this.now = now;
    const { state, at } = one;
    if (!at) return STILL;
    const dt = Math.min(Math.max(0, rawDt), MAX_STEP_SECONDS);
    if (one.asked) {
      this.setOff(one, one.asked);
      if (one.asked) return STILL;
    } else if (state.walk && (state.walk.wait ?? 0) <= dt && this.floor && !one.through && this.inTheWay(one)) {
      one.stoodFor += dt;
      if (one.stoodFor >= PAUSE) {
        one.asked = { from: one.place, attempt: 0, search: null };
        one.nextTry = 0;
        state.walk = null;
      }
      return STILL;
    }
    one.stoodFor = 0;
    const step = advanceMotion(state, at, rawDt);
    if (!state.walk) one.place = at;
    else if (!state.walk.wait) one.place = null;
    return step;
  }

  private setOff(one: Traveller, asked: Asked): void {
    const { state } = one;
    const others = this.others(one);
    const longestWait = asked.longest === undefined ? MOST_WAIT : 1;
    /** Goes, now or a moment later, unless they would meet somebody. */
    const go = (walk: Walk): boolean => {
      for (let w = 0; w <= longestWait; w += WAIT_STEP) {
        walk.wait = w;
        if (this.clear(one, walk, others)) return this.start(one, walk);
      }
      return false;
    };
    if (!asked.search) {
      if (this.now < one.nextTry) return;
      // On foot they go as they always did unless a wheelchair is in the way.
      if (!one.wheels && go(this.usual(one, asked))) return;
      // One search at a time for the whole office.
      if (this.searching && this.searching !== one && this.all.get(this.searching.id) === this.searching && this.searching.asked?.search) return;
      const goal = this.goalOf(one, others);
      // Somebody is still where they are going: no way ends well before they have left.
      const taken = others.some(o => !o.state.walk && this.stands(one, goal, o));
      if (taken && asked.attempt < 2) {
        one.nextTry = this.now + AGAIN;
        if (++one.tries >= TRIES) asked.attempt = 2;
        return;
      }
      const still = others.filter(o => !o.state.walk && !(taken && o.asked)).map(o => this.still(o, poseOf(o)));
      if (asked.attempt === 1) still.push(...others.filter(o => o.state.walk).flatMap(o => this.sweep(o)));
      if (asked.attempt === 2) for (const [i, s] of still.entries()) still[i] = { at: s.at, body: NOTHING, around: s.body };
      this.searching = one;
      asked.search = searchRoute({ x: state.pos.x, z: state.pos.z, heading: state.heading }, goal, one.wheels ? WHEELCHAIR : BODY, still, this.floor!, !one.wheels);
    }
    if (this.searched === this.now) return;
    this.searched = this.now;
    let step = asked.search.next();
    for (let i = 1; i < SLICES && !step.done; i++) step = asked.search.next();
    if (!step.done) return;
    asked.search = null;
    const walk = step.value && routeWalk(step.value, 0, asked.longest);
    if (asked.attempt === 2) {
      // Nobody moves and there is no way: better through than stuck for ever.
      this.squeezed++;
      this.start(one, walk ?? this.usual(one, asked));
      one.through = true;
    } else if (!walk || !go(walk)) {
      // Second: round everything those on their way will come by. Then a moment later once more, then through.
      const both = asked.attempt === 1 || !others.some(o => o.state.walk);
      if (both) {
        one.nextTry = this.now + AGAIN;
        // A search that found nothing took seconds and will not find more the next time.
        one.tries += walk ? 1 : 4;
        asked.attempt = one.tries < TRIES ? 0 : 2;
      } else asked.attempt = 1;
    }
  }

  private start(one: Traveller, walk: Walk): true {
    one.state.walk = walk;
    one.asked = null;
    one.tries = 0;
    one.through = false;
    return true;
  }

  /** The walk they would take in an office without wheelchairs. */
  private usual({ state, at }: Traveller, { from, longest }: Asked): Walk {
    return startWalk(from ? state : { ...state, walk: MIDWAY }, from ?? at!, at!, longest);
  }

  /** The place itself, or right beside it where that is a hand's breadth too close to somebody. */
  private goalOf(one: Traveller, others: readonly Traveller[]): Pose {
    const to = one.at!;
    const goal: Pose = { x: to.x, z: to.z, heading: to.rotationY };
    const resting = others.filter(o => !o.state.walk && !o.asked);
    if (!resting.some(o => this.stands(one, goal, o))) return goal;
    for (const by of [0.02, 0.04, 0.06]) for (const [x, z] of [[0, 1], [0, -1], [1, 0], [-1, 0]]) {
      const near = { ...goal, x: goal.x + x * by, z: goal.z + z * by };
      if (!resting.some(o => this.stands(one, near, o))) return near;
    }
    return goal;
  }

  private stands(one: Traveller, at: Pose, other: Traveller): boolean {
    return meet(at, one.wheels ? (atDesk(one.at) ? TUCKED : WHEELCHAIR) : BODY, poseOf(other), footOf(other, null, 0));
  }

  private still(o: Traveller, at: Pose): Still {
    return o.wheels ? { at, body: BODY, around: atDesk(o.place) && !o.state.walk ? TUCKED : WHEELCHAIR } : { at, body: BODY };
  }

  private sweep(o: Traveller): Still[] {
    const walk = o.state.walk!;
    const out: Still[] = [];
    const left = walk.duration - walk.elapsed + (walk.wait ?? 0);
    for (let t = 0; ; t += 0.25) {
      out.push(this.still(o, poseIn(o, walk, Math.min(t, left), { x: 0, z: 0, heading: 0 })));
      if (t >= left) return out;
    }
  }

  /** Whether they meet nobody on this walk, nor after it while the others are still on their way. */
  private clear(one: Traveller, walk: NonNullable<MotionState['walk']>, others: readonly Traveller[]): boolean {
    const mine = walk.duration + (walk.wait ?? 0);
    const until = Math.max(mine, ...others.map(o => (o.state.walk ? o.state.walk.duration - o.state.walk.elapsed + (o.state.walk.wait ?? 0) : 0)));
    for (let t = 0; t <= until + LOOK; t += LOOK) {
      const a = poseIn(one, walk, t, seen.a);
      const fa = footOf(one, walk, t);
      for (const o of others) {
        const b = poseIn(o, o.state.walk, t, seen.b);
        if (meet(a, fa, b, footOf(o, o.state.walk, t))) return false;
      }
    }
    return true;
  }

  /** Somebody who was not there, or not expected, when they set off. */
  private inTheWay(one: Traveller): boolean {
    const walk = one.state.walk!;
    for (const o of this.others(one)) {
      if (Math.abs(one.state.pos.x - o.state.pos.x) > NEAR || Math.abs(one.state.pos.z - o.state.pos.z) > NEAR) continue;
      if (meet(poseOf(one), footOf(one, null, 0), poseOf(o), footOf(o, null, 0))) continue;
      const theirs = o.stoodFor ? null : o.state.walk;
      for (let t = one.place ? 0 : LOOK; t <= AHEAD; t += LOOK) {
        if (meet(poseIn(one, walk, t, seen.a), footOf(one, walk, t), poseIn(o, theirs, t, seen.b), footOf(o, theirs, t))) return true;
      }
    }
    return false;
  }
}

const STILL = { arrived: false, settled: false } as const;
/** A body and half as much as the ways are kept from it (wheelRoute.ts SKIN): both are looked at in steps. */
const KEPT = grown(BODY, SKIN / 2);
const NOTHING: Foot = { half: 0, back: 0, front: 0 };
const poseOf = (o: Traveller): Pose => ({ x: o.state.pos.x, z: o.state.pos.z, heading: o.state.heading });
/** For startWalk: they are in the middle of the floor, not at a place with a way out. */
const MIDWAY: Walk = { path: [], length: 0, duration: 0, elapsed: 0 };
/** Whether that is the place of the chair at a desk, not one beside a colleague's, in the aisle. */
const atDesk = (at: Spot | null) => !!at && at.kind === 'desk' && Math.abs(Math.sin(at.rotationY)) < 0.5;

/** Where somebody is `t` seconds from now on this walk (null: they stay). Off a found way they turn a little late, as advanceMotion has them. */
function poseIn({ state }: Traveller, walk: Walk | null, t: number, out: Pose): Pose {
  const going = walk ? t - (walk.wait ?? 0) : 0;
  if (!walk || going <= 0) return Object.assign(out, { x: state.pos.x, z: state.pos.z, heading: state.heading });
  if (walk.route) return walkPose(walk, t, out);
  const p = walkPose(walk, t);
  return Object.assign(out, { x: p.x, z: p.z, heading: state.heading + angleDelta(state.heading, p.heading) * (1 - Math.exp(-TURNING * going)) });
}

/** Whether one's wheelchair (or body) is in the other's body, or the other way round. */
function meet(a: Pose, fa: Foot, b: Pose, fb: Foot): boolean {
  if (Math.abs(a.x - b.x) > 0.7 || Math.abs(a.z - b.z) > 0.7) return false;
  return hits(a, fa, b, KEPT) || hits(b, fb, a, KEPT);
}

function footOf(o: Traveller, walk: Walk | null, t: number): Foot {
  return !o.wheels ? BODY : atDesk(o.place) && (!walk || t < (walk.wait ?? 0)) ? TUCKED : WHEELCHAIR;
}
