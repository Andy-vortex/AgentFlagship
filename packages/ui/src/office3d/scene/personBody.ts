// One person's body language, frame by frame (block SW-F): the act they are at, the gesture of the moment, a folder
// held out, where the head looks and the drop of sweat, laid over the clips Person.tsx plays. Kept out of React: it
// changes every frame and nothing renders because of it. test/office3d/personBody.test.ts.
import type * as THREE from 'three';
import type { MemberAid } from '@agent-office/shared';
import { footingOf, howTo, type Footing, type How } from '../logic/aids.ts';
import type { Spot, Vec2 } from '../logic/layout.ts';
import { angleDelta } from '../logic/motion.ts';
import { ACT_FADE, ACT_ONCE, actPose, asleepInPicture, scalePose, usesHands, type Act } from './acts.ts';
import {
  GAZE_PITCH, GestureQueue, PassingGreetings, beatNod, clearPose, emptyPose, followGaze, gazeYaw, gentle, gesturePose, headOnly, mirrorPose, noteGesture, oneHandPose, passing, playGesture, type Cue, type GesturePose, type GestureRig,
} from './gestures.ts';
import { personSeed, type MotionState } from './personMotion.ts';
import type { SceneRuntime } from './sceneContext.ts';
import type { SweatDrop } from './sweat.ts';

/** Hips and eyes above the feet, the same in every character. */
const HIP_Y = 0.176;
const HEAD_Y = 0.5;
/**
 * Holder offset for a reclined body: tipped back around the hips, nestled into the cushion inside the hood,
 * scaled by the wearer's stature so taller/deeper builds tuck further back and feet stay inside the pod base.
 */
export function reclineOffset(recline: number, stature: readonly [number, number, number] = [1, 1, 1]): [number, number, number] {
  if (recline <= 0) return [0, 0, 0];
  const s = Math.sin(recline);
  const [, sy, sz] = stature;
  const hip = HIP_Y * sy;
  // Sit slightly higher on the cushion so legs/shoes clear the curved lower pod shell, and shift back for taller/deeper builds.
  const yLift = 0.06 * s + (1 - sy) * 0.025 * s;
  const zBack = -0.052 * s - Math.max(0, sz - 1) * 0.045 * s - Math.max(0, sy - 1) * 0.025 * s;
  return [0, hip - hip * Math.cos(recline) + yLift, hip * s + zBack];
}
/** A walking person looks out for colleagues this often. */
const LOOK_OUT_SECONDS = 0.2;
/** A frame after a rest moves things on by this much at most. */
export const FIRST_STEP = 0.1;
/** Every sixth person or so is left-handed. */
const LEFT_HANDED = 0.84;

/** The shoulders go with the beat by this much of the head's nod. */
const BEAT_LEAN = 0.35;

/** Who greeted whom in passing, for everybody in the room. */
const greetings = new PassingGreetings();

export interface Wanted {
  act?: Act;
  gaze?: Vec2;
  carrying: boolean;
  headphones: boolean;
  /** The aid they use: what they do and how is up to logic/aids.ts MOVES. */
  aid?: MemberAid | null;
  /** Never leaves the seat (ScenePerson.seatFixed): the same as with wheels. */
  seatFixed?: boolean;
  /** Their task does not go on now (paused, or it went wrong): nobody rolls their sleeves up for it. */
  stopped?: boolean;
  /** Character build scale [x, y, z] from logic/profile.ts statureOf(model), used for pod fit. */
  stature?: readonly [number, number, number];
}

export interface BodyFrame {
  /** Seconds since the last frame, however long ago that was, and by the clock. */
  dt: number;
  seconds: number;
  typing: boolean;
  /** A clip of the whole body plays or waits (personMotion.ts emotes): the head is its own, gestures wait. */
  emoting: boolean;
  /** The right hand holds something now. */
  handFull: boolean;
}

export class PersonBody {
  /** The hand a folder is carried in. */
  folderHand: 'left' | 'right' = 'right';
  /** The eyes are closed: a state, so with reduced motion too. Awake on the way, during a gesture and while cheering. */
  asleep = false;
  private readonly id: string;
  private readonly runtime: SceneRuntime;
  private sweat: SweatDrop | null = null;
  private readonly key: string;
  private readonly seed: number;
  private readonly queue = new GestureQueue();
  private readonly pose = emptyPose();
  private readonly place: Vec2 = { x: 0, z: 0 };
  private wanted: Wanted = { carrying: false, headphones: false };
  private doing: Act | null = null;
  private doingHow: How = 'do';
  private actSeconds = 0;
  private actWeight = 0;
  private yaw = 0;
  private pitch = 0;
  private carry = 0;
  private lookOut = 0;
  /** Frames were asked for after the last one, so the time since then is the time of what goes on. */
  private moving = false;
  /** The gesture under way began standing: they turn to whom it is for. */
  private stood = false;

  constructor(id: string, runtime: SceneRuntime) {
    this.id = id;
    this.runtime = runtime;
    this.key = 'body:' + id;
    this.seed = personSeed(id);
  }

  /** What lasts. `handFull`: something is held in the right hand, so a folder goes into the left one, unless that has a cane. */
  want(next: Wanted, handFull: boolean): void {
    if (next.carrying && !this.wanted.carrying) this.folderHand = handFull && footingOf(next.aid, false) !== 'cane' ? 'left' : 'right';
    if (next.stopped && !this.wanted.stopped) this.queue.drop('sleeves');
    this.wanted = next;
    this.runtime.setMoving(this.key, true);
  }

  /** A gesture to play; false with reduced motion or when too much is waiting. */
  take(cue: Cue): boolean {
    if (this.runtime.reducedMotion || !this.queue.add(cue)) return false;
    this.runtime.setMoving(this.key, true, gentle(cue.gesture));
    return true;
  }

  /** The drop of sweat to move, or null when it is gone. */
  sweats(drop: SweatDrop | null): void {
    this.sweat = drop;
    if (drop) noteGesture(this.id, 'sweat');
  }

  stop(): void {
    this.queue.clear();
    this.runtime.setMoving(this.key, false);
    this.runtime.stirs(this.id, false);
  }

  /** On the treadmill, and the animations run. */
  get running(): boolean {
    return this.doing === 'run' && this.runtime.animate && !this.runtime.reducedMotion;
  }

  /** True while this person has an active act, gesture, sweat drop, or unfinished gaze/carry transition. */
  get needsFrame(): boolean {
    return this.moving || this.sweat !== null || this.doing !== null || this.queue.busy || (!this.runtime.reducedMotion && this.wanted.act !== undefined);
  }

  get handsOverLeft(): boolean {
    return this.wanted.carrying && this.folderHand === 'left';
  }

  /**
   * Lays everything over the clips, after the mixer and the typing arms. `group` is the person's own group, already at
   * its place. Says whether the arms are in use (something held then moves with the arm).
   */
  frame(rig: { gestures: GestureRig; holder: THREE.Object3D }, group: THREE.Object3D, camera: THREE.Camera, s: MotionState, target: Spot, f: BodyFrame): boolean {
    const still = this.runtime.reducedMotion;
    const walking = s.walk !== null;
    // By the clock and not by the frame: what keeps somebody in their place for a gesture (logic/gestureCues.ts) goes by
    // the clock too, and with few frames a second a gesture that is late would be broken off half way. The first frame
    // after a rest is another matter: nothing went on before it.
    const dt = this.moving ? f.dt : Math.min(f.dt, FIRST_STEP);
    if (still && this.queue.busy) this.queue.clear();
    const footing: Footing = this.wanted.seatFixed ? 'wheels' : footingOf(this.wanted.aid, target.pose === 'sit' && !walking);
    const acting = this.act(rig, group, walking, still, dt, footing);
    if (walking && !still) this.greet(s, dt);

    const last = this.queue.current;
    const now = still ? null : this.queue.step(dt, walking, f.emoting, this.wanted.stopped ? 'sleeves' : undefined);
    if (now && now !== last) {
      noteGesture(this.id, now.cue.gesture);
      this.stood = target.pose === 'stand' && !walking;
    }
    const stirring = walking || now !== null || f.emoting;
    this.asleep = asleepInPicture(this.wanted, target.pose, stirring);
    // Told only of those who would be asleep otherwise: the Zz goes while they are up.
    this.runtime.stirs(this.id, stirring && asleepInPicture(this.wanted, target.pose, false));
    const arms = now !== null && !headOnly(now.cue.gesture);
    let yaw = 0;
    let pitch = 0;
    let turn = 0;
    if (now) {
      const how = howTo(now.cue.gesture, footing);
      const p = scalePose((how === 'instead' ? oneHandPose : gesturePose)(now.cue.gesture, now.seconds, this.pose), now.weight);
      if (arms && footing !== 'cane' && (f.handFull || this.seed > LEFT_HANDED)) mirrorPose(p);
      // A cup does not get longer with the arm.
      if (f.handFull) p.reach = 0;
      keepFooting(p, how, footing);
      const at = this.lookingAt(now.cue, camera);
      if (at) {
        const dx = at.x - s.pos.x;
        const dz = at.z - s.pos.z;
        // Somebody standing turns to whom they wave to; somebody seated only turns the head.
        if (this.stood) turn = angleDelta(s.heading, Math.atan2(dx, dz)) * p.turn;
        const look = gazeYaw(s.pos, s.heading + turn, at);
        if (look !== null) {
          yaw = look * p.look;
          if (now.cue.at === 'user') pitch = -Math.min(GAZE_PITCH, Math.max(0, Math.atan2(camera.position.y - s.y - HEAD_Y, Math.hypot(dx, dz)))) * p.look;
        }
      }
      rig.gestures.add(p, footing === 'cane');
      // Off a chair it is a bounce, and nobody sinks into the seat.
      group.position.y += target.pose === 'sit' ? Math.max(0, p.lift) * 0.4 : p.lift;
    } else if (this.wanted.gaze && !walking) yaw = gazeYaw(s.pos, s.heading, this.wanted.gaze) ?? 0;
    // A head that shakes or nods by itself looks ahead.
    if (f.emoting) yaw = pitch = 0;
    this.yaw = still ? yaw : followGaze(this.yaw, yaw, dt);
    this.pitch = still ? pitch : followGaze(this.pitch, pitch, dt);
    const beat = f.typing && this.wanted.headphones && !f.emoting && !arms ? beatNod(f.seconds, this.seed) : 0;
    if (beat > 0) {
      clearPose(this.pose);
      this.pose.torsoPitch = beat * BEAT_LEAN;
      rig.gestures.add(this.pose);
    }
    rig.gestures.look(this.yaw, this.pitch + beat);
    group.rotation.y = s.heading + turn;

    const carry = this.wanted.carrying ? 1 : 0;
    this.carry = still ? carry : fade(this.carry, carry, dt);
    if (!f.emoting) rig.gestures.hold(this.folderHand, this.carry);

    if (this.sweat) {
      const dx = camera.position.x - s.pos.x;
      const dz = camera.position.z - s.pos.z;
      const h = group.rotation.y;
      this.sweat.move(still || !this.runtime.animate || this.runtime.everyDrop ? null : f.seconds + this.seed * 3, dx * Math.cos(h) - dz * Math.sin(h), Math.hypot(dx, camera.position.y - group.position.y - HEAD_Y, dz));
    }
    const moving = acting || this.queue.busy || this.yaw !== yaw || this.pitch !== pitch || this.carry !== carry;
    this.moving = moving;
    this.runtime.setMoving(this.key, moving, !acting && this.carry === carry && (now === null || gentle(now.cue.gesture)));
    return arms || (this.actWeight > 0 && usesHands(this.doing));
  }

  /** The act comes, goes on, goes; another one (or a changed aid footing for the same act) waits until the last has faded out. True while it has to be drawn anew. */
  private act(rig: { gestures: GestureRig; holder: THREE.Object3D }, group: THREE.Object3D, walking: boolean, still: boolean, dt: number, footing: Footing): boolean {
    const asked = walking || still ? null : this.wanted.act ?? null;
    const nextHow: How = asked ? howTo(asked, footing) : 'not';
    const next = asked && nextHow !== 'not' ? asked : null;
    let same = this.doing === next && (next === null || this.doingHow === nextHow);
    if (!same && (this.actWeight <= 0 || still)) {
      this.doing = next;
      this.doingHow = nextHow;
      this.actSeconds = 0;
      this.actWeight = 0;
      same = true;
    }
    rig.holder.position.set(0, 0, 0);
    if (!this.doing) return false;
    const to = same ? 1 : 0;
    this.actWeight = fade(this.actWeight, to, dt);
    const once = ACT_ONCE[this.doing];
    const playing = once !== undefined && this.actSeconds < once;
    if (playing || this.runtime.animate) this.actSeconds += dt;
    const how = this.doingHow;
    const p = scalePose(actPose(this.doing, this.actSeconds, this.seed, this.pose, how === 'instead'), this.actWeight);
    keepFooting(p, how, footing);
    rig.gestures.add(p, footing === 'cane');
    group.position.y += p.lift;
    if (p.recline > 0) {
      // Tipped back around the hips, not around the feet.
      rig.holder.rotation.x -= p.recline;
      rig.holder.position.set(...reclineOffset(p.recline, this.wanted.stature));
    }
    return playing || to === 0 || this.actWeight < 1;
  }

  /** Passing somebody on the way: a nod, and one back. */
  private greet(s: MotionState, dt: number): void {
    this.lookOut += dt;
    if (this.lookOut < LOOK_OUT_SECONDS) return;
    this.lookOut = 0;
    for (const [other, handle] of this.runtime.people) {
      if (other === this.id || !passing(s.pos, s.heading, handle.group.position) || !greetings.take(this.id, other, performance.now())) continue;
      playGesture(this.id, { gesture: 'nod', at: { id: other } });
      playGesture(other, { gesture: 'nod', at: { id: this.id }, delay: 0.35 });
      return;
    }
  }

  /** Where a cue looks, as a point on the floor; null: nowhere. */
  private lookingAt(cue: Cue, camera: THREE.Camera): Vec2 | null {
    if (!cue.at) return null;
    if (cue.at !== 'user') return 'id' in cue.at ? this.runtime.people.get(cue.at.id)?.group.position ?? null : cue.at;
    this.place.x = camera.position.x;
    this.place.z = camera.position.z;
    return this.place;
  }
}

/** Takes out of `p` what somebody on this footing does not do: leave the floor, bend the knees, lean on a cane that stands. */
function keepFooting(p: GesturePose, how: How, footing: Footing): void {
  if (how !== 'do') p.lift = p.crouch = 0;
  if (footing === 'cane') p.left.w = p.torsoPitch = p.torsoRoll = 0;
}

/** `now` a step nearer to 0 or 1, ACT_FADE seconds from one to the other. */
function fade(now: number, to: number, dt: number): number {
  return to > now ? Math.min(to, now + dt / ACT_FADE) : Math.max(to, now - dt / ACT_FADE);
}
