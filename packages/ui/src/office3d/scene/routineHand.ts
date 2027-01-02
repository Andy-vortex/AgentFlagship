// A thing in somebody's right hand (and its twin in the left) while the routine lasts, put on the arm bone the way
// scene/dress.ts holds what people bought. No React; test/office3d/routineProps.test.ts.
import * as THREE from 'three';
import type { RoutineProp } from '../logic/routine.ts';
import { HOLD_TURN } from './personMotion.ts';

const SWING = new THREE.Euler();
const SWUNG = new THREE.Quaternion();
/** The end of the right arm at bind pose, the same in every character (scene/dress.ts). */
const GRIP = new THREE.Vector3(-0.385, 0.29, 0.057);

/** Points the right arm (along -x at bind pose) that way in the body's own frame: +y up, +z to the front. */
const towards = (x: number, y: number, z: number) => new THREE.Quaternion().setFromUnitVectors(new THREE.Vector3(-1, 0, 0), new THREE.Vector3(x, y, z).normalize());

/** One thing in each hand: the dumbbells, unless the left hand is on a cane (`leftTaken`). */
export function inBothHands(prop: RoutineProp, leftTaken: boolean): boolean {
  return prop === 'dumbbell' && !leftTaken;
}

/** What is held while it is being used has an arm of its own: how the arm points, and how it moves while it lasts. */
export interface HandUse { turn: THREE.Quaternion; swing: (seconds: number) => readonly [x: number, y: number] }
export const HAND_USE: Readonly<Partial<Record<RoutineProp, HandUse>>> = {
  // The can over the flowers, slowly from side to side.
  pour: { turn: towards(-0.3, 0.3, 0.9), swing: t => [0, 0.16 * Math.sin(t * 2.2)] },
  // The tongs over the fire: turning things and lifting them a little.
  tongs: { turn: towards(-0.12, -0.02, 1), swing: t => [0.12 * Math.max(0, Math.sin(t * 3.4)), 0.1 * Math.sin(t * 1.7)] },
};

const turns = new WeakMap<THREE.Object3D, ArmTurn>();
/** Takes the holding pose back off an arm, before anything else moves it: whoever turned it last has to go first. */
export function letGoOfArm(arm: THREE.Object3D | null): void {
  if (arm) turns.get(arm)?.release();
}

/** True while a routine HandProp owns an ArmTurn on this bone. */
export function hasArmTurn(arm: THREE.Object3D | null): boolean {
  return arm !== null && turns.has(arm);
}

/**
 * Turns an arm into the holding pose on top of whatever moved it this frame. The person's own code may or may not have
 * written the bone since the last frame (a clip that stands still writes nothing), so what this left there is taken
 * back first; otherwise the turn would pile up.
 */
class ArmTurn {
  private readonly before = new THREE.Quaternion();
  private readonly after = new THREE.Quaternion();
  private turned = false;
  readonly bone: THREE.Bone;
  constructor(bone: THREE.Bone) {
    this.bone = bone;
    turns.set(bone, this);
  }

  release(): void {
    if (this.turned && this.bone.quaternion.equals(this.after)) this.bone.quaternion.copy(this.before);
    this.turned = false;
  }

  hold(grip: number, turn: THREE.Quaternion): void {
    this.release();
    if (grip <= 0) return;
    this.before.copy(this.bone.quaternion);
    this.bone.quaternion.slerp(turn, grip);
    this.after.copy(this.bone.quaternion);
    this.turned = true;
  }
}

export class HandProp {
  private readonly meshes: THREE.Mesh[];
  private arm: ArmTurn | null = null;
  private body: THREE.SkinnedMesh | null = null;
  private readonly use: HandUse | undefined;
  private readonly now = new THREE.Quaternion();

  constructor(geometry: THREE.BufferGeometry, material: THREE.Material, pair = false, use?: HandUse) {
    this.use = use;
    this.meshes = Array.from({ length: pair ? 2 : 1 }, () => {
      const mesh = new THREE.Mesh(geometry, material);
      mesh.name = 'ao-routine-prop';
      mesh.castShadow = false;
      mesh.receiveShadow = false;
      mesh.matrixAutoUpdate = false;
      return mesh;
    });
  }

  /** Puts it on the arm of the person drawn in `owner`; false while there is no body yet, or they hold something of their own. */
  attach(owner: THREE.Object3D): boolean {
    let body: THREE.SkinnedMesh | null = null;
    let own = false;
    owner.traverse(o => {
      if (o.name === 'ao-held') own = true;
      if (!body && (o as THREE.SkinnedMesh).isSkinnedMesh && /body/i.test(o.name)) body = o as THREE.SkinnedMesh;
    });
    if (own || !body) {
      this.detach();
      return false;
    }
    if (body === this.body) return true;
    this.detach();
    const { bones, boneInverses } = (body as THREE.SkinnedMesh).skeleton;
    this.meshes.forEach((mesh, i) => {
      const side = bones.findIndex(b => b.name === (i === 0 ? 'arm-right' : 'arm-left'));
      if (side < 0) return;
      const turn = (this.use?.turn ?? HOLD_TURN).clone().invert();
      const grip = GRIP.clone();
      if (i === 1) {
        grip.x = -grip.x;
        turn.set(turn.x, -turn.y, -turn.z, turn.w);
      }
      mesh.matrix.copy(boneInverses[side]).multiply(new THREE.Matrix4().compose(grip, turn, new THREE.Vector3(1, 1, 1)));
      mesh.matrixWorldNeedsUpdate = true;
      bones[side].add(mesh);
      if (i === 0) this.arm = new ArmTurn(bones[side]);
    });
    this.body = body;
    return this.arm !== null;
  }

  /**
   * Once per frame after the person moved: how far the arm is in the holding pose, 0..1. `using`: from there `lift`
   * (0..1) of the way into the arm of a use, `seconds` after it began; also on the way back, with the next thing in hand.
   */
  hold(grip: number, using?: { use: HandUse; lift: number; seconds: number }): void {
    if (!using || using.lift <= 0) {
      this.arm?.hold(grip, HOLD_TURN);
      return;
    }
    const [x, y] = using.use.swing(using.seconds);
    SWUNG.setFromEuler(SWING.set(-x, y, 0)).multiply(using.use.turn);
    this.arm?.hold(grip, this.now.copy(HOLD_TURN).slerp(SWUNG, using.lift));
  }

  private detach(): void {
    this.arm?.release();
    this.arm = null;
    this.body = null;
    for (const m of this.meshes) m.removeFromParent();
  }

  /** The geometry and the material are the caller's. */
  dispose(): void {
    this.detach();
  }
}
