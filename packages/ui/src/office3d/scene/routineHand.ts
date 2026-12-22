// A thing in somebody's right hand (and its twin in the left) while the routine lasts, put on the arm bone the way
// scene/dress.ts holds what people bought. No React; test/office3d/routineProps.test.ts.
import * as THREE from 'three';
import { HOLD_TURN } from './personMotion.ts';

/** The end of the right arm at bind pose, the same in every character (scene/dress.ts). */
const GRIP = new THREE.Vector3(-0.385, 0.29, 0.057);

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
  }

  release(): void {
    if (this.turned && this.bone.quaternion.equals(this.after)) this.bone.quaternion.copy(this.before);
    this.turned = false;
  }

  hold(grip: number): void {
    this.release();
    if (grip <= 0) return;
    this.before.copy(this.bone.quaternion);
    this.bone.quaternion.slerp(HOLD_TURN, grip);
    this.after.copy(this.bone.quaternion);
    this.turned = true;
  }
}

export class HandProp {
  private readonly meshes: THREE.Mesh[];
  private arm: ArmTurn | null = null;
  private body: THREE.SkinnedMesh | null = null;

  constructor(geometry: THREE.BufferGeometry, material: THREE.Material, pair = false) {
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
      const turn = HOLD_TURN.clone().invert();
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

  /** Once per frame after the person moved: how far the arm is in the holding pose, 0..1. */
  hold(grip: number): void {
    this.arm?.hold(grip);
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
