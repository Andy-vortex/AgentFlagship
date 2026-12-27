// A hoodie: a loose shell over whatever top the character was made with (collars, ties, lapels), a ribbed hem, the
// pocket on the belly, two strings, and the hood lying round the neck and down the back, where the people at the
// desks show it best. The shell takes the place of the torso it covers in the body's own geometry, so a hoodie adds
// no draw call and next to no triangles; the sleeves are the character's own arms. Colours come from the outfit's
// material by region (scene/palette.ts REGION), so all hoodies of one model share one geometry.
// Shapes and what they hide only; scene/bodyParts.ts puts it together. test/office3d/cloth.test.ts.
import * as THREE from 'three';
import type { Detail } from '../logic/detail.ts';
import { bent, tube } from './accessoryShapes.ts';
import type { BodyPart } from './bodyParts.ts';
import { REGION } from './palette.ts';

/** Outline of cloth round the body at height y: half width, front and back; the corners are cut like the characters' own. */
interface Outline { x: number; front: number; back: number; y: number; corner: number }

/** Cloth hanging round the body through these outlines, bottom to top, open at both ends. */
function wrapped(outlines: readonly Outline[], corners = true): THREE.BufferGeometry {
  const rings = outlines.map(({ x, front, back, y, corner: c }) => (corners ? [
    [x - c, front], [x, front - c], [x, back + c], [x - c, back], [c - x, back], [-x, back + c], [-x, front - c], [c - x, front],
  ] : [[x - c / 3, front - c / 3], [x - c / 3, back + c / 3], [c / 3 - x, back + c / 3], [c / 3 - x, front - c / 3]]).map(([px, pz]) => [px, y, pz]));
  const out: number[] = [];
  for (let i = 0; i + 1 < rings.length; i++) {
    const n = rings[i].length;
    for (let k = 0; k < n; k++) {
      const [a, b, c, d] = [rings[i][k], rings[i][(k + 1) % n], rings[i + 1][k], rings[i + 1][(k + 1) % n]];
      out.push(...a, ...b, ...c, ...b, ...d, ...c);
    }
  }
  const g = new THREE.BufferGeometry();
  g.setAttribute('position', new THREE.Float32BufferAttribute(out, 3));
  return g;
}

const HEM: readonly Outline[] = [
  { x: 0.155, front: 0.11, back: -0.168, y: 0.166, corner: 0.025 }, { x: 0.16, front: 0.115, back: -0.173, y: 0.17, corner: 0.026 },
  { x: 0.16, front: 0.115, back: -0.173, y: 0.221, corner: 0.026 }, { x: 0.145, front: 0.106, back: -0.158, y: 0.23, corner: 0.02 },
];
const BODY: readonly Outline[] = [
  { x: 0.145, front: 0.106, back: -0.158, y: 0.215, corner: 0.02 }, { x: 0.143, front: 0.105, back: -0.156, y: 0.262, corner: 0.02 },
  { x: 0.113, front: 0.096, back: -0.13, y: 0.342, corner: 0.015 },
];
type Bend = readonly [number, number, number, number];
const HALF_HOOD: readonly Bend[] = [[0.022, 0.318, 0.112, 0.014], [0.082, 0.338, 0.1, 0.024], [0.136, 0.352, 0.03, 0.032], [0.135, 0.35, -0.08, 0.042], [0.078, 0.328, -0.168, 0.058]];
/** Where the simple version of the hood begins: at the side of the neck, open in front. */
const FAR_COLLAR: Bend = [0.112, 0.345, 0.075, 0.02];
const hood = (half: readonly Bend[], sides: number) => bent([...half, [0, 0.304, -0.186, 0.066], ...[...half].reverse().map(([x, y, z, r]): Bend => [-x, y, z, r])], sides);

/** The parts of the shell in model units at bind pose, all on the torso bone; `far` is the simple version. */
export function hoodieShell(detail: Detail): Array<Pick<BodyPart, 'geometry' | 'region'>> {
  if (detail === 'far') {
    return [
      { geometry: wrapped([HEM[1], HEM[2]], false), region: REGION.rib },
      { geometry: wrapped([HEM[2], BODY[2]], false), region: REGION.top },
      { geometry: hood([FAR_COLLAR, HALF_HOOD[3]], 4), region: REGION.top },
    ];
  }
  const parts: Array<Pick<BodyPart, 'geometry' | 'region'>> = [
    { geometry: wrapped(BODY), region: REGION.top },
    { geometry: wrapped(HEM.slice(1)), region: REGION.rib },
    { geometry: hood(HALF_HOOD, 5), region: REGION.top },
    { geometry: new THREE.CylinderGeometry(0.056, 0.088, 0.05, 4, 1).rotateY(Math.PI / 4).scale(0.92, 0.9, 0.3).translate(0, 0.252, 0.098), region: REGION.rib },
  ];
  for (const side of [-1, 1]) {
    parts.push(
      { geometry: tube(0.0055, 0.0055, 0.045, 3).rotateZ(side * 0.06).rotateX(0.12).translate(side * 0.03, 0.297, 0.112), region: REGION.strings },
      { geometry: new THREE.OctahedronGeometry(0.0085).translate(side * 0.032, 0.273, 0.115), region: REGION.strings },
    );
  }
  return parts;
}

/** Of the torso, everything in this box is under the shell on every character; buttons, buckles and braces in front of it go too. */
const COVERED = { from: 0.175, buckle: 0.15, to: 0.37, x: 0.15, front: 0.15, back: -0.166 };

/** What the shell hides of a body, as the triangles that stay (`index`: the ones drawn now). */
export function underHoodie(full: THREE.BufferGeometry, index: ArrayLike<number>, torso: number): number[] {
  const { position, skinIndex } = full.attributes;
  const under = (i: number) => {
    const [x, y, z] = [position.getX(i), position.getY(i), position.getZ(i)];
    return skinIndex.getX(i) === torso && y >= (z > 0.09 ? COVERED.buckle : COVERED.from) && y <= COVERED.to && Math.abs(x) <= COVERED.x && z <= COVERED.front && z >= COVERED.back;
  };
  const kept: number[] = [];
  for (let t = 0; t < index.length; t += 3) {
    const corners = [index[t], index[t + 1], index[t + 2]];
    if (!corners.every(under)) kept.push(...corners);
  }
  return kept;
}

/** The place on the palette the shell takes: the lightest corner of the top, since the material keeps the cloth's own shade. */
export function clothUv(full: THREE.BufferGeometry): [number, number] {
  const { uv, aOutfit } = full.attributes;
  let light = -1;
  for (let i = 0; i < uv.count; i++) if (aOutfit.getX(i) === REGION.top && (light < 0 || uv.getY(i) < uv.getY(light))) light = i;
  return light < 0 ? [0, 0] : [uv.getX(light), uv.getY(light)];
}
