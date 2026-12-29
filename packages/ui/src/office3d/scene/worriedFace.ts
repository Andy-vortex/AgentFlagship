// The face of somebody whose work went wrong (block SW-F). The characters are born smiling and have no other face;
// the mouth is a small flat piece of its own in every one of them, so here it is turned upside down, and two short
// brows are added that rise towards the middle. Works on a copy of the head's geometry (scene/meshCuts.ts), so it costs
// four triangles and no draw call. Covered by test/office3d/worriedFace.test.ts on the real models.
import * as THREE from 'three';

/** Where the mouth is at bind pose, in every character (the smile is lower in the middle than at its ends). */
const MOUTH = { x: 0.046, low: 0.397, high: 0.441, front: 0.16 } as const;
/** The colour cell mouth and eyes are painted from. */
const DARK_CELL = 3 / 8;
/** Inner end, outer end, thickness; just in front of the face. */
const BROW = { inner: [0.034, 0.546], outer: [0.108, 0.519], thick: 0.017, front: 0.1625, uv: [0.47, 0.81] } as const;
/** Two brows, drawn from the front and from nowhere else. */
export const BROW_TRIANGLES = 4;

type Attribute = THREE.BufferAttribute | THREE.InterleavedBufferAttribute;

/** The corners of the mouth. */
export function mouthCorners(position: Attribute, uv: Attribute): number[] {
  const out: number[] = [];
  for (let i = 0; i < position.count; i++) {
    const y = position.getY(i);
    if (Math.abs(position.getX(i)) <= MOUTH.x && y >= MOUTH.low && y <= MOUTH.high && Math.abs(position.getZ(i) - MOUTH.front) < 0.002
      && uv.getX(i) >= DARK_CELL && uv.getX(i) < DARK_CELL + 1 / 8) out.push(i);
  }
  return out;
}

/** `attribute` with `more` items after its own, each a copy of item `like`. */
function longer(attribute: Attribute, more: number, like: number): THREE.BufferAttribute {
  const own = ('isInterleavedBufferAttribute' in attribute ? attribute.clone() : attribute) as THREE.BufferAttribute;
  const size = own.itemSize;
  const array = new (own.array.constructor as new (n: number) => typeof own.array)(own.array.length + more * size);
  array.set(own.array);
  for (let i = 0; i < more; i++) for (let k = 0; k < size; k++) array[own.array.length + i * size + k] = own.array[like * size + k];
  return new THREE.BufferAttribute(array, size, own.normalized);
}

/** Gives a head a worried face, in place. Only for a copy of the model's geometry; a head without that mouth stays as it is. */
export function worry(head: THREE.BufferGeometry): void {
  const { position, uv } = head.attributes;
  const mouth = mouthCorners(position, uv);
  if (mouth.length === 0 || !head.index) return;
  // Half a turn, not a mirror: the triangles keep facing forward.
  const heights = mouth.map(i => position.getY(i));
  const ends = Math.min(...heights) + Math.max(...heights);
  for (const i of mouth) position.setXY(i, -position.getX(i), ends - position.getY(i));

  const from = position.count;
  for (const name of Object.keys(head.attributes)) head.setAttribute(name, longer(head.attributes[name], 8, mouth[0]));
  const at = head.getAttribute('position');
  const paint = head.getAttribute('uv');
  const normal = head.getAttribute('normal');
  const index = [...head.index.array];
  [1, -1].forEach((side, b) => {
    const [ix, iy] = BROW.inner;
    const [ox, oy] = BROW.outer;
    const corners = [[ix, iy], [ix, iy - BROW.thick], [ox, oy - BROW.thick], [ox, oy]];
    corners.forEach(([x, y], k) => {
      const i = from + b * 4 + k;
      at.setXYZ(i, side * x, y, BROW.front);
      paint.setXY(i, BROW.uv[0], BROW.uv[1]);
      normal?.setXYZ(i, 0, 0, 1);
    });
    const [p, q, r, s] = [0, 1, 2, 3].map(k => from + b * 4 + k);
    index.push(...(side > 0 ? [p, q, r, p, r, s] : [p, r, q, p, s, r]));
  });
  head.setIndex(new THREE.BufferAttribute(Uint16Array.from(index), 1));
}
