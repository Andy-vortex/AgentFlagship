// Small human gestures the models have no clip for (block SW-F, design 3.1): the fist or both arms in the air after a
// finished task, rolling the sleeves up before a rework, a wave to the user, an embarrassed look up at the user when
// something went wrong, looking at a colleague, a nod in passing, a stretch, and a hop with bent knees. A gesture is a pure function of its own time (gesturePose); GestureRig lays the result
// over whatever clip plays and takes it off again before the next frame. The characters have straight arms and a
// large head: arms are given as directions from the shoulder and stay clear of the head
// (test/office3d/gestures.test.ts measures that for every gesture and every moment).
import * as THREE from 'three';
import type { Vec2 } from '../logic/layout.ts';
import type { ChairPlace } from './instancing.ts';
import { angleDelta, approach, clamp01, easeInOutSine } from '../logic/motion.ts';

export type Gesture = 'pump' | 'cheer' | 'stretch' | 'sleeves' | 'wave' | 'sorry' | 'hop' | 'nod' | 'glance';

/** Seconds each gesture takes, coming and going included. */
export const GESTURE_SECONDS: Readonly<Record<Gesture, number>> = { pump: 1.9, cheer: 1.9, stretch: 2.2, sleeves: 2.3, wave: 2.4, sorry: 2.8, hop: 1.1, nod: 1.1, glance: 2.6 };
export const GESTURES = Object.keys(GESTURE_SECONDS) as readonly Gesture[];

/** Only the head takes part: fine while walking or typing. The others wait until the person has arrived. */
export function headOnly(g: Gesture): boolean {
  return g === 'nod' || g === 'glance';
}

/** Slow enough to be drawn at half the frames (scene/sceneContext.ts setMoving): what people do over and over while they wait. */
export function gentle(g: Gesture): boolean {
  return g === 'wave' || g === 'sorry' || headOnly(g);
}

/** The head turns at most this far to the side (35°, design 3.1 P6) and this far up or down. */
export const GAZE_YAW = (35 * Math.PI) / 180;
export const GAZE_PITCH = 0.3;
/** Something further round than this is behind one's back: nobody looks. */
export const GAZE_REACH = (120 * Math.PI) / 180;

export interface ArmPose { x: number; y: number; z: number; /** 0: as the clip has it, 1: exactly this direction. */ w: number }

/** What a gesture adds. Angles in radians; pitch down/forward, yaw to the person's left, roll towards their right shoulder. */
export interface GesturePose {
  /** Direction from the shoulder to the hand, in the chest's frame: x to the person's left, y up, z forward. */
  left: ArmPose;
  right: ArmPose;
  /** Both arms this much longer (0: as they are). They are too short to get a hand past the head, and a cartoon may stretch. */
  reach: number;
  headPitch: number;
  headYaw: number;
  headRoll: number;
  torsoPitch: number;
  torsoRoll: number;
  /** Torso forward/up shift in model units (keeps a torso-reclined nap sleeper nestled on the pod cushion/pillow). */
  torsoForward: number;
  torsoUp: number;
  /** The whole body tipped back around the hips (lying in a nap pod). */
  recline: number;
  /** Legs tucked downward in radians (keeps legs and shoes under a nap-pod blanket). */
  legTuck: number;
  /** 0..1 of the `crouch` clip's bent knees. */
  crouch: number;
  /** Feet above their resting place. */
  lift: number;
  /** 0..1 of looking at the target. */
  look: number;
  /** 0..1 of turning the whole (standing) body to the target. */
  turn: number;
}

export function emptyPose(): GesturePose {
  return { left: { x: 1, y: 0, z: 0, w: 0 }, right: { x: -1, y: 0, z: 0, w: 0 }, reach: 0, headPitch: 0, headYaw: 0, headRoll: 0, torsoPitch: 0, torsoRoll: 0, torsoForward: 0, torsoUp: 0, recline: 0, legTuck: 0, crouch: 0, lift: 0, look: 0, turn: 0 };
}

export function clearPose(p: GesturePose): void {
  p.left.w = p.right.w = p.reach = p.headPitch = p.headYaw = p.headRoll = p.torsoPitch = p.torsoRoll = p.torsoForward = p.torsoUp = p.recline = p.legTuck = p.crouch = p.lift = p.look = p.turn = 0;
}

/** Up in `rise` seconds, held, down again in `fall` seconds before `end`. */
export function hold(t: number, end: number, rise: number, fall: number): number {
  return easeInOutSine(Math.min(1, t / rise, (end - t) / fall));
}

/** A soft bump: 0 at `from` and `to`, 1 in the middle. */
export function bump(t: number, from: number, to: number): number {
  return t <= from || t >= to ? 0 : 0.5 - 0.5 * Math.cos(((t - from) / (to - from)) * 2 * Math.PI);
}

/** 0 before `from`, 1 after `to`, soft in between. */
function ramp(t: number, from: number, to: number): number {
  return easeInOutSine(clamp01((t - from) / (to - from)));
}

export function aim(arm: ArmPose, x: number, y: number, z: number, w: number): void {
  const n = Math.hypot(x, y, z) || 1;
  arm.x = x / n;
  arm.y = y / n;
  arm.z = z / n;
  arm.w = w;
}

/** Height of a hop off the bent knees, and how far the body sinks while they are bent. */
export const GESTURE_HOP = 0.12;
export const CROUCH_DROP = 0.045;

/** The two jumps for a finished task go higher: they have to be seen from across the room. */
export const CHEER_HOP = 0.15;

/** Off the floor from `from` to `to`, `height` at the top. */
function jump(t: number, from: number, to: number, height: number): number {
  const air = clamp01((t - from) / (to - from));
  return height * 4 * air * (1 - air);
}

/** How much longer the arms get at most: up over the brow after a finished task, across the chest to the other sleeve. */
const REACH_UP = 0.5;
const REACH_ACROSS = 0.35;

/** Shoulders are this far apart, in lengths of such an arm. */
const SHOULDERS = 0.2 / (0.285 * (1 + REACH_ACROSS));

/** One arm held out to the side, the other hand pulls its sleeve up from the wrist to the elbow, twice. */
function sleeve(held: ArmPose, hand: ArmPose, side: number, t: number, w: number): void {
  // `side` 1: the left arm is held out (its x is positive).
  const x = 0.84, y = 0.14, z = 0.52;
  aim(held, x * side, y, z, w);
  const up = bump(t, -0.2, 0.62) + bump(t, 0.38, 1.2);
  // The hand is on the other arm, `k` of the way along it.
  const k = mix(0.75, 0.35, up);
  aim(hand, side * (SHOULDERS + k * x), k * y + 0.06, k * z, w);
}

/**
 * The pose of `gesture` at `t` seconds, written into `out`. Everything is 0 at both ends, so a gesture never starts
 * or stops with a jerk. Outside 0..GESTURE_SECONDS nothing is added.
 */
export function gesturePose(gesture: Gesture, t: number, out: GesturePose): GesturePose {
  clearPose(out);
  const end = GESTURE_SECONDS[gesture];
  if (!(t > 0) || t >= end) return out;
  switch (gesture) {
    case 'pump': {
      // Yes! Turned to the user, the fist goes up over the head and stays there: one short pull down, never below the
      // shoulder, and up again with a jump. The other hand hangs at the side.
      const w = hold(t, end, 0.2, 0.3);
      const up = ramp(t, 0.1, 0.32) * (1 - ramp(t, 1.5, 1.75)) * (1 - 0.4 * bump(t, 0.55, 0.98));
      aim(out.right, -0.62 + 0.02 * up, -0.35 + 1.17 * up, 0.62 - 0.38 * up, w);
      out.reach = REACH_UP * w * up;
      aim(out.left, 0.5, -0.8, 0.3, w * 0.8);
      out.crouch = 0.25 * Math.max(bump(t, 0.62, 0.98), bump(t, 1.28, 1.62));
      out.lift = jump(t, 0.9, 1.34, CHEER_HOP) - CROUCH_DROP * out.crouch;
      out.headPitch = w * (0.04 - 0.16 * up);
      out.torsoRoll = 0.07 * w * up;
      out.turn = out.look = hold(t, end, 0.25, 0.3);
      break;
    }
    case 'cheer': {
      // Turned to the user, both arms in the air, two jumps.
      const w = hold(t, end, 0.22, 0.3);
      const swing = 0.07 * Math.sin(t * 15);
      aim(out.left, 0.64 + swing, 0.76, 0.3, w);
      aim(out.right, -0.64 + swing, 0.76, 0.3, w);
      out.reach = REACH_UP * w;
      out.crouch = Math.max(0.7 * bump(t, 0.06, 0.4), 0.6 * bump(t, 0.72, 1.0), 0.6 * bump(t, 1.32, 1.66));
      out.lift = jump(t, 0.32, 0.78, CHEER_HOP) + jump(t, 0.94, 1.4, CHEER_HOP) - CROUCH_DROP * out.crouch;
      out.headPitch = -0.12 * w;
      out.headRoll = 0.1 * w * Math.sin(t * 5);
      out.turn = out.look = hold(t, end, 0.25, 0.3);
      break;
    }
    case 'stretch': {
      const w = hold(t, end, 0.6, 0.5);
      const sway = 0.06 * Math.sin(t * 5);
      aim(out.left, 0.86, 0.5 + sway, -0.12, w);
      aim(out.right, -0.86, 0.5 - sway, -0.12, w);
      out.torsoPitch = -0.13 * w;
      out.headPitch = -0.2 * w;
      out.headRoll = 0.08 * w * Math.sin(t * 2.5);
      break;
    }
    case 'sleeves': {
      const w = hold(t, end, 0.2, 0.3);
      const swap = ramp(t, 0.85, 1.05);
      const first = scratchArms.a;
      const second = scratchArms.b;
      sleeve(first.left, first.right, 1, clamp01((t - 0.1) / 0.85), w);
      sleeve(second.right, second.left, -1, clamp01((t - 0.95) / 0.85), w);
      aim(out.left, mix(first.left.x, second.left.x, swap), mix(first.left.y, second.left.y, swap), mix(first.left.z, second.left.z, swap), w);
      aim(out.right, mix(first.right.x, second.right.x, swap), mix(first.right.y, second.right.y, swap), mix(first.right.z, second.right.z, swap), w);
      out.reach = REACH_ACROSS * w;
      // Turned to the user, eyes on the sleeve; a firm nod at the end: here we go.
      out.headPitch = w * (0.12 + 0.2 * bump(t, 1.75, 2.15));
      out.headYaw = w * mix(0.3, -0.3, swap);
      out.torsoRoll = w * mix(-0.06, 0.06, swap);
      out.turn = hold(t, end, 0.3, 0.3);
      break;
    }
    case 'wave': {
      const w = hold(t, end, 0.35, 0.35);
      // From the elbow a wave would be sideways; a straight arm swings between out and up.
      const angle = 0.58 + 0.3 * Math.sin((t - 0.3) * 13) * hold(t, end, 0.5, 0.5);
      aim(out.right, -Math.cos(angle), Math.sin(angle), 0.45, w);
      out.headRoll = 0.1 * w;
      out.look = hold(t, end, 0.4, 0.45);
      out.turn = hold(t, end, 0.45, 0.45);
      break;
    }
    case 'sorry': {
      // Something went wrong: the head hangs, a hand scratches it, and a careful look up at the user. No waving.
      const w = hold(t, end, 0.4, 0.45);
      const down = hold(clamp01(t / 1.5) * 1.5, 1.5, 0.4, 0.45);
      const scratch = 0.09 * Math.sin(t * 17) * hold(t, end, 0.7, 0.7);
      aim(out.right, -0.72 + scratch, 0.66, 0.05, w);
      aim(out.left, 0.5, -0.82, 0.28, w * 0.8);
      out.torsoPitch = 0.1 * w + 0.12 * down;
      out.headPitch = 0.36 * down;
      out.headRoll = -0.16 * w;
      out.look = ramp(t, 1.0, 1.45) * hold(t, end, 0.4, 0.45);
      out.turn = hold(t, end, 0.45, 0.45);
      break;
    }
    case 'hop': {
      // Knees bent, off the floor, and softly down again.
      out.crouch = Math.max(bump(t, 0, 0.36), 0.7 * bump(t, 0.72, 1.1));
      const air = clamp01((t - 0.27) / 0.5);
      out.lift = GESTURE_HOP * 4 * air * (1 - air) - CROUCH_DROP * out.crouch;
      const w = hold(clamp01((t - 0.2) / 0.75) * 0.75, 0.75, 0.15, 0.25);
      aim(out.left, 0.87, 0.48, 0.12, w);
      aim(out.right, -0.87, 0.48, 0.12, w);
      out.headPitch = -0.14 * w;
      break;
    }
    case 'nod': {
      out.look = hold(t, end, 0.3, 0.35);
      out.headPitch = 0.3 * bump(t, 0.25, 0.75);
      break;
    }
    case 'glance':
      out.look = hold(t, end, 0.4, 0.5);
      break;
  }
  return out;
}

/**
 * What says the same as `gesture` with one hand and both feet on the floor: for whoever has the other hand on a cane
 * (logic/aids.ts MOVES, `instead`). As long as the gesture itself; the left arm and the back are left alone.
 */
export function oneHandPose(gesture: Gesture, t: number, out: GesturePose): GesturePose {
  clearPose(out);
  const end = GESTURE_SECONDS[gesture];
  if (!(t > 0) || t >= end) return out;
  switch (gesture) {
    case 'cheer': {
      // The free arm high up, waving wide, and two big nods: yes, yes!
      const w = hold(t, end, 0.22, 0.3);
      aim(out.right, -0.62 + 0.24 * Math.sin(t * 12), 0.8, 0.28, w);
      out.reach = REACH_UP * w;
      out.headPitch = -0.14 * w + 0.36 * (bump(t, 0.35, 0.85) + bump(t, 0.95, 1.45));
      out.headRoll = 0.12 * w * Math.sin(t * 5);
      out.turn = out.look = hold(t, end, 0.25, 0.3);
      break;
    }
    case 'hop': {
      // The arm goes up and the head with it.
      const w = hold(t, end, 0.25, 0.35);
      aim(out.right, -0.7, 0.68, 0.25, w);
      out.reach = 0.6 * REACH_UP * w;
      out.headPitch = 0.28 * bump(t, 0, 0.4) - 0.16 * bump(t, 0.3, 1.1);
      break;
    }
    case 'stretch': {
      // One side at a time: the arm up and out, the head over to the other shoulder.
      const w = hold(t, end, 0.6, 0.5);
      aim(out.right, -0.8, 0.6 + 0.06 * Math.sin(t * 5), -0.1, w);
      out.reach = 0.4 * REACH_UP * w;
      out.headPitch = -0.18 * w;
      out.headRoll = -0.2 * w;
      break;
    }
    case 'sleeves': {
      // Nobody rolls up a sleeve with one hand: a fist in front of the chest, twice, and the firm nod at the end.
      const w = hold(t, end, 0.2, 0.3);
      const up = bump(t, 0.2, 0.9) + bump(t, 0.95, 1.65);
      aim(out.right, -0.6, -0.12 + 0.5 * up, 0.75, w);
      out.headPitch = w * (0.05 + 0.26 * bump(t, 1.7, 2.15));
      out.turn = out.look = hold(t, end, 0.3, 0.3);
      break;
    }
    default:
      return gesturePose(gesture, t, out);
  }
  return out;
}

const mix = (a: number, b: number, k: number) => a + (b - a) * k;
const scratchArms = { a: emptyPose(), b: emptyPose() };

/** Swaps left and right (the right hand is full, or for variety). */
export function mirrorPose(p: GesturePose): GesturePose {
  const { left, right } = p;
  const x = left.x, y = left.y, z = left.z, w = left.w;
  left.x = -right.x; left.y = right.y; left.z = right.z; left.w = right.w;
  right.x = -x; right.y = y; right.z = z; right.w = w;
  p.headYaw = -p.headYaw;
  p.headRoll = -p.headRoll;
  return p;
}

/**
 * How far somebody at `from` with the given heading turns the head to look at `to`: at most GAZE_YAW to either side.
 * null: it is behind them (or where they stand).
 */
export function gazeYaw(from: Vec2, heading: number, to: Vec2): number | null {
  const dx = to.x - from.x;
  const dz = to.z - from.z;
  if (Math.hypot(dx, dz) < 0.05) return null;
  const turn = angleDelta(heading, Math.atan2(dx, dz));
  if (Math.abs(turn) > GAZE_REACH) return null;
  return Math.min(GAZE_YAW, Math.max(-GAZE_YAW, turn));
}

// ---- Headphones ----

/** Nodding along to the music: how far (from behind and across the room one has to see it), and how many beats a second. */
export const BEAT_NOD = 0.26;
export const BEAT_RATE = 1.45;

/** The head's nod at `seconds` while working with headphones on: some bars with the beat, then a few without. */
export function beatNod(seconds: number, seed: number): number {
  const rate = BEAT_RATE * (0.9 + 0.2 * seed);
  const phrase = 0.5 + 0.5 * Math.cos(((seconds + seed * 11) / 11) * 2 * Math.PI);
  const gate = easeInOutSine(clamp01((phrase - 0.25) / 0.2));
  return BEAT_NOD * gate * (0.5 - 0.5 * Math.cos(seconds * rate * 2 * Math.PI));
}

// ---- Passing a colleague ----

/** A walking person nods to somebody this close to their way, at most this often. */
export const PASS_DISTANCE = 1.05;
export const PASS_GAP_MS = 25_000;
/** The same two people greet each other in passing at most this often. */
export const PASS_PAIR_GAP_MS = 120_000;

/** Whether somebody walking at `at` towards `heading` is about to pass `other`: near, and ahead or beside, not behind. */
export function passing(at: Vec2, heading: number, other: Vec2): boolean {
  const dx = other.x - at.x;
  const dz = other.z - at.z;
  const d = Math.hypot(dx, dz);
  return d > 0.2 && d <= PASS_DISTANCE && Math.abs(angleDelta(heading, Math.atan2(dx, dz))) < (75 * Math.PI) / 180;
}

/** Remembers who greeted whom, so nobody nods like a woodpecker on a busy corridor. */
export class PassingGreetings {
  private readonly people = new Map<string, number>();
  private readonly pairs = new Map<string, number>();

  /** True once: `walker` may greet `other` now (and both are written down). */
  take(walker: string, other: string, now: number): boolean {
    const pair = walker < other ? `${walker}\n${other}` : `${other}\n${walker}`;
    if (now - (this.people.get(walker) ?? -Infinity) < PASS_GAP_MS || now - (this.people.get(other) ?? -Infinity) < PASS_GAP_MS) return false;
    if (now - (this.pairs.get(pair) ?? -Infinity) < PASS_PAIR_GAP_MS) return false;
    this.people.set(walker, now);
    this.people.set(other, now);
    this.pairs.set(pair, now);
    return true;
  }
}

// ---- Asking a person for a gesture ----

export interface Cue {
  gesture: Gesture;
  /** Where to look: a place on the floor, a colleague by id, or the user (the camera). */
  at?: Vec2 | { id: string } | 'user';
  /** Seconds until it starts, so several people do not move in step. */
  delay?: number;
}

type CueListener = (cue: Cue) => boolean;
const cueListeners = new Map<string, Set<CueListener>>();

/** Plays a gesture once on the person of `memberId`. False when nobody of that id is drawn or motion is reduced. */
export function playGesture(memberId: string, cue: Cue): boolean {
  let taken = false;
  for (const listener of cueListeners.get(memberId) ?? []) taken = listener(cue) || taken;
  return taken;
}

/**
 * Test-only: while `window.__AO_OFFICE3D_GESTURE_LOG__` is an array (a browser check sets it before the view opens),
 * everything somebody really begins to do is written into it, so the check sees that a change of the team moved a
 * person and not only that a bubble came up; also the face they have now, whether their eyes are shut, and where the
 * chair of a desk (`chair:<member>`) came to rest. Nothing reads it here.
 */
export function noteGesture(id: string, what: Gesture | 'sweat' | 'worried' | 'smiling' | 'eyes-shut' | 'eyes-open' | ChairPlace): void {
  const log = (globalThis as { __AO_OFFICE3D_GESTURE_LOG__?: unknown }).__AO_OFFICE3D_GESTURE_LOG__;
  if (Array.isArray(log)) log.push({ id, what });
}

/** For Person: receive gestures for `memberId`. Returns the unsubscribe function. */
export function onGesture(memberId: string, listener: CueListener): () => void {
  let set = cueListeners.get(memberId);
  if (!set) cueListeners.set(memberId, (set = new Set()));
  set.add(listener);
  return () => {
    set.delete(listener);
    if (set.size === 0 && cueListeners.get(memberId) === set) cueListeners.delete(memberId);
  };
}

/** Gestures wait here until the person stands or sits still and has finished the last one. */
export const QUEUE_MAX = 3;
/** A gesture that could not start for this long is about something long gone. */
export const STALE_SECONDS = 15;
/** What cannot be done now is forgotten this soon: long enough for the news that it can be to come through. */
export const NOT_NOW_SECONDS = 1;
/** Somebody who has to go, or whose gesture is not true any more, lets the arms sink in this time: never from one picture to the next. */
export const LEAVE_SECONDS = 0.25;

interface Waiting extends Cue { waited: number }
/** `weight`: how much of it is still seen, 1 until it is broken off. */
export interface Playing { cue: Cue; seconds: number; weight: number }

/** What one person does now and next. `step` moves on by `dt` and gives the gesture under way, or null. */
export class GestureQueue {
  private readonly waiting: Waiting[] = [];
  current: Playing | null = null;
  private leaving = false;

  add(cue: Cue): boolean {
    // The same thing twice is once; a full queue drops the news.
    if (this.waiting.length >= QUEUE_MAX || this.waiting.some(w => w.gesture === cue.gesture)) return false;
    this.waiting.push({ ...cue, waited: 0 });
    return true;
  }

  clear(): void {
    this.waiting.length = 0;
    this.current = null;
  }

  /** Nothing of this kind any more: what waits is forgotten, what is under way is broken off. */
  drop(gesture: Gesture): void {
    for (let i = this.waiting.length - 1; i >= 0; i--) if (this.waiting[i].gesture === gesture) this.waiting.splice(i, 1);
    if (this.current?.cue.gesture === gesture) this.leaving = true;
  }

  get busy(): boolean {
    return this.current !== null || this.waiting.length > 0;
  }

  /**
   * `walking`: only gestures of the head start. `blocked`: a clip gesture is playing, nothing starts. `never`: does not
   * start now, and is forgotten if that lasts (NOT_NOW_SECONDS).
   */
  step(dt: number, walking: boolean, blocked: boolean, never?: Gesture): Playing | null {
    if (this.current) {
      this.current.seconds += dt;
      if (walking && !headOnly(this.current.cue.gesture)) this.leaving = true;
      if (this.leaving) this.current.weight -= dt / LEAVE_SECONDS;
      if (this.current.seconds >= GESTURE_SECONDS[this.current.cue.gesture] || this.current.weight <= 0) this.current = null;
    }
    for (let i = this.waiting.length - 1; i >= 0; i--) {
      const w = this.waiting[i];
      w.waited += dt;
      if (w.waited > (w.gesture === never ? NOT_NOW_SECONDS : STALE_SECONDS) + (w.delay ?? 0)) this.waiting.splice(i, 1);
    }
    if (!this.current && !blocked) {
      const next = this.waiting.findIndex(w => w.gesture !== never && w.waited >= (w.delay ?? 0) && (!walking || headOnly(w.gesture)));
      if (next >= 0) {
        this.current = { cue: this.waiting.splice(next, 1)[0], seconds: 0, weight: 1 };
        this.leaving = false;
      }
    }
    return this.current;
  }
}

// ---- On the bones ----

/** The pose a one-pose clip (`crouch`, `holding-right`, `holding-left`) gives each bone, read from the clip itself. */
export function clipPose(clips: readonly THREE.AnimationClip[], name: string): ReadonlyMap<string, THREE.Quaternion> {
  const out = new Map<string, THREE.Quaternion>();
  for (const track of clips.find(c => c.name === name)?.tracks ?? []) {
    const m = /^(.*)\.quaternion$/.exec(track.name);
    if (m) out.set(m[1], new THREE.Quaternion().fromArray(track.values, 0));
  }
  return out;
}

const LEFT = new THREE.Vector3(1, 0, 0);
const RIGHT = new THREE.Vector3(-1, 0, 0);
const dir = new THREE.Vector3();
const turnTo = new THREE.Quaternion();
const euler = new THREE.Euler(0, 0, 0, 'YXZ');

const GESTURE_BONES = ['torso', 'head', 'arm-left', 'arm-right', 'leg-left', 'leg-right'] as const;

/**
 * Lays gesture poses over the clips. Like TypingArms: `reset` before the mixer moves on, `apply` after it, because the
 * mixer writes a bone only when the clip's own value changes. Allocates nothing per frame.
 */
/** The pose of an arm that lies along `along` at bind pose, with the hand this much of the arm's length lower. */
const CARRY_LOWER = 0.4;
function lowered(pose: THREE.Quaternion | undefined, along: THREE.Vector3): THREE.Quaternion | null {
  if (!pose) return null;
  const from = along.clone().applyQuaternion(pose);
  const to = from.clone().setY(from.y - CARRY_LOWER).normalize();
  return new THREE.Quaternion().setFromUnitVectors(from, to).multiply(pose);
}

export class GestureRig {
  private readonly bones: ReadonlyArray<THREE.Object3D | null>;
  private readonly saved = GESTURE_BONES.map(() => new THREE.Quaternion());
  private readonly savedTorsoPos = new THREE.Vector3();
  private touched = false;
  private readonly crouch: ReadonlyArray<THREE.Quaternion | null>;
  private readonly carry: { left: THREE.Quaternion | null; right: THREE.Quaternion | null };

  constructor(bone: (name: string) => THREE.Object3D | null, clips: readonly THREE.AnimationClip[]) {
    this.bones = GESTURE_BONES.map(bone);
    const knees = clipPose(clips, 'crouch');
    this.crouch = GESTURE_BONES.map(name => knees.get(name) ?? null);
    this.carry = { left: lowered(clipPose(clips, 'holding-left').get('arm-left'), LEFT), right: lowered(clipPose(clips, 'holding-right').get('arm-right'), RIGHT) };
  }

  reset(): void {
    if (!this.touched) return;
    for (let i = 0; i < this.bones.length; i++) this.bones[i]?.quaternion.copy(this.saved[i]);
    this.bones[0]?.position.copy(this.savedTorsoPos);
    this.stretch(0);
    this.touched = false;
  }

  /**
   * Lays `p` over what is there: first what lasts (scene/acts.ts), then the gesture of the moment. `leftKeeps`: the left
   * arm stays as long as it is, whatever hangs on it.
   */
  add(p: GesturePose, leftKeeps = false): void {
    this.touch();
    const [torso, , left, right, legLeft, legRight] = this.bones;
    if (p.crouch > 0) {
      for (let i = 0; i < this.bones.length; i++) {
        const knee = this.crouch[i];
        if (knee) this.bones[i]?.quaternion.slerp(knee, p.crouch);
      }
    }
    if (p.legTuck > 0) {
      // Keep legs tucked down on the cushion under the blanket instead of lifting upward or poking through it.
      turnTo.setFromEuler(euler.set(p.legTuck, 0, 0));
      legLeft?.quaternion.multiply(turnTo);
      legRight?.quaternion.multiply(turnTo);
    }
    if (p.left.w > 0) left?.quaternion.slerp(turnTo.setFromUnitVectors(LEFT, dir.set(p.left.x, p.left.y, p.left.z)), p.left.w);
    if (p.right.w > 0) right?.quaternion.slerp(turnTo.setFromUnitVectors(RIGHT, dir.set(p.right.x, p.right.y, p.right.z)), p.right.w);
    if (p.reach > 0) this.stretch(p.reach, leftKeeps);
    if (p.torsoPitch !== 0 || p.torsoRoll !== 0) torso?.quaternion.multiply(turnTo.setFromEuler(euler.set(p.torsoPitch, 0, p.torsoRoll)));
    if ((p.torsoForward !== 0 || p.torsoUp !== 0) && torso) {
      torso.position.z += p.torsoForward;
      torso.position.y += p.torsoUp;
    }
    this.look(p.headYaw, p.headPitch, p.headRoll);
  }

  /** Turns the head on top of everything else. */
  look(yaw: number, pitch: number, roll = 0): void {
    if (yaw === 0 && pitch === 0 && roll === 0) return;
    this.touch();
    this.bones[1]?.quaternion.multiply(turnTo.setFromEuler(euler.set(pitch, yaw, roll)));
  }

  /** The arm that carries a folder: as the `holding-*` clips hold something out, but down in front of the belly; `grip` 0..1. */
  hold(side: 'left' | 'right', grip: number): void {
    const pose = this.carry[side];
    if (!pose || grip <= 0) return;
    this.touch();
    this.bones[side === 'left' ? 2 : 3]?.quaternion.slerp(pose, grip);
  }

  /** The arms lie along x at bind pose. */
  private stretch(by: number, leftKeeps = false): void {
    this.bones[2]?.scale.setX(leftKeeps ? 1 : 1 + by);
    this.bones[3]?.scale.setX(1 + by);
  }

  private touch(): void {
    if (this.touched) return;
    for (let i = 0; i < this.bones.length; i++) {
      const b = this.bones[i];
      if (b) this.saved[i].copy(b.quaternion);
    }
    if (this.bones[0]) this.savedTorsoPos.copy(this.bones[0].position);
    this.touched = true;
  }
}

/** The head follows what it looks at softly; `rate` as in logic/motion.ts approach. */
export function followGaze(now: number, wanted: number, dt: number): number {
  const next = approach(now, wanted, 0.997, dt);
  return Math.abs(next - wanted) < 0.002 ? wanted : next;
}
