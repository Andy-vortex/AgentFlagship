// All pets of the office as one mesh: every pet, near or far version, posed corner by corner into one shared list
// (scene/petPose.ts), with the baskets beside them. One draw call per pass however many there are, and no shader
// program of its own. No React; mounted by scene/Pets.tsx, test/office3d/petShapes.test.ts.
import * as THREE from 'three';
import type { Detail } from '../logic/detail.ts';
import { PET_REGISTRY, type Pet, type PetHome, type PetKind, type PetMotion } from '../logic/pets.ts';
import { IDENTITY, livingBatch, type InstanceBatch } from './instancing.ts';
import { GLAD_SECONDS, petPose, poseMatrices } from './petPose.ts';
import { basketParts, petGeometry, type PetBuild } from './petShapes.ts';

/** How long one pose takes to become the next. */
const SETTLE = 0.32;

/** Rest geometries, made once per kind and version and never given to the GPU themselves. */
const builds = new Map<string, PetBuild>();
function buildOf(kind: PetKind, detail: Detail): PetBuild {
  const key = `${kind}|${detail}`;
  const hit = builds.get(key) ?? petGeometry(kind, detail);
  builds.set(key, hit);
  return hit;
}
const corners = (g: THREE.BufferGeometry) => g.getAttribute('position').count;

interface Drawn {
  pet: Pet;
  seed: number;
  baskets: THREE.BufferGeometry[];
  /** The pose as drawn, on its way to the one it should have. */
  pose: THREE.Matrix4[];
  target: THREE.Matrix4[];
  act: string;
  settling: number;
}

const position = new THREE.Vector3();
const world = new THREE.Matrix4();
const whole = new THREE.Matrix4();
const normals = new THREE.Matrix3();
const up = new THREE.Vector3(0, 1, 0);
const turn = new THREE.Quaternion();
const one = new THREE.Vector3(1, 1, 1);

export class PetHerd {
  readonly batch: InstanceBatch;
  private readonly geometry = new THREE.BufferGeometry();
  private readonly drawn: Drawn[];
  /** What the colours were last written for. */
  private painted = '';

  constructor(pets: readonly Pet[]) {
    this.drawn = pets.map((pet, i) => ({
      pet, seed: i * 1.7 + 0.6, baskets: PET_REGISTRY[pet.kind].settled ? [] : basketParts(pet.kind),
      pose: poseMatrices(), target: poseMatrices(), act: '', settling: 0,
    }));
    const most = this.drawn.reduce((n, d) => n + corners(buildOf(d.pet.kind, 'near').geometry) + d.baskets.reduce((m, b) => m + corners(b), 0), 0);
    for (const name of ['position', 'normal', 'color']) {
      const attribute = new THREE.BufferAttribute(new Float32Array(most * 3), 3);
      if (name !== 'color') attribute.setUsage(THREE.DynamicDrawUsage);
      this.geometry.setAttribute(name, attribute);
    }
    // The pets go anywhere in the room; working out the bounds on every step would cost more than it saves.
    this.geometry.boundingSphere = new THREE.Sphere(new THREE.Vector3(), 14);
    this.batch = livingBatch(this.geometry);
    this.batch.setMatrices(IDENTITY);
  }

  /** True while somebody's pose is still changing into another. */
  get settling(): boolean {
    return this.drawn.some(d => d.settling > 0);
  }

  /**
   * Writes every pet as it is now. `glad`: seconds since each was stroked. `still`: poses change at once.
   * `homes`: where the baskets stand; without one a pet has none.
   */
  write(motions: ReadonlyMap<string, PetMotion>, homes: ReadonlyMap<string, PetHome>, detailOf: (id: string) => Detail, glad: (id: string) => number, time: number, dt: number, still: boolean): void {
    const { position: at, normal, color } = this.geometry.attributes as Record<string, THREE.BufferAttribute>;
    const details = this.drawn.map(d => detailOf(d.pet.id));
    const paint = this.drawn.map((d, i) => `${details[i]}${homes.has(d.pet.id) ? '+' : ''}${motions.has(d.pet.id) ? '' : '-'}`).join();
    const colours = paint !== this.painted;
    this.painted = paint;
    let n = 0;
    const put = (g: THREE.BufferGeometry, matrixOf: (corner: number) => THREE.Matrix4, sameMatrix: (corner: number) => boolean) => {
      const from = g.attributes as Record<string, THREE.BufferAttribute>;
      let m = whole;
      for (let i = 0; i < from.position.count; i++, n++) {
        if (!sameMatrix(i)) {
          m = matrixOf(i);
          normals.getNormalMatrix(m);
        }
        position.fromBufferAttribute(from.position, i).applyMatrix4(m).toArray(at.array, n * 3);
        position.fromBufferAttribute(from.normal, i).applyMatrix3(normals).normalize().toArray(normal.array, n * 3);
        if (colours) for (let k = 0; k < 3; k++) color.array[n * 3 + k] = from.color.array[i * 3 + k];
      }
    };
    this.drawn.forEach((d, k) => {
      const m = motions.get(d.pet.id);
      if (!m) return;
      const home = homes.get(d.pet.id);
      if (home) {
        world.compose(position.set(home.x, 0, home.z), turn.setFromAxisAngle(up, 0), one);
        for (const b of d.baskets) put(b, () => whole.copy(world), i => i > 0);
      }
      const build = buildOf(d.pet.kind, details[k]);
      const since = glad(d.pet.id);
      // Somebody who strokes it wakes it up.
      const act = since < GLAD_SECONDS && (m.act === 'nap' || m.act === 'lie') && !PET_REGISTRY[d.pet.kind].settled ? 'sit' : m.act;
      petPose({ kind: d.pet.kind, act, time, seed: d.seed, glad: since, gait: m.gait }, build.pivots, d.target);
      if (d.act !== act) {
        d.settling = d.act === '' || still ? 0 : SETTLE;
        d.act = act;
      }
      if (d.settling > 0) {
        // Corner by corner towards the new pose: short enough that the way between two turns does not show.
        const share = Math.min(1, dt / d.settling);
        d.pose.forEach((p, i) => p.elements.forEach((v, e) => { p.elements[e] = v + (d.target[i].elements[e] - v) * share; }));
        d.settling = Math.max(0, d.settling - dt);
      } else d.pose.forEach((p, i) => p.copy(d.target[i]));
      world.compose(position.set(m.x, m.y, m.z), turn.setFromAxisAngle(up, m.heading), one);
      put(build.geometry, i => whole.multiplyMatrices(world, d.pose[build.parts[i]]), i => i > 0 && build.parts[i] === build.parts[i - 1]);
    });
    this.geometry.setDrawRange(0, n);
    at.needsUpdate = normal.needsUpdate = true;
    if (colours) color.needsUpdate = true;
  }

  dispose(): void {
    this.batch.dispose();
    for (const d of this.drawn) for (const b of d.baskets) b.dispose();
  }
}
