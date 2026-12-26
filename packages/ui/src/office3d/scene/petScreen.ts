// Where a pet is in the picture, and which pets no name tag may hang in front of (block U9). Plain numbers and a camera;
// scene/Pets.tsx uses it after every frame, test/office3d/petLife.test.ts measures with it.
import * as THREE from 'three';
import { PET_REGISTRY, type PetGoal, type PetKind, type PetMotion } from '../logic/pets.ts';
import type { Rect } from '../logic/tags.ts';

/** Height of the point a name tag hangs at, and of what the pointer hits. */
export const headOf = (kind: PetKind) => (kind === 'parrot' ? 0.92 : kind === 'goldfish' ? 0.46 : 0.42);
/** As wide as this for its height: the tank, and a pet seen from any side. */
const shapeOf = (kind: PetKind) => (kind === 'goldfish' ? 0.95 : 0.75);
/** The tank without the light above it. */
const topOf = (kind: PetKind) => (kind === 'goldfish' ? 0.42 : headOf(kind));
/** The parrot itself, without the pole it sits on. */
const baseOf = (kind: PetKind) => (kind === 'parrot' ? 0.5 : 0);

const point = new THREE.Vector3();

/** What a pet covers of a view of this size, in its CSS pixels. */
export function petBox(kind: PetKind, at: { x: number; y: number; z: number }, camera: THREE.Camera, view: { width: number; height: number }): Rect {
  const top = ((1 - point.set(at.x, at.y + topOf(kind), at.z).project(camera).y) / 2) * view.height;
  point.set(at.x, at.y + baseOf(kind), at.z).project(camera);
  const foot = ((1 - point.y) / 2) * view.height;
  const middle = ((point.x + 1) / 2) * view.width;
  const half = ((foot - top) * shapeOf(kind)) / 2;
  return { left: Math.floor(middle - half), right: Math.ceil(middle + half), top: Math.floor(top), bottom: Math.ceil(foot) };
}

/** A pet this near to its person is with them. */
const WITH_THEM = 1.2;

/**
 * Name tags make room for the fish tank and the parrot, which cannot walk out from behind one, and for a pet that is with somebody,
 * beside them as they sit or walk, or at the end of their row of desks: those are the ones to look at, and they are
 * always near a tag. A pet that strolls by, or is still on its way to somebody, is not worth moving every tag it passes.
 * `person`: where its person is now.
 */
export function keepsClear(kind: PetKind, goal: Pick<PetGoal, 'person'> | undefined, at: Pick<PetMotion, 'x' | 'z' | 'way'>, person?: { x: number; z: number }): boolean {
  if (PET_REGISTRY[kind].settled) return true;
  return !!goal?.person && (!at.way || (!!person && Math.hypot(at.x - person.x, at.z - person.z) <= WITH_THEM));
}
