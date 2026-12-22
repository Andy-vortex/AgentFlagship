// The eyes of somebody asleep (block SW-F): two thin lines that hang down a little in the middle, unlike the arches of a
// smile. The eyes are flat pieces of their own, the same eight corners in every character, so the same corners are laid
// out anew here, on a copy of the head's geometry (scene/meshCuts.ts): no triangle, no draw call and no material more.
// Covered by test/office3d/closedEyes.test.ts on the real models.
import * as THREE from 'three';

/** Where the eyes are at bind pose. */
const EYE = { from: 0.043, to: 0.119, low: 0.461, high: 0.512, front: 0.16 } as const;
const DARK_CELL = 3 / 8;
/** The line: how far across from the middle of the eye, and the height there. */
const LINE = [[-0.036, 0.49], [-0.014, 0.479], [0.014, 0.479], [0.036, 0.49]] as const;
const MIDDLE = 0.074;
const HALF_THICK = 0.0075;
/** Triangles of one closed eye, as many as an open one has. */
export const LID_TRIANGLES = 6;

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

/** Closes the eyes of a head, in place. Only for a copy of the model's geometry; an eye that is not shown stays away. */
export function closeEyes(head: THREE.BufferGeometry): void {
  const { position, uv } = head.attributes;
  if (!head.index) return;
  let index = [...head.index.array];
  for (const side of [1, -1] as const) {
    const eye = eyeCorners(position, uv, side);
    if (eye.length !== LINE.length * 2) continue;
    const own = new Set(eye);
    const rest: number[] = [];
    for (let t = 0; t < index.length; t += 3) if (!own.has(index[t])) rest.push(index[t], index[t + 1], index[t + 2]);
    // Behind glasses that hide it (scene/hiddenPieces.ts).
    if (rest.length === index.length) continue;
    const [u, v] = [uv.getX(eye[0]), uv.getY(eye[0])];
    LINE.forEach(([x, y], k) => {
      position.setXY(eye[k * 2], side * MIDDLE + x, y + HALF_THICK);
      position.setXY(eye[k * 2 + 1], side * MIDDLE + x, y - HALF_THICK);
      uv.setXY(eye[k * 2], u, v);
      uv.setXY(eye[k * 2 + 1], u, v);
    });
    for (let k = 0; k + 1 < LINE.length; k++) {
      const [top, low, nextTop, nextLow] = [0, 1, 2, 3].map(n => eye[k * 2 + n]);
      rest.push(top, low, nextLow, top, nextLow, nextTop);
    }
    index = rest;
  }
  head.setIndex(new THREE.BufferAttribute(Uint16Array.from(index), 1));
}
