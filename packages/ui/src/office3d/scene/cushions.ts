// Cushions for the floor (block SW-E), drawn by code like scene/madeFurniture.ts, which hands them on to here. The
// furniture pack's stand on edge like boards; these lie flat, plump in the middle and thin at the seam, turned a little
// as if somebody had just got up. On the floor (y = 0) around x = z = 0. test/office3d/cushions.test.ts.
import * as THREE from 'three';
import { CUSHION_MODELS, type CushionModel } from '../logic/furniture.ts';
import { lighten, part, shade, type Part } from './accessoryShapes.ts';
import { laidOn, shapeDrawing, tileDrawing, type Point } from './laidOn.ts';

/** Where the grid lines of a cushion run, from the seam (-1) to the other seam (1): close together where it bends most. */
const LINES = [-1, -0.8, -0.38, 0.38, 0.8, 1] as const;

/** Upper (`side` 1) or lower half; `part` of it: only the cells at the seam, or only the others. */
function half(w: number, h: number, d: number, side: 1 | -1, seam: boolean): THREE.BufferGeometry {
  const at = (u: number, v: number): number[] => {
    // The edges are drawn in between the corners, which so stick out like ears.
    const [x, z] = [u * (w / 2) * (1 - 0.09 * (1 - v * v)), v * (d / 2) * (1 - 0.09 * (1 - u * u))];
    const plump = Math.sqrt((1 - u ** 4) * (1 - v ** 4));
    return [x, h * 0.42 + side * plump * h * (side > 0 ? 0.58 : 0.42), z];
  };
  const position: number[] = [];
  const last = LINES.length - 2;
  for (let i = 0; i <= last; i++) for (let k = 0; k <= last; k++) {
    if ((i === 0 || k === 0 || i === last || k === last) !== seam) continue;
    const [a, b, c, e] = [at(LINES[i], LINES[k]), at(LINES[i], LINES[k + 1]), at(LINES[i + 1], LINES[k + 1]), at(LINES[i + 1], LINES[k])];
    // Cut across the way that keeps the corner cells round.
    const cells = (i < last / 2) === (k < last / 2) ? [a, b, c, a, c, e] : [a, b, e, b, c, e];
    position.push(...(side > 0 ? cells : [...cells].reverse()).flat());
  }
  const g = new THREE.BufferGeometry();
  g.setAttribute('position', new THREE.Float32BufferAttribute(position, 3));
  // Round light: the normal of the plump shape, not of the single face.
  const normal = position.map((_, i) => {
    const [x, y, z] = position.slice(i - (i % 3), i - (i % 3) + 3);
    return new THREE.Vector3((x / w) ** 3 * 9, ((y - h * 0.42) / h) * 1.7, (z / d) ** 3 * 9).normalize().getComponent(i % 3);
  });
  g.setAttribute('normal', new THREE.Float32BufferAttribute(normal, 3));
  return g;
}

const HEART: readonly Point[] = [[0, -0.042], [0.026, -0.018], [0.044, 0.008], [0.036, 0.032], [0.016, 0.034], [0, 0.018], [-0.016, 0.034], [-0.036, 0.032], [-0.044, 0.008], [-0.026, -0.018]];
const CLOUD: readonly Point[] = [[-0.05, -0.024], [0.05, -0.024], [0.06, -0.004], [0.042, 0.014], [0.024, 0.016], [0.006, 0.034], [-0.018, 0.028], [-0.028, 0.012], [-0.052, 0.01], [-0.062, -0.008]];

interface Look { w: number; h: number; d: number; color: string; turn: number; drawn: 'heart' | 'cloud' | 'stripes' }
const LOOKS: Readonly<Record<CushionModel, Look>> = {
  [CUSHION_MODELS.pillow]: { w: 0.32, h: 0.13, d: 0.32, color: '#f0998c', turn: 0.2, drawn: 'heart' },
  [CUSHION_MODELS.pillowBlue]: { w: 0.28, h: 0.105, d: 0.28, color: '#8fb4d9', turn: -0.24, drawn: 'cloud' },
  [CUSHION_MODELS.pillowLong]: { w: 0.44, h: 0.125, d: 0.25, color: '#f0998c', turn: -0.13, drawn: 'stripes' },
  [CUSHION_MODELS.pillowBlueLong]: { w: 0.47, h: 0.12, d: 0.22, color: '#8fb4d9', turn: 0.12, drawn: 'stripes' },
};

export function cushionParts(model: CushionModel): Part[] {
  const { w, h, d, color, turn, drawn } = LOOKS[model];
  const pale = lighten(color, 0.62);
  const top = part(half(w, h, d, 1, false), color);
  const down = [-Math.PI / 2, 0, 0] as const;
  const on = drawn === 'stripes'
    // Two pale bands across, near the ends.
    ? [-1, 1].map(s => laidOn(top, tileDrawing(0.026, d), pale, [s * w * 0.29, h + 0.2, 0], [...down]))
    : [laidOn(top, shapeDrawing(drawn === 'heart' ? HEART : CLOUD), pale, [0, h + 0.2, 0], [...down])];
  return [top, part(half(w, h, d, 1, true), shade(color, 0.93)), part(half(w, h, d, -1, true), shade(color, 0.82)), part(half(w, h, d, -1, false), shade(color, 0.82)), ...on]
    .map(p => p.applyMatrix4(new THREE.Matrix4().makeRotationY(turn)));
}
