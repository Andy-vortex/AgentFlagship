// How a person moves: walking a route and turning (a pure step per frame), the gentle working lean and the
// typing arms (computed, the models have no typing clip), one-shot emotes (`emote-yes`, `emote-no`) that
// other parts of the view can ask for, and one shared skeleton per person.
// The step and the swing functions are pure and covered by test/office3d/personMotion.test.ts.
import * as THREE from 'three';
import type { MemberAid } from '@agent-office/shared';
import { SEAT_Y, pathLength, pointAlong, walkPath, type Spot, type Vec2 } from '../logic/layout.ts';
import { canHop, footingOf, howTo, isWheeled } from '../logic/aids.ts';
import { poseAlong, type Pose, type Route } from '../logic/wheelRoute.ts';
import { angleDelta, approach, easeInOutSine, walkDuration } from '../logic/motion.ts';

/** Animation clips of the Kenney mini characters used here (each model has 32). */
export const CLIPS = {
  idle: 'idle', walk: 'walk', sit: 'sit', yes: 'emote-yes', no: 'emote-no', wave: 'interact-right', waveLeft: 'interact-left', pickUp: 'pick-up', jump: 'jump',
  wheelSit: 'wheelchair-sit', wheelMove: 'wheelchair-move-forward',
} as const;
export type ClipName = (typeof CLIPS)[keyof typeof CLIPS];

/**
 * One-shot gestures: a nod (`emote-yes`, for example on payday), a head shake (`emote-no`, rework or failure),
 * a wave / hand-over (`interact-right`, coming in and handing a folder over) and picking something up
 * (`pick-up`, before carrying a folder over; block WU6), and a jump for joy (`jump`, a company milestone; block U17).
 */
export type Emote = typeof CLIPS.yes | typeof CLIPS.no | typeof CLIPS.wave | typeof CLIPS.pickUp | typeof CLIPS.jump;
export const EMOTES: readonly Emote[] = [CLIPS.yes, CLIPS.no, CLIPS.wave, CLIPS.pickUp, CLIPS.jump];
/** An emote plays its clip this many times, then the person goes back to sitting or standing. */
export const EMOTE_REPEATS = 2;

/**
 * The clip an emote plays: a seated person nods instead (the jump's legs would go through the chair) and raises the arms
 * (cheerSwing), and so does somebody whose aid makes jumping wrong (logic/aids.ts canHop). With a cane nobody bends
 * down to pick something up: they reach out for it.
 */
export function emoteClip(emote: Emote, pose: Spot['pose'], aid?: MemberAid | null): Emote {
  if (emote === CLIPS.pickUp && howTo('pick', footingOf(aid, pose === 'sit')) === 'instead') return CLIPS.wave;
  return emote === CLIPS.jump && (pose === 'sit' || !canHop(aid)) ? CLIPS.yes : emote;
}

/** How often an emote's clip runs: a jump once, the others EMOTE_REPEATS times. */
export function emoteRepeats(emote: Emote): number {
  return emote === CLIPS.jump ? 1 : EMOTE_REPEATS;
}

/** The jump's height and time: the clip only moves arms and legs, so the body is lifted here. */
export const HOP_HEIGHT = 0.16;
export const HOP_SEATED = 0.05;
export const HOP_SECONDS = 0.5;

/** Height above the resting place `seconds` into a hop; 0 before, after and at both ends, and for whom no jump suits. */
export function hopHeight(seconds: number, pose: Spot['pose'], aid?: MemberAid | null): number {
  if (!canHop(aid) || !(seconds > 0) || seconds >= HOP_SECONDS) return 0;
  return (pose === 'sit' ? HOP_SEATED : HOP_HEIGHT) * Math.sin((seconds / HOP_SECONDS) * Math.PI);
}

/** The arms go up for this long, with a small wave at the top. */
export const CHEER_SECONDS = 1.4;
export const CHEER_RAISE = 1.15;

/** How far both arms are raised `seconds` into a cheer (TypingArms: positive raises the hand); 0 before, after and at both ends. */
export function cheerSwing(seconds: number): { left: number; right: number } {
  if (!(seconds > 0) || seconds >= CHEER_SECONDS) return { left: 0, right: 0 };
  const up = easeInOutSine(Math.min(1, seconds / 0.2, (CHEER_SECONDS - seconds) / 0.3));
  const wave = 0.18 * Math.sin(seconds * 16);
  return { left: up * (CHEER_RAISE + wave), right: up * (CHEER_RAISE - wave) };
}

// ---- Walking and turning ----

export interface Walk {
  path: Vec2[];
  length: number;
  /** Seconds. */
  duration: number;
  elapsed: number;
  /** Seconds they still stay where they are, to let somebody else pass (scene/traffic.ts). */
  wait?: number;
  /** A way found round others (logic/wheelRoute.ts): where they look at each point is part of it, and it ends where it ends. */
  route?: Route;
}

/** How fast somebody turns into the way they walk, per second. */
export const TURNING = 10;

/** A walk along a found way, `wait` seconds from now. */
export function routeWalk(route: Route, wait: number, longest = Infinity): Walk {
  const length = route.marks[route.marks.length - 1];
  return { path: route.path, length, duration: Math.min(walkDuration(length), longest), elapsed: 0, wait, route };
}

/** Where a walk has them in `seconds` from now. */
export function walkPose(w: Walk, seconds: number, out?: Pose): Pose {
  const elapsed = w.elapsed + Math.max(0, seconds - (w.wait ?? 0));
  const d = easeInOutSine(elapsed / w.duration) * w.length;
  return w.route ? poseAlong(w.route, d, out) : pointAlong(w.path, d);
}

/** One frame along a found way, written into `state`; true: arrived. */
function followRoute(state: MotionState, w: Walk, dt: number): boolean {
  if (w.wait) w.wait = Math.max(0, w.wait - dt);
  else w.elapsed += dt;
  const p = walkPose(w, 0);
  state.pos.x = p.x;
  state.pos.z = p.z;
  state.heading = p.heading;
  return w.elapsed >= w.duration;
}

export interface MotionState {
  pos: Vec2;
  heading: number;
  /** Height of the feet: SEAT_Y while sitting, 0 standing. */
  y: number;
  walk: Walk | null;
}

export function restingAt(spot: Spot): MotionState {
  return { pos: { x: spot.x, z: spot.z }, heading: spot.rotationY, y: spot.pose === 'sit' ? SEAT_Y : 0, walk: null };
}

/**
 * A walk from where the person is to `to`. `at` is the place the person was going to or sitting at: from a
 * place the walk leaves along its way; mid-walk it heads straight for the corridor (walkPath).
 */
/** `longest`: they hurry when the way would take more seconds than this. */
export function startWalk(state: MotionState, at: Spot, to: Spot, longest = Infinity): Walk {
  const from = state.walk ? { x: state.pos.x, z: state.pos.z } : { x: state.pos.x, z: state.pos.z, way: at.way };
  const path = walkPath(from, to);
  const length = pathLength(path);
  return { path, length, duration: Math.min(walkDuration(length), longest), elapsed: 0 };
}

export interface MotionStep {
  state: MotionState;
  /** True on the step a walk ends. */
  arrived: boolean;
  /** Nothing left to move or turn: the frame driver may stop rendering for this person. */
  settled: boolean;
}

/** Frames slower than this advance by this much, so a stall never teleports anyone. */
export const MAX_STEP_SECONDS = 0.1;

/** One frame of movement towards `target`: along the walk if there is one, else turning and sitting down. */
export function stepMotion(state: MotionState, target: Spot, rawDt: number): MotionStep {
  const dt = Math.min(Math.max(0, rawDt), MAX_STEP_SECONDS);
  if (state.walk) {
    const w = { ...state.walk, elapsed: state.walk.elapsed + dt };
    const p = pointAlong(w.path, easeInOutSine(w.elapsed / w.duration) * w.length);
    const heading = state.heading + angleDelta(state.heading, p.heading) * Math.min(1, dt * 10);
    const y = approach(state.y, 0, 0.995, dt);
    if (w.elapsed >= w.duration) {
      return { state: { pos: { x: target.x, z: target.z }, heading, y, walk: null }, arrived: true, settled: false };
    }
    return { state: { pos: { x: p.x, z: p.z }, heading, y, walk: w }, arrived: false, settled: false };
  }
  const turn = angleDelta(state.heading, target.rotationY);
  const seat = target.pose === 'sit' ? SEAT_Y : 0;
  let heading = state.heading + turn * Math.min(1, dt * 8);
  let y = approach(state.y, seat, 0.995, dt);
  const settled = Math.abs(turn) < 0.002 && Math.abs(y - seat) < 0.001;
  if (settled) {
    heading = target.rotationY;
    y = seat;
  }
  return { state: { pos: state.pos, heading, y, walk: null }, arrived: false, settled };
}

/**
 * stepMotion for the frame loop: the same step, written into `state` itself (its `pos` and `walk` are
 * changed in place) and answered with one shared result object, so a frame allocates nothing for a person
 * who is not walking. The result is only valid until the next call.
 */
const ADVANCE_RESULT = { arrived: false, settled: false };
export function advanceMotion(state: MotionState, target: Spot, rawDt: number): Readonly<{ arrived: boolean; settled: boolean }> {
  const dt = Math.min(Math.max(0, rawDt), MAX_STEP_SECONDS);
  const w = state.walk;
  if (w?.route) {
    ADVANCE_RESULT.settled = false;
    ADVANCE_RESULT.arrived = followRoute(state, w, dt);
    if (!w.wait) state.y = approach(state.y, 0, 0.995, dt);
    if (ADVANCE_RESULT.arrived) state.walk = null;
    return ADVANCE_RESULT;
  }
  if (w) {
    // Somebody else goes first.
    const go = Math.max(0, dt - (w.wait ?? 0));
    if (w.wait) w.wait = Math.max(0, w.wait - dt);
    w.elapsed += go;
    const p = pointAlong(w.path, easeInOutSine(w.elapsed / w.duration) * w.length);
    state.heading += angleDelta(state.heading, p.heading) * Math.min(1, go * TURNING);
    state.y = approach(state.y, 0, 0.995, go);
    ADVANCE_RESULT.settled = false;
    if (w.elapsed >= w.duration) {
      state.pos.x = target.x;
      state.pos.z = target.z;
      state.walk = null;
      ADVANCE_RESULT.arrived = true;
    } else {
      state.pos.x = p.x;
      state.pos.z = p.z;
      ADVANCE_RESULT.arrived = false;
    }
    return ADVANCE_RESULT;
  }
  const turn = angleDelta(state.heading, target.rotationY);
  const seat = target.pose === 'sit' ? SEAT_Y : 0;
  state.heading += turn * Math.min(1, dt * 8);
  state.y = approach(state.y, seat, 0.995, dt);
  const settled = Math.abs(turn) < 0.002 && Math.abs(state.y - seat) < 0.001;
  if (settled) {
    state.heading = target.rotationY;
    state.y = seat;
  }
  ADVANCE_RESULT.arrived = false;
  ADVANCE_RESULT.settled = settled;
  return ADVANCE_RESULT;
}

/** The looping clip for a pose. In a wheelchair one always sits: a manual one is pushed on the way, a powered one drives. */
export function baseClip(walking: boolean, pose: Spot['pose'] | undefined, aid?: MemberAid | null): ClipName {
  if (isWheeled(aid)) return walking && aid !== 'wheelchair-power' ? CLIPS.wheelMove : CLIPS.wheelSit;
  return walking ? CLIPS.walk : pose === 'sit' ? CLIPS.sit : CLIPS.idle;
}

// ---- Working: lean and typing arms ----

/** The working lean: towards the screen by up to this angle, one slow cycle every few seconds. */
export const WORK_LEAN = 0.06;
export const WORK_PERIOD = 2.6;
/** Typing: each hand dips by up to this angle (radians) around its shoulder, the two arms out of step. */
export const TYPING_AMPLITUDE = 0.14;
/** Typing taps per second, give or take a little per person. */
export const TYPING_RATE = 3.2;

export function workLean(seconds: number): number {
  return WORK_LEAN * (0.5 - 0.5 * Math.cos(seconds * ((2 * Math.PI) / WORK_PERIOD)));
}

/** A number in [0, 1) fixed by the id, so people do not type in step with each other. */
export function personSeed(id: string): number {
  let h = 0x811c9dc5;
  for (let i = 0; i < id.length; i++) h = Math.imul(h ^ id.charCodeAt(i), 0x01000193) >>> 0;
  return h / 2 ** 32;
}

/**
 * Typing arm angles at `seconds`: small quick dips, the arms out of step, with a short pause every few
 * seconds (as if reading). Both are 0 or below (an arm only ever dips towards the keyboard) and at most
 * TYPING_AMPLITUDE in size.
 */
export function typingSwing(seconds: number, seed: number): { left: number; right: number } {
  const rate = TYPING_RATE * (0.85 + 0.3 * seed);
  const phase = seconds * rate * 2 * Math.PI + seed * 2 * Math.PI;
  // Every ~4 s a pause of about a second, eased in and out.
  const burst = 0.5 + 0.5 * Math.cos(((seconds + seed * 4) / 4) * 2 * Math.PI);
  const gate = Math.min(1, Math.max(0, (burst - 0.15) / 0.3));
  const dip = (v: number) => -TYPING_AMPLITUDE * gate * (0.5 - 0.5 * Math.cos(v));
  return { left: dip(phase), right: dip(phase + Math.PI) };
}

/**
 * The typing dip on top of the clip's pose. The Kenney arms reach out sideways from the shoulder; turning
 * them around their own Z axis moves the hand up and down, mirrored between left and right (a negative
 * swing lowers the hand). The mixer only writes a bone when the clip's value changes, and the sitting clip
 * holds still, so the dip is undone explicitly: `reset` before the mixer runs, `apply` after.
 */
export class TypingArms {
  private readonly left: THREE.Object3D | null;
  private readonly right: THREE.Object3D | null;
  /** One saved quaternion per arm, reused every frame (no allocation in the frame loop). */
  private readonly saved = new Map<THREE.Object3D, THREE.Quaternion>();
  private readonly turned: THREE.Object3D[] = [];

  constructor(left: THREE.Object3D | null, right: THREE.Object3D | null) {
    this.left = left;
    this.right = right;
  }

  /** Puts the arms back where the clip left them. */
  reset(): void {
    for (const bone of this.turned) bone.quaternion.copy(this.saved.get(bone) as THREE.Quaternion);
    this.turned.length = 0;
  }

  apply(swing: { left: number; right: number }): void {
    this.reset();
    this.turn(this.left, swing.left);
    this.turn(this.right, -swing.right);
  }

  private turn(bone: THREE.Object3D | null, angle: number): void {
    if (!bone) return;
    let q = this.saved.get(bone);
    if (!q) {
      q = new THREE.Quaternion();
      this.saved.set(bone, q);
    }
    q.copy(bone.quaternion);
    this.turned.push(bone);
    bone.rotateZ(angle);
  }
}

/**
 * Turn of the right arm while something is held: forward and a little out, the hand at chest height. The arm
 * points along -x at bind pose; the held thing is turned back by the same amount (scene/dress.ts), so
 * a cup stays level whatever the legs do.
 */
export const HOLD_TURN = new THREE.Quaternion().setFromAxisAngle(new THREE.Vector3(1, 0, 0), 0.12)
  .multiply(new THREE.Quaternion().setFromAxisAngle(new THREE.Vector3(0, 1, 0), 1.05));

/** Seconds the arm takes from holding something to a gesture and back. */
export const GRIP_SECONDS = 0.18;

/** The next grip (HoldingArm.apply): towards 0 while a gesture uses the arm, otherwise back to 1. */
export function nextGrip(grip: number, gesturing: boolean, dt: number): number {
  return Math.min(1, Math.max(0, grip + (gesturing ? -dt : dt) / GRIP_SECONDS));
}

/** On the way the hand with a cane or a crutch swings this far to and fro, and a white cane from side to side. */
const AID_SWING = 0.2;
const AID_SWEEP = 0.34;

/** How the arm with a held aid moves `seconds` into a walk, on top of its resting turn; still while standing. */
export function aidSwing(aid: MemberAid, walking: boolean, seconds: number): { forward: number; aside: number } {
  if (!walking) return { forward: 0, aside: 0 };
  const swing = Math.sin(seconds * 2 * Math.PI * 1.5);
  return aid === 'white-cane' ? { forward: 0, aside: AID_SWEEP * Math.sin(seconds * 2 * Math.PI) } : { forward: AID_SWING * swing, aside: 0 };
}

const swingScratch = { turn: new THREE.Quaternion(), axis: { x: new THREE.Vector3(1, 0, 0), y: new THREE.Vector3(0, 1, 0) } };

/** Holds an arm still in `turn` (HOLD_TURN of the right arm) on top of whatever clip plays; used like TypingArms. */
export class HoldingArm {
  private readonly arm: THREE.Object3D | null;
  private readonly turn: THREE.Quaternion;
  private readonly saved = new THREE.Quaternion();
  private held = false;

  constructor(arm: THREE.Object3D | null, turn: THREE.Quaternion = HOLD_TURN) {
    this.arm = arm;
    this.turn = turn;
  }

  /** Puts the arm back where the clip left it (before the mixer moves on). */
  reset(): void {
    if (this.held) this.arm?.quaternion.copy(this.saved);
    this.held = false;
  }

  /**
   * `grip` 0..1: how much of the holding pose, so a gesture takes the arm over and gives it back without a jump.
   * `swing` moves the arm on from there (aidSwing). `upright`: by the hips and not by the chest, so what stands on the
   * floor stays there while its owner breathes.
   */
  apply(grip = 1, swing?: { forward: number; aside: number }, upright = false): void {
    if (!this.arm || this.held || grip <= 0) return;
    this.saved.copy(this.arm.quaternion);
    if (grip >= 1) this.arm.quaternion.copy(this.turn);
    else this.arm.quaternion.slerp(this.turn, grip);
    if (swing?.forward) this.arm.quaternion.premultiply(swingScratch.turn.setFromAxisAngle(swingScratch.axis.x, swing.forward));
    if (swing?.aside) this.arm.quaternion.premultiply(swingScratch.turn.setFromAxisAngle(swingScratch.axis.y, swing.aside));
    if (upright && this.arm.parent) this.arm.quaternion.premultiply(swingScratch.turn.copy(this.arm.parent.quaternion).invert());
    this.held = true;
  }
}

// ---- One-shot emotes: the entry point for the rest of the view ----

type EmoteListener = (emote: Emote) => boolean;
const emoteListeners = new Map<string, Set<EmoteListener>>();

/**
 * Plays `emote-yes` or `emote-no` once on the person of `memberId` (B16 payday uses `emote-yes`).
 * Returns true when a person in a mounted 3D office took it (a walking person plays it on arrival);
 * false when nobody of that id is drawn, or with reduced motion (then nothing moves; show the news some
 * other way, for example a notice).
 */
export function playEmote(memberId: string, emote: Emote): boolean {
  if (!EMOTES.includes(emote)) return false;
  let taken = false;
  for (const listener of emoteListeners.get(memberId) ?? []) taken = listener(emote) || taken;
  return taken;
}

/** For Person: receive emotes for `memberId`. Returns the unsubscribe function. */
export function onEmote(memberId: string, listener: EmoteListener): () => void {
  let set = emoteListeners.get(memberId);
  if (!set) emoteListeners.set(memberId, (set = new Set()));
  set.add(listener);
  return () => {
    set.delete(listener);
    if (set.size === 0 && emoteListeners.get(memberId) === set) emoteListeners.delete(memberId);
  };
}

// ---- Who is on their way: for the timetable of the episodes (logic/handoff.ts keepWaiting) ----

const onTheirWay = new Set<string>();
const arrivalListeners = new Set<(memberId: string) => void>();

/** Person says so when somebody sets off or is asked to (`going`), and when they are there, or not drawn any more. */
export function reportWay(memberId: string, going: boolean): void {
  if (going) onTheirWay.add(memberId);
  else {
    onTheirWay.delete(memberId);
    for (const listener of arrivalListeners) listener(memberId);
  }
}

export function isOnTheWay(memberId: string): boolean {
  return onTheirWay.has(memberId);
}

/** Calls `listener` whenever somebody got where they were going. Returns the unsubscribe function. */
export function onArrival(listener: (memberId: string) => void): () => void {
  arrivalListeners.add(listener);
  return () => { arrivalListeners.delete(listener); };
}

/** Phases that start with a head shake when a member enters them (design 2.3). */
export function emoteForPhaseChange(before: string | undefined, after: string | undefined): Emote | null {
  if (after === before) return null;
  return after === 'reworking' || after === 'failed' ? CLIPS.no : null;
}

// ---- One skeleton per person ----

function sameBones(a: THREE.Skeleton, b: THREE.Skeleton): boolean {
  if (a.bones.length !== b.bones.length) return false;
  for (let i = 0; i < a.bones.length; i++) {
    if (a.bones[i] !== b.bones[i]) return false;
    const ia = a.boneInverses[i];
    const ib = b.boneInverses[i];
    if (!ia || !ib) return false;
    for (let k = 0; k < 16; k++) if (Math.abs(ia.elements[k] - ib.elements[k]) > 1e-6) return false;
  }
  return true;
}

/**
 * SkeletonUtils.clone gives every skinned mesh of a character (body, head) its own Skeleton over the same
 * bones, and the renderer uploads one bone texture per Skeleton. Meshes whose skeletons have the same bones
 * and the same bind inverses get the first one's, so a person costs one bone texture. Returns the distinct
 * skeletons left (to dispose).
 */
export function shareSkeletons(root: THREE.Object3D): THREE.Skeleton[] {
  const kept: THREE.Skeleton[] = [];
  root.traverse(o => {
    const mesh = o as THREE.SkinnedMesh;
    if (!mesh.isSkinnedMesh) return;
    const same = kept.find(s => sameBones(s, mesh.skeleton));
    if (same) mesh.skeleton = same;
    else kept.push(mesh.skeleton);
  });
  return kept;
}
