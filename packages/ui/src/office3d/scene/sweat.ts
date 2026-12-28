// The drop of sweat of somebody whose work went wrong (block SW-F, design 3.1 P3): a small light blue drop at the
// temple that faces the camera, hung on the head bone so it follows every turn of the head. All the drops of a scene are
// one draw call (scene/hanging.ts), without a shader program of their own and without a shadow.
import * as THREE from 'three';
import { MAX_SWEATING } from '../logic/gestureCues.ts';
import { hang } from './hanging.ts';

/** One run down the temple, then a short pause before the next drop. */
export const SWEAT_SECONDS = 2.6;
const RUN = 2;
/** Top of the run, relative to the head bone; beside the head, clear of hair and headphones. */
const AT = { x: 0.25, y: 0.2, z: 0.1 };
const FALL = 0.13;
/** Moved by this much when seen from across the room: up and ahead, onto the brow. */
const FAR = { x: -0.02, y: 0.12, z: 0.26 };
/**
 * From across the room a drop of its own size is a few pixels. It grows with the distance, so it is always seen this
 * large: its height per unit of distance (15 pixels in a picture 700 high). Close by it is never smaller than its shape.
 */
const SEEN = 0.0118;
const DROP_HEIGHT = 0.12;
const LARGEST = 3;

/** How many times its own size a drop is drawn, seen from `distance`. */
export function sweatScale(distance: number): number {
  return Math.min(LARGEST, Math.max(1, (SEEN * distance) / DROP_HEIGHT));
}

function dropGeometry(): THREE.BufferGeometry {
  // A pointed top on a round belly.
  const outline = [[0, 0.075], [0.027, 0.012], [0.033, -0.012], [0.024, -0.035], [0, -0.045]].map(([x, y]) => new THREE.Vector2(x, y));
  const g = new THREE.LatheGeometry(outline.reverse(), 8);
  const at = g.getAttribute('position');
  const colors = new Float32Array(at.count * 3);
  const c = new THREE.Color();
  for (let i = 0; i < at.count; i++) {
    c.set('#38a8f0').lerp(new THREE.Color('#e3f6ff'), Math.min(1, Math.max(0, (at.getY(i) + 0.03) / 0.09))).toArray(colors, i * 3);
  }
  g.setAttribute('color', new THREE.BufferAttribute(colors, 3));
  return g;
}

/** Where the drop is `seconds` into its run: how far down, and how big (0: none now). */
export function sweatAt(seconds: number): { fall: number; size: number } {
  const t = ((seconds % SWEAT_SECONDS) + SWEAT_SECONDS) % SWEAT_SECONDS;
  if (t >= RUN) return { fall: 1, size: 0 };
  const k = t / RUN;
  return { fall: k * k, size: Math.min(1, k / 0.25, (1 - k) / 0.15) };
}

/** With reduced motion, or while the animations rest: a drop that stays where one sees it. */
export const STILL_SWEAT = { fall: 0.25, size: 1 } as const;

export interface SweatDrop {
  /** `seconds` null: still. `cameraX`: the camera's place in the person's own frame; the drop is on that side. `distance`: how far off the camera is. */
  move(seconds: number | null, cameraX: number, distance?: number): void;
  remove(): void;
}

const DROP = { name: 'ao-sweat', capacity: MAX_SWEATING, geometry: dropGeometry } as const;

/** A drop on `head`, the head bone of somebody in `scene`. */
export function hangSweat(scene: THREE.Object3D, head: THREE.Object3D): SweatDrop {
  const drop = hang(scene, DROP, head);
  let side = 1;
  const move = (seconds: number | null, cameraX: number, distance = 0) => {
    const { fall, size } = seconds === null ? STILL_SWEAT : sweatAt(seconds);
    // Changes sides only when the camera has clearly gone round, so it never flickers from ear to ear.
    if (Math.abs(cameraX) > 0.6) side = Math.sign(cameraX);
    drop.shown = size > 0;
    const large = sweatScale(distance);
    const s = size * large;
    // From across the room it hangs at the front corner of the forehead: at the temple the head hides it, or a neighbour's.
    const far = Math.min(1, large - 1);
    drop.matrix.makeScale(s, s, s).setPosition(side * (AT.x + FAR.x * far), AT.y + FAR.y * far - FALL * fall, AT.z + FAR.z * far);
  };
  move(null, 0);
  return { move, remove: drop.remove };
}
