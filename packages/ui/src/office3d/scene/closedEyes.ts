// The eyes of somebody asleep (block SW-F): two thin lines that hang down a little in the middle, unlike the arches of a
// smile. Everybody of one model shows the same head geometry, so closed eyes are not a copy of it: each person's own
// skeleton gets two bones more, and the eight corners of an eye go up or down with them. No triangle, draw call,
// geometry, material or program more, whoever sleeps. Covered by test/office3d/closedEyes.test.ts on the real models.
import * as THREE from 'three';

/** Where the eyes are at bind pose, in every character. */
const EYE = { from: 0.043, to: 0.119, low: 0.45, high: 0.512, front: 0.16, middle: 0.072, height: 0.483 } as const;
/** The alien has a third one, higher and in the middle. */
const THIRD = { to: 0.029, low: 0.484, high: 0.542, middle: 0, height: 0.513 } as const;
/** Which one: the person's left, their right, or the one in the middle. */
export type EyeSide = 1 | -1 | 0;
export const EYE_SIDES: readonly EyeSide[] = [1, -1, 0];
const DARK_CELL = 3 / 8;
/** The robot's and the alien's are painted from the last row of the first column (a beard, close by, from the row above). */
const eyePaint = (u: number, v: number) => (u >= DARK_CELL && u < DARK_CELL + 1 / 8) || (u < 1 / 8 && v >= 3 / 4);
/** Heights of the closed eye: its two ends, the corners next to them, the middle. */
const LINE = { end: 0.485, top: 0.488, low: 0.477, middleTop: 0.4885, middleLow: 0.472 } as const;
/** An eye of six corners has no end of its own: an upright edge there, which closes to this. */
const EDGE = { top: 0.4875, low: 0.4815 } as const;
/**
 * How far the bones move when the eyes close; a corner follows by its weight. Twice as far as any corner has to go, so
 * the head stays the bone that counts most and the far version of the model (scene/simplify.ts) is the same as ever.
 */
const REACH = 0.05;

type Attribute = THREE.BufferAttribute | THREE.InterleavedBufferAttribute;

/** The corners of one eye: eight, or six; none where there is no such eye. */
export function eyeCorners(position: Attribute, uv: Attribute, side: EyeSide): number[] {
  const out: number[] = [];
  for (let i = 0; i < position.count; i++) {
    const x = position.getX(i) * (side || 1);
    const y = position.getY(i);
    const there = side === 0 ? Math.abs(x) <= THIRD.to && y >= THIRD.low && y <= THIRD.high : x >= EYE.from && x <= EYE.to && y >= EYE.low && y <= EYE.high;
    if (there && Math.abs(position.getZ(i) - EYE.front) < 0.002 && eyePaint(uv.getX(i), uv.getY(i))) out.push(i);
  }
  return out;
}

/** Where a corner of the open eye goes. */
function closedHeight(x: number, y: number, side: EyeSide, corners: number): number {
  const { middle, height } = side === 0 ? THIRD : EYE;
  const up = height - EYE.height;
  if (corners === 8 && Math.abs(y - height) < 0.005) return up + LINE.end;
  if (Math.abs(Math.abs(x) - middle) < 0.005) return up + (y > height ? LINE.middleTop : LINE.middleLow);
  const line = corners === 8 ? LINE : EDGE;
  return up + (y < height ? line.low : line.top);
}

const bound = new WeakSet<THREE.BufferGeometry>();

/** Ties the corners to the bones `up` and `down`, once per geometry. As long as those rest, nothing looks different. */
function bind(head: THREE.BufferGeometry, up: number, down: number): void {
  if (bound.has(head)) return;
  bound.add(head);
  const { position, uv, skinIndex, skinWeight } = head.attributes;
  for (const side of EYE_SIDES) {
    const eye = eyeCorners(position, uv, side);
    if (eye.length !== 8 && eye.length !== 6) continue;
    for (const i of eye) {
      const move = closedHeight(position.getX(i), position.getY(i), side, eye.length) - position.getY(i);
      const weight = Math.abs(move) / REACH;
      skinIndex.setY(i, move > 0 ? up : down);
      skinWeight.setXY(i, 1 - weight, weight);
    }
  }
  skinIndex.needsUpdate = true;
  skinWeight.needsUpdate = true;
}

/** Gives a cloned character eyelids, before it is drawn for the first time. Returns what closes and opens them; it says whether they moved. */
export function eyelids(root: THREE.Object3D): (closed: boolean) => boolean {
  const mesh = root.getObjectByName('head-mesh') as THREE.SkinnedMesh | undefined;
  const skeleton = mesh?.skeleton;
  const at = skeleton?.bones.findIndex(b => b.name === 'head') ?? -1;
  if (!mesh || !skeleton || at < 0) return () => false;
  const lids = ['lids-up', 'lids-down'].map(name => {
    const bone = new THREE.Bone();
    bone.name = name;
    skeleton.bones[at].add(bone);
    return bone;
  });
  // A cloned skeleton has the model's own list of inverses: lists of its own, the model stays as it was loaded.
  const rest = skeleton.boneInverses[at];
  skeleton.bones = [...skeleton.bones, ...lids];
  skeleton.boneInverses = [...skeleton.boneInverses, rest.clone(), rest.clone()];
  // Room for the two in what is uploaded.
  skeleton.init();
  bind(mesh.geometry, skeleton.bones.length - 2, skeleton.bones.length - 1);
  return closed => {
    const moved = closed !== lids[0].position.y > 0;
    lids[0].position.y = closed ? REACH : 0;
    lids[1].position.y = closed ? -REACH : 0;
    return moved;
  };
}
