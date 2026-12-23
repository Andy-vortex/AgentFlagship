// The eyes of somebody asleep (block SW-F): two thin lines that hang down a little in the middle, unlike the arches of a
// smile. Everybody of one model shows the same head geometry, so closed eyes are not a copy of it: each person's own
// skeleton gets two bones more, and the eight corners of an eye go up or down with them. No triangle, draw call,
// geometry, material or program more, whoever sleeps. Covered by test/office3d/closedEyes.test.ts on the real models.
import * as THREE from 'three';

/** Where the eyes are at bind pose, the same in every character. */
const EYE = { from: 0.043, to: 0.119, low: 0.461, high: 0.512, front: 0.16, middle: 0.072 } as const;
const DARK_CELL = 3 / 8;
/** Heights of the closed eye: its two ends, the corners next to them, the middle. */
const LINE = { end: 0.485, top: 0.488, low: 0.477, middleTop: 0.4885, middleLow: 0.472 } as const;
/**
 * How far the bones move when the eyes close; a corner follows by its weight. Twice as far as any corner has to go, so
 * the head stays the bone that counts most and the far version of the model (scene/simplify.ts) is the same as ever.
 */
const REACH = 0.05;

type Attribute = THREE.BufferAttribute | THREE.InterleavedBufferAttribute;

/** The corners of the eye on one side (1: the person's left). */
export function eyeCorners(position: Attribute, uv: Attribute, side: 1 | -1): number[] {
  const out: number[] = [];
  for (let i = 0; i < position.count; i++) {
    const x = position.getX(i) * side;
    const y = position.getY(i);
    if (x >= EYE.from && x <= EYE.to && y >= EYE.low && y <= EYE.high && Math.abs(position.getZ(i) - EYE.front) < 0.002
      && uv.getX(i) >= DARK_CELL && uv.getX(i) < DARK_CELL + 1 / 8) out.push(i);
  }
  return out;
}

/** Where a corner of the open eye goes. */
function closedHeight(x: number, y: number): number {
  const across = Math.abs(x);
  if (Math.abs(y - 0.483) < 0.005) return LINE.end;
  if (Math.abs(across - EYE.middle) < 0.005) return y > 0.483 ? LINE.middleTop : LINE.middleLow;
  return y < 0.483 ? LINE.low : LINE.top;
}

const bound = new WeakSet<THREE.BufferGeometry>();

/** Ties the corners to the bones `up` and `down`, once per geometry. As long as those rest, nothing looks different. */
function bind(head: THREE.BufferGeometry, up: number, down: number): void {
  if (bound.has(head)) return;
  bound.add(head);
  const { position, uv, skinIndex, skinWeight } = head.attributes;
  for (const side of [1, -1] as const) {
    const eye = eyeCorners(position, uv, side);
    if (eye.length !== 8) continue;
    for (const i of eye) {
      const move = closedHeight(position.getX(i), position.getY(i)) - position.getY(i);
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
