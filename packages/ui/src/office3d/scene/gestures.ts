// Small human gestures the models have no clip for (block SW-F, design 3.1): the fist after a finished task,
// rolling the sleeves up before a rework, a wave to the user, looking at a colleague, a nod in passing, a stretch,
// and a hop with bent knees. A gesture is a pure function of its own time (gesturePose); GestureRig lays the result
// over whatever clip plays and takes it off again before the next frame. The characters have straight arms and a
// large head: arms are given as directions from the shoulder and stay clear of the head
// (test/office3d/gestures.test.ts measures that for every gesture and every moment).
import * as THREE from 'three';
import type { Vec2 } from '../logic/layout.ts';
import { angleDelta, approach, clamp01, easeInOutSine } from '../logic/motion.ts';

export type Gesture = 'pump' | 'stretch' | 'sleeves' | 'wave' | 'hop' | 'nod' | 'glance';

/** Seconds each gesture takes, coming and going included. */
export const GESTURE_SECONDS: Readonly<Record<Gesture, number>> = { pump: 1.7, stretch: 2.2, sleeves: 2.1, wave: 2.4, hop: 1.1, nod: 1.1, glance: 2.6 };
export const GESTURES = Object.keys(GESTURE_SECONDS) as readonly Gesture[];

/** Only the head takes part: fine while walking or typing. The others wait until the person has arrived. */
export function headOnly(g: Gesture): boolean {
  return g === 'nod' || g === 'glance';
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
  headPitch: number;
  headYaw: number;
  headRoll: number;
  torsoPitch: number;
  torsoRoll: number;
  /** The whole body tipped back around the hips (lying in a nap pod). */
  recline: number;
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
  return { left: { x: 1, y: 0, z: 0, w: 0 }, right: { x: -1, y: 0, z: 0, w: 0 }, headPitch: 0, headYaw: 0, headRoll: 0, torsoPitch: 0, torsoRoll: 0, recline: 0, crouch: 0, lift: 0, look: 0, turn: 0 };
}

export function clearPose(p: GesturePose): void {
  p.left.w = p.right.w = p.headPitch = p.headYaw = p.headRoll = p.torsoPitch = p.torsoRoll = p.recline = p.crouch = p.lift = p.look = p.turn = 0;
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

/** One arm held out in front and a little aside, the other hand strokes along it from the wrist to the elbow, twice. */
function sleeve(held: ArmPose, hand: ArmPose, side: number, t: number, w: number): void {
  // `side` 1: the left arm is held out (its x is positive).
  aim(held, 0.45 * side, -0.12, 0.88, w);
  const up = bump(t, 0.05, 0.55) + bump(t, 0.5, 1);
  aim(hand, side * mix(0.5, 0.74, up), 0.1 + 0.06 * up, mix(0.86, 0.64, up), w);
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
      // Yes! The fist goes up beside the head and is pulled down twice.
      const w = hold(t, end, 0.22, 0.35);
      const up = Math.max(bump(t, 0.02, 0.62), bump(t, 0.52, 1.12));
      aim(out.right, -0.62 - 0.16 * up, -0.45 + 1.0 * up, 0.62 - 0.3 * up, w);
      aim(out.left, 0.75, -0.5, 0.35, w * 0.7);
      out.headPitch = w * (0.1 - 0.24 * up);
      out.torsoPitch = w * (0.07 - 0.1 * up);
      out.lift = 0.018 * up;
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
      const swap = ramp(t, 0.95, 1.15);
      const first = scratchArms.a;
      const second = scratchArms.b;
      sleeve(first.left, first.right, 1, clamp01((t - 0.1) / 0.9), w);
      sleeve(second.right, second.left, -1, clamp01((t - 1.05) / 0.9), w);
      aim(out.left, mix(first.left.x, second.left.x, swap), mix(first.left.y, second.left.y, swap), mix(first.left.z, second.left.z, swap), w);
      aim(out.right, mix(first.right.x, second.right.x, swap), mix(first.right.y, second.right.y, swap), mix(first.right.z, second.right.z, swap), w);
      out.headPitch = 0.22 * w;
      out.headYaw = w * mix(0.16, -0.16, swap);
      out.torsoPitch = 0.05 * w;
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

/** Nodding along to the music: how far, and how many beats a second. */
export const BEAT_NOD = 0.085;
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

interface Waiting extends Cue { waited: number }

/** What one person does now and next. `step` moves on by `dt` and gives the gesture under way, or null. */
export class GestureQueue {
  private readonly waiting: Waiting[] = [];
  current: { cue: Cue; seconds: number } | null = null;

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

  get busy(): boolean {
    return this.current !== null || this.waiting.length > 0;
  }

  /** `walking`: only gestures of the head start. `blocked`: a clip gesture is playing, nothing starts. */
  step(dt: number, walking: boolean, blocked: boolean): { cue: Cue; seconds: number } | null {
    if (this.current) {
      this.current.seconds += dt;
      if (this.current.seconds >= GESTURE_SECONDS[this.current.cue.gesture] || (walking && !headOnly(this.current.cue.gesture))) this.current = null;
    }
    for (let i = this.waiting.length - 1; i >= 0; i--) {
      const w = this.waiting[i];
      w.waited += dt;
      if (w.waited > STALE_SECONDS + (w.delay ?? 0)) this.waiting.splice(i, 1);
    }
    if (!this.current && !blocked) {
      const next = this.waiting.findIndex(w => w.waited >= (w.delay ?? 0) && (!walking || headOnly(w.gesture)));
      if (next >= 0) this.current = { cue: this.waiting.splice(next, 1)[0], seconds: 0 };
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
export class GestureRig {
  private readonly bones: ReadonlyArray<THREE.Object3D | null>;
  private readonly saved = GESTURE_BONES.map(() => new THREE.Quaternion());
  private touched = false;
  private readonly crouch: ReadonlyArray<THREE.Quaternion | null>;
  private readonly carry: { left: THREE.Quaternion | null; right: THREE.Quaternion | null };

  constructor(bone: (name: string) => THREE.Object3D | null, clips: readonly THREE.AnimationClip[]) {
    this.bones = GESTURE_BONES.map(bone);
    const knees = clipPose(clips, 'crouch');
    this.crouch = GESTURE_BONES.map(name => knees.get(name) ?? null);
    this.carry = { left: clipPose(clips, 'holding-left').get('arm-left') ?? null, right: clipPose(clips, 'holding-right').get('arm-right') ?? null };
  }

  reset(): void {
    if (!this.touched) return;
    for (let i = 0; i < this.bones.length; i++) this.bones[i]?.quaternion.copy(this.saved[i]);
    this.touched = false;
  }

  /** Lays `p` over what is there: first what lasts (scene/acts.ts), then the gesture of the moment. */
  add(p: GesturePose): void {
    this.touch();
    const [torso, , left, right] = this.bones;
    if (p.crouch > 0) {
      for (let i = 0; i < this.bones.length; i++) {
        const knee = this.crouch[i];
        if (knee) this.bones[i]?.quaternion.slerp(knee, p.crouch);
      }
    }
    if (p.left.w > 0) left?.quaternion.slerp(turnTo.setFromUnitVectors(LEFT, dir.set(p.left.x, p.left.y, p.left.z)), p.left.w);
    if (p.right.w > 0) right?.quaternion.slerp(turnTo.setFromUnitVectors(RIGHT, dir.set(p.right.x, p.right.y, p.right.z)), p.right.w);
    if (p.torsoPitch !== 0 || p.torsoRoll !== 0) torso?.quaternion.multiply(turnTo.setFromEuler(euler.set(p.torsoPitch, 0, p.torsoRoll)));
    this.look(p.headYaw, p.headPitch, p.headRoll);
  }

  /** Turns the head on top of everything else. */
  look(yaw: number, pitch: number, roll = 0): void {
    if (yaw === 0 && pitch === 0 && roll === 0) return;
    this.touch();
    this.bones[1]?.quaternion.multiply(turnTo.setFromEuler(euler.set(pitch, yaw, roll)));
  }

  /** The arm that holds a folder out, as the `holding-*` clips do; `grip` 0..1. */
  hold(side: 'left' | 'right', grip: number): void {
    const pose = this.carry[side];
    if (!pose || grip <= 0) return;
    this.touch();
    this.bones[side === 'left' ? 2 : 3]?.quaternion.slerp(pose, grip);
  }

  private touch(): void {
    if (this.touched) return;
    for (let i = 0; i < this.bones.length; i++) {
      const b = this.bones[i];
      if (b) this.saved[i].copy(b.quaternion);
    }
    this.touched = true;
  }
}

/** The head follows what it looks at softly; `rate` as in logic/motion.ts approach. */
export function followGaze(now: number, wanted: number, dt: number): number {
  const next = approach(now, wanted, 0.997, dt);
  return Math.abs(next - wanted) < 0.002 ? wanted : next;
}
