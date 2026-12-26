// The company's pets, drawn by code (block U9, design 3.6): an orange cat, a tuxedo cat, a shiba, a corgi, a goldfish
// tank and a parrot on its stand. Round, big-headed little animals of eggs and tubes, painted in their corners, no
// textures and no files. Every triangle belongs to a part of the body (PART) that scene/petPose.ts moves; there are no
// bones. Pets face +z and stand on y = 0; sizes in room units. `near` is seen from close by, `far` in the usual view.
// Triangle limits (400 a pet, design 9.1): test/office3d/petShapes.test.ts.
import * as THREE from 'three';
import { mergeGeometries } from 'three/examples/jsm/utils/BufferGeometryUtils.js';
import type { PetKind } from '../logic/pets.ts';
import type { Detail } from '../logic/detail.ts';
import { lighten, part, shade, type Vec3 } from './accessoryShapes.ts';

/** The parts that move on their own. `still` never moves (a tank, a stand); heart and smiling eyes show only after a stroke. */
export const PART = {
  body: 0, head: 1, tail: 2, legFL: 3, legFR: 4, legBL: 5, legBR: 6, earL: 7, earR: 8, eyes: 9, still: 10, heart: 11, extra: 12, smile: 13,
} as const;
export type PartId = (typeof PART)[keyof typeof PART];
export const PART_COUNT = 14;

/** Where each part turns, and what the poses need to know of the body. */
export interface PetBuild {
  geometry: THREE.BufferGeometry;
  /** PART of every corner. */
  parts: Uint8Array;
  pivots: Readonly<Partial<Record<PartId, Vec3>>>;
}

type Piece = [PartId, THREE.BufferGeometry];

/**
 * The skin of an egg around `at`, its lines where the colours of the coat change, so the markings are part of the skin
 * and never lie over it. `turns`: the lines to one side of the middle, in degrees from the front (axis y) or from the
 * top (axis z), mirrored to the other side. `tilts`: the lines across, from the top (axis y) or from the front
 * (axis z); 0 and 180 are the poles. `coat` gives the colour of a patch by the middle of its turn and tilt.
 */
function skin(id: PartId, r: Vec3, at: Vec3, axis: 'y' | 'z', turns: readonly number[], tilts: readonly number[], coat: (turn: number, tilt: number) => string, rotation: Vec3 = [0, 0, 0]): Piece[] {
  const rad = Math.PI / 180;
  const lines = [...[...turns].reverse().map(t => -t), ...turns];
  const point = (turn: number, tilt: number): Vec3 => {
    const [side, ahead, along] = [Math.sin(tilt * rad) * Math.sin(turn * rad), Math.sin(tilt * rad) * Math.cos(turn * rad), Math.cos(tilt * rad)];
    return axis === 'y' ? [side, along, ahead] : [side, ahead, along];
  };
  const byColor = new Map<string, number[]>();
  for (let i = 0; i < lines.length; i++) {
    const [t0, t1] = [lines[i], i + 1 < lines.length ? lines[i + 1] : lines[0] + 360];
    for (let k = 0; k + 1 < tilts.length; k++) {
      const [p0, p1] = [tilts[k], tilts[k + 1]];
      const middle = (((t0 + t1) / 2 + 540) % 360) - 180;
      const list = byColor.get(coat(middle, (p0 + p1) / 2)) ?? [];
      byColor.set(coat(middle, (p0 + p1) / 2), list);
      const [a, b, c, d] = [point(t0, p0), point(t0, p1), point(t1, p1), point(t1, p0)];
      // Seen from outside; the axis z skin is a mirror image of the axis y one.
      const quad = axis === 'y' ? [[a, b, c], [a, c, d]] : [[a, c, b], [a, d, c]];
      // At a pole one of the two has no area.
      if (p1 < 180) list.push(...quad[0].flat());
      if (p0 > 0) list.push(...quad[1].flat());
    }
  }
  return [...byColor].map(([color, list]): Piece => {
    const g = new THREE.BufferGeometry();
    g.setAttribute('position', new THREE.Float32BufferAttribute(list, 3));
    g.setAttribute('normal', new THREE.Float32BufferAttribute(list, 3));
    return [id, part(g.scale(...r), color, at, rotation)];
  });
}

/** An egg of one colour. */
const egg = (r: Vec3, around: number, up: number) => new THREE.SphereGeometry(1, around, up).scale(...r);

const tubeAlong = (points: readonly Vec3[], radius: number, steps: number, sides: number) =>
  new THREE.TubeGeometry(new THREE.CatmullRomCurve3(points.map(p => new THREE.Vector3(...p))), steps, radius, sides, false);

/** A small heart, `size` across, seen from both sides. */
function heart(size: number): THREE.BufferGeometry {
  const s = new THREE.Shape();
  const at: Array<[number, number]> = [[0, -0.55], [0.5, 0.05], [0.42, 0.38], [0.18, 0.42], [0, 0.2], [-0.18, 0.42], [-0.42, 0.38], [-0.5, 0.05]];
  at.forEach(([x, y], i) => (i ? s.lineTo(x * size, y * size) : s.moveTo(x * size, y * size)));
  const front = new THREE.ShapeGeometry(s);
  const both = mergeGeometries([front, front.clone().rotateY(Math.PI)], false);
  front.dispose();
  return both;
}

const DARK = '#2a211d';
const PINK = '#f0a3a0';
const HEART = '#ef5a6f';

interface Coat {
  fur: string;
  /** Belly, muzzle, paws. */
  pale: string;
  /** Stripes, or the second colour. */
  mark: string;
  ear: string;
  eye: string;
  collar: string;
}

const COATS: Record<'orange-cat' | 'tuxedo-cat' | 'shiba' | 'corgi', Coat> = {
  'orange-cat': { fur: '#f2a14e', pale: '#fff1dc', mark: '#d97a2b', ear: '#f7b9a4', eye: '#3a5a34', collar: '#4aa3a2' },
  'tuxedo-cat': { fur: '#474a57', pale: '#fdfbf6', mark: '#474a57', ear: '#e9a7a4', eye: '#d9a520', collar: '#d9534f' },
  shiba: { fur: '#c8743a', pale: '#fff0db', mark: '#a95c28', ear: '#f3c6a0', eye: DARK, collar: '#c8453f' },
  corgi: { fur: '#ecb974', pale: '#fffaf1', mark: '#d59a50', ear: '#f5c9ab', eye: DARK, collar: '#3f7fbf' },
};

/** Two big round eyes with a glint, on the front of a head. */
function eyes(at: Vec3, apart: number, r: number, color: string, near: boolean, pupil: string | null = null, turned = 0.32): Piece[] {
  return [-1, 1].flatMap((s): Piece[] => {
    const turn = s * turned;
    const [x, y, z] = [s * apart, at[1], at[2]];
    const out: Piece[] = [[PART.eyes, part(new THREE.CircleGeometry(r, near ? 8 : 6, Math.PI / 8), color, [x, y, z], [-0.08, turn, 0], [0.9, 1.12, 1])]];
    if (near) {
      const ahead = (k: number, dx = 0, dy = 0): Vec3 => [x + Math.sin(turn) * k + dx, y + dy, z + Math.cos(turn) * k];
      if (pupil) out.push([PART.eyes, part(new THREE.CircleGeometry(r * 0.68, 5, Math.PI / 10), pupil, ahead(0.002), [-0.08, turn, 0], [0.8, 1.15, 1])]);
      out.push([PART.eyes, part(new THREE.PlaneGeometry(r * 0.5, r * 0.5), '#ffffff', ahead(0.004, r * 0.25, r * 0.42), [-0.08, turn, 0.5])]);
    }
    return out;
  });
}

/**
 * Both eyes shut with joy: two bows, round side up, thick in the middle and thin at the ends. They take the place of
 * the open eyes for as long as a pet is glad (scene/petPose.ts).
 */
function smile(at: Vec3, apart: number, r: number, color: string, turned = 0.32): Piece[] {
  const bow = new THREE.Shape();
  const line: Array<[number, number]> = [[-1.25, -0.5], [-0.62, 0.05], [0.62, 0.05], [1.25, -0.5], [0.66, 0.75], [-0.66, 0.75]];
  line.forEach(([x, y], i) => (i ? bow.lineTo(x * r, y * r) : bow.moveTo(x * r, y * r)));
  return [-1, 1].map((s): Piece => [PART.smile, part(new THREE.ShapeGeometry(bow), color, [s * apart, at[1], at[2] + 0.002], [-0.08, s * turned, 0])]);
}

const HEART_PIECE = (y: number): Piece => [PART.heart, part(heart(0.1), HEART, [0, y, 0])];

/** One triangle, its foot `w` wide on y = 0, `h` high (upside down with h < 0), seen from +z. */
function triangle(w: number, h: number): THREE.BufferGeometry {
  const g = new THREE.BufferGeometry();
  const s = Math.sign(h);
  g.setAttribute('position', new THREE.Float32BufferAttribute([-w * s, 0, 0, w * s, 0, 0, 0, h, 0], 3));
  g.setAttribute('normal', new THREE.Float32BufferAttribute([0, 0, 1, 0, 0, 1, 0, 0, 1], 3));
  return g;
}

/** The front of a small diamond, for a bell, a tag or a nose: what is behind it nobody sees. */
function tag(r: number): THREE.BufferGeometry {
  const rim: Vec3[] = [[r, 0, 0], [0, r, 0], [-r, 0, 0], [0, -r, 0]];
  const corners = rim.flatMap((p, i) => [p, rim[(i + 1) % 4], [0, 0, r] as Vec3]);
  const g = new THREE.BufferGeometry();
  g.setAttribute('position', new THREE.Float32BufferAttribute(corners.flat(), 3));
  g.computeVertexNormals();
  return g;
}

/** A pointed ear with its pale inside. */
function ear(side: number, w: number, h: number, at: Vec3, lean: number, fur: string, inside: string): Piece[] {
  const id = side < 0 ? PART.earL : PART.earR;
  return [
    [id, part(new THREE.ConeGeometry(w, h, 4, 1, true), fur, at, [0.02, Math.PI / 4, lean], [1, 1, 0.68])],
    [id, part(triangle(w * 0.46, h * 0.72), inside, [at[0] + Math.sin(lean) * h * 0.4, at[1] - h * 0.4, at[2] + w * 0.5], [-w * 0.36 / h, 0, lean])],
  ];
}

/** A leg down to its paw: the paw is a little wider, a little to the front, of its own colour, and closed below. */
function leg(id: PartId, x: number, z: number, top: number, r: number, fur: string, paw: string, near: boolean): Piece[] {
  if (!near) return [[id, part(new THREE.CylinderGeometry(r, r * 1.12, top, 4, 1, true), paw, [x, top / 2, z], [0, Math.PI / 4, 0])]];
  const cuff = 0.044;
  const foot = new THREE.CylinderGeometry(r * 0.94, r * 1.2, cuff, 5, 1, true);
  const at = foot.getAttribute('position');
  for (let i = 0; i < at.count; i++) if (at.getY(i) < 0) at.setZ(i, at.getZ(i) * 1.12 + 0.006);
  const sole = new THREE.BufferGeometry();
  const rim = Array.from({ length: 5 }, (_, i): Vec3 => [Math.sin(i * 1.2566) * r * 1.2, 0, Math.cos(i * 1.2566) * r * 1.344 + 0.006]);
  sole.setAttribute('position', new THREE.Float32BufferAttribute([[0, 2, 1], [0, 3, 2], [0, 4, 3]].flatMap(t => t.flatMap(i => rim[i])), 3));
  sole.setAttribute('normal', new THREE.Float32BufferAttribute(Array.from({ length: 9 }, () => [0, -1, 0]).flat(), 3));
  return [
    [id, part(new THREE.CylinderGeometry(r, r * 0.94, top - cuff, 5, 1, true), fur, [x, (top + cuff) / 2, z])],
    [id, part(foot, paw, [x, cuff / 2, z])], [id, part(sole, paw, [x, 0, z])],
  ];
}

/** A half ball that looks forward: a muzzle. */
const muzzle = (r: Vec3, at: Vec3, color: string, near: boolean) => skin(PART.head, r, at, 'z', near ? [30, 90, 150] : [45, 135], near ? [0, 45, 95] : [0, 90], () => color);

const HEAD_NEAR = { turns: [13, 40, 72, 110, 152], tilts: [0, 26, 52, 78, 104, 130, 180] };
const HEAD_FAR = { turns: [14, 58, 100, 148], tilts: [0, 38, 74, 106, 180] };
const BODY_NEAR = { turns: [32, 78, 116, 158], tilts: [0, 42, 74, 106, 142, 180] };
const BODY_FAR = { turns: [45, 112, 160], tilts: [0, 50, 100, 180] };

function cat(kind: 'orange-cat' | 'tuxedo-cat', near: boolean): Piece[] {
  const c = COATS[kind];
  const tuxedo = kind === 'tuxedo-cat';
  const H = near ? HEAD_NEAR : HEAD_FAR;
  const B = near ? BODY_NEAR : BODY_FAR;
  const out: Piece[] = [
    // Bib and belly pale: low on the sides, high on the chest.
    ...skin(PART.body, [0.084, 0.084, 0.128], [0, 0.135, -0.02], 'z', B.turns, B.tilts, (turn, tilt) => (Math.abs(turn) > 112 || (tilt < 45 && Math.abs(turn) > 60) ? c.pale : c.fur)),
    // Tabby stripes on the crown, or the white blaze between the eyes.
    ...skin(PART.head, [0.114, 0.098, 0.099], [0, 0.262, 0.105], 'y', H.turns, H.tilts, (turn, tilt) => {
      const side = Math.abs(turn);
      if (tuxedo) return side < 13 && tilt > 45 || side < 30 && tilt > 100 ? c.pale : c.fur;
      return tilt < 64 && tilt > 22 && (side < 13 || (near && side > 40 && side < 72)) ? c.mark : c.fur;
    }),
    ...[-1, 1].flatMap(s => ear(s, 0.046, 0.08, [s * 0.066, 0.355, 0.096], -s * 0.26, c.fur, c.ear)),
    ...eyes([0, 0.268, 0.1985], 0.047, 0.0215, c.eye, near, DARK),
    ...smile([0, 0.268, 0.1995], 0.047, 0.0215, tuxedo ? '#f7dc7a' : DARK),
    ...muzzle([0.043, 0.027, 0.032], [0, 0.232, 0.186], c.pale, near),
    [PART.head, part(triangle(0.0115, -0.0125), PINK, [0, 0.2535, 0.2125], [-0.35, 0, 0])],
    [PART.tail, part(tubeAlong([[0, 0.15, -0.13], [0, 0.17, -0.2], [0.012, 0.25, -0.225], [0.032, 0.31, -0.205]], 0.021, near ? 4 : 3, near ? 4 : 3), c.fur)],
    [PART.tail, part(new THREE.ConeGeometry(0.0225, 0.036, near ? 5 : 3, 1, true), tuxedo ? c.pale : c.mark, [0.037, 0.324, -0.2], [0.32, 0, -0.32])],
    ...leg(PART.legFL, -0.046, 0.055, 0.115, 0.026, c.fur, c.pale, near), ...leg(PART.legFR, 0.046, 0.055, 0.115, 0.026, c.fur, c.pale, near),
    ...leg(PART.legBL, -0.046, -0.09, 0.115, 0.027, c.fur, tuxedo ? c.pale : c.fur, near), ...leg(PART.legBR, 0.046, -0.09, 0.115, 0.027, c.fur, tuxedo ? c.pale : c.fur, near),
    [PART.body, part(tag(0.0145), '#f2c33c', [0, 0.166, 0.112])],
  ];
  if (!tuxedo) {
    for (const z of near ? [0.028, -0.024, -0.076] : [-0.03]) {
      const r = (near ? 0.0905 : 0.0865) * Math.sqrt(1 - ((z + 0.02) / 0.128) ** 2);
      out.push([PART.body, part(new THREE.CylinderGeometry(r, r, near ? 0.019 : 0.05, near ? 2 : 3, 1, true, near ? -0.75 : -0.95, near ? 1.5 : 1.9), c.mark, [0, 0.1355, z], [-Math.PI / 2, 0, 0])]);
    }
  }
  if (near) out.push([PART.body, part(new THREE.CylinderGeometry(0.066, 0.07, 0.018, 6, 1, true), c.collar, [0, 0.196, 0.062], [0.62, 0, 0])]);
  return out;
}

function dog(kind: 'shiba' | 'corgi', near: boolean): Piece[] {
  const c = COATS[kind];
  const corgi = kind === 'corgi';
  const lift = corgi ? -0.028 : 0;
  const head: Vec3 = corgi ? [0.11, 0.096, 0.096] : [0.117, 0.102, 0.099];
  const B: Vec3 = [0, 0.155 + lift, -0.02];
  const H: Vec3 = [0, 0.288 + lift, corgi ? 0.135 : 0.108];
  const front = H[2] + head[2];
  const lines = near ? HEAD_NEAR : HEAD_FAR;
  const trunk = near ? BODY_NEAR : BODY_FAR;
  const out: Piece[] = [
    // Chest and belly pale; the corgi also has its famous round white seat.
    ...skin(PART.body, corgi ? [0.097, 0.087, 0.16] : [0.092, 0.09, 0.132], B, 'z', trunk.turns, trunk.tilts, (turn, tilt) => {
      const side = Math.abs(turn);
      return side > 112 || (tilt < (corgi ? 74 : 45) && side > 60) || (corgi && tilt > 142 && side > 30) ? c.pale : c.fur;
    }),
    // White cheeks that run into the muzzle, and the corgi's blaze.
    ...skin(PART.head, head, H, 'y', lines.turns, lines.tilts, (turn, tilt) => {
      const side = Math.abs(turn);
      return (side < 72 && tilt > 104) || (corgi && side < 13 && tilt > 26) ? c.pale : c.fur;
    }),
    ...muzzle([0.05, 0.036, 0.048], [0, H[1] - 0.028, front - 0.008], c.pale, near),
    [PART.head, part(tag(0.0165), DARK, [0, H[1] - 0.006, front + 0.031], [0, 0, 0], [1.15, 0.85, 0.8])],
    ...eyes([0, H[1] + 0.014, front - 0.0035], 0.047, corgi ? 0.0195 : 0.0185, c.eye, near),
    ...smile([0, H[1] + 0.014, front - 0.0025], 0.047, 0.0205, DARK),
    ...[-1, 1].flatMap(s => (corgi
      ? ear(s, 0.056, 0.135, [s * 0.074, H[1] + 0.11, H[2] - 0.014], -s * 0.3, c.fur, c.ear)
      : ear(s, 0.046, 0.08, [s * 0.07, H[1] + 0.096, H[2] - 0.014], -s * 0.2, c.fur, c.ear))),
  ];
  if (corgi) out.push([PART.tail, part(egg([0.028, 0.028, 0.034], near ? 6 : 4, near ? 4 : 2), c.fur, [0, B[1] + 0.05, -0.17])]);
  else {
    // The curl lies over the back, its tip is white.
    const curl = (from: number, arc: number, steps: number, color: string): Piece => [PART.tail, part(new THREE.TorusGeometry(0.052, 0.03, 4, steps, arc).rotateZ(from), color, [0.008, 0.272, -0.122], [0, Math.PI / 2, 0], [1, 1, 0.95])];
    out.push(near ? curl(1.3, 3.7, 5, c.fur) : curl(0.6, 4.4, 4, c.fur), curl(near ? 0.4 : 0, near ? 0.9 : 0.6, 1, c.pale));
    // Light brows: the look of a shiba.
    if (near) for (const s of [-1, 1]) out.push([PART.head, part(new THREE.PlaneGeometry(0.03, 0.014), c.pale, [s * 0.044, H[1] + 0.054, front - 0.0165], [-0.55, s * 0.4, s * -0.15])]);
  }
  const top = 0.12 + lift;
  const [z0, z1] = corgi ? [0.085, -0.12] : [0.06, -0.09];
  const upper = corgi ? c.pale : c.fur;
  out.push(
    ...leg(PART.legFL, -0.05, z0, top, 0.029, upper, c.pale, near), ...leg(PART.legFR, 0.05, z0, top, 0.029, upper, c.pale, near),
    ...leg(PART.legBL, -0.05, z1, top, 0.03, upper, c.pale, near), ...leg(PART.legBR, 0.05, z1, top, 0.03, upper, c.pale, near),
  );
  // A scarf (shiba) or a collar with a tag (corgi).
  if (near) out.push([PART.body, part(new THREE.CylinderGeometry(corgi ? 0.078 : 0.072, corgi ? 0.085 : 0.079, corgi ? 0.02 : 0.026, 8, 1, true), c.collar, [0, B[1] + (corgi ? 0.026 : 0.064), corgi ? 0.094 : 0.064], [corgi ? 0.8 : 0.6, 0, 0])]);
  if (corgi) out.push([PART.body, part(tag(0.0145), '#f2c33c', [0, B[1] - 0.044, 0.156])]);
  else out.push([PART.body, part(triangle(0.05, -0.07), c.collar, [0, B[1] + 0.052, 0.114], [-0.12, 0, 0])]);
  return out;
}

const boxAt = (w: number, h: number, d: number, color: string, at: Vec3) => part(new THREE.BoxGeometry(w, h, d), color, at);

/** One goldfish in the middle of the tank, facing +x: a fat little body, a pale belly, a forked tail. */
function fish(id: PartId, color: string, size: number, near: boolean): Piece[] {
  const s = size;
  const y = 0.32;
  const fin = lighten(color, 0.3);
  return [
    ...skin(id, [0.026 * s, 0.031 * s, 0.038 * s], [0, y, 0], 'z', near ? [45, 100, 155] : [60, 140], near ? [0, 45, 90, 135, 180] : [0, 65, 125, 180], turn => (Math.abs(turn) > 100 ? lighten(color, 0.6) : color), [0, Math.PI / 2, 0]),
    ...[-1, 1].map((k): Piece => [id, part(new THREE.TetrahedronGeometry(0.024 * s), fin, [-0.046 * s, y + k * 0.013 * s, 0], [0, 0.7, k * 0.5], [1.15, 0.95, 0.45])]),
    [id, part(new THREE.TetrahedronGeometry(0.019 * s), fin, [-0.004 * s, y + 0.032 * s, 0], [0, 0.7, 0.3], [1.1, 0.8, 0.35])],
    ...[-1, 1].map((k): Piece => [id, part(new THREE.CircleGeometry(0.0078 * s, near ? 6 : 4), DARK, [0.024 * s, y + 0.008 * s, k * 0.0215 * s], [0, k > 0 ? 0.55 : Math.PI - 0.55, 0])]),
  ];
}

/** 金鱼缸: a low cabinet with a tank that is open to the front, two goldfish, weed and a little arch. */
function goldfish(near: boolean): Piece[] {
  const wood = '#c99a63';
  const glass = '#e8f6fb';
  const still: THREE.BufferGeometry[] = [
    boxAt(0.36, 0.17, 0.24, wood, [0, 0.105, 0]),
    boxAt(0.34, 0.025, 0.22, shade(wood, 0.7), [0, 0.0125, 0]),
    // The far side and the ends of the water; the front is open to look in.
    boxAt(0.33, 0.17, 0.008, '#8fd3ea', [0, 0.305, -0.1]),
    ...[-1, 1].map(s => boxAt(0.008, 0.17, 0.2, '#6bbcdc', [s * 0.164, 0.305, 0])),
    boxAt(0.33, 0.028, 0.2, '#f1ddb0', [0, 0.204, 0]),
    // The edge of the glass.
    boxAt(0.35, 0.012, 0.012, glass, [0, 0.394, 0.1]), boxAt(0.35, 0.012, 0.012, glass, [0, 0.394, -0.1]),
    ...(near ? [
      ...[-1, 1].map(s => boxAt(0.012, 0.012, 0.2, glass, [s * 0.169, 0.394, 0])), ...[-1, 1].map(s => boxAt(0.01, 0.18, 0.01, glass, [s * 0.169, 0.3, 0.1])),
      ...[-1, 1].map(s => part(new THREE.PlaneGeometry(0.15, 0.1), lighten(wood, 0.25), [s * 0.083, 0.105, 0.1215])),
      ...[-1, 1].map(s => part(new THREE.CircleGeometry(0.009, 5), '#e6b95a', [s * 0.022, 0.115, 0.1225])),
    ] : []),
    // An arch to swim round.
    part(new THREE.TorusGeometry(0.034, 0.012, 3, near ? 5 : 3, Math.PI), '#c77f8f', [0.095, 0.215, -0.035]),
  ];
  const weed = (near ? [[-0.12, -0.05, 0.125], [-0.09, -0.07, 0.09], [-0.135, -0.015, 0.075]] : [[-0.12, -0.05, 0.12]]) as Vec3[];
  return [
    ...still.map((g): Piece => [PART.still, g]),
    ...weed.map(([x, z, h], i): Piece => [PART.tail, part(new THREE.ConeGeometry(0.014, h, 4, 1, true), i % 2 ? '#7cc06a' : '#4d9c57', [x, 0.21 + h / 2, z])]),
    ...fish(PART.body, '#f47b30', 1.35, near),
    ...fish(PART.extra, '#f6a53c', 1.05, near),
  ];
}

/** 鹦鹉: a green parrot with a yellow face on a wooden stand with two cups. */
function parrot(near: boolean): Piece[] {
  const wood = '#a9764a';
  const green = '#58b368';
  const blue = '#3f86c9';
  const y = 0.62;
  return [
    [PART.still, part(new THREE.CylinderGeometry(0.1, 0.125, 0.03, near ? 10 : 7, 1, true), wood, [0, 0.015, 0])],
    [PART.still, part(new THREE.CircleGeometry(0.1, near ? 10 : 7).rotateX(-Math.PI / 2).rotateY(Math.PI / 2), lighten(wood, 0.12), [0, 0.03, 0])],
    [PART.still, part(new THREE.CylinderGeometry(0.013, 0.016, 0.58, near ? 5 : 4, 1, true), wood, [0, 0.31, 0])],
    [PART.still, part(new THREE.CylinderGeometry(0.014, 0.014, 0.34, near ? 5 : 4), lighten(wood, 0.2), [0, 0.6, 0], [0, 0, Math.PI / 2])],
    ...[-1, 1].flatMap((s): Piece[] => [
      [PART.still, part(new THREE.CylinderGeometry(0.031, 0.022, 0.034, near ? 6 : 4, 1, true), s < 0 ? '#e7e2d8' : '#4aa3c7', [s * 0.148, 0.627, 0])],
      [PART.still, part(new THREE.CircleGeometry(0.0305, near ? 6 : 4).rotateX(-Math.PI / 2).rotateY(Math.PI / 2), s < 0 ? '#c9a35e' : '#a5d8ea', [s * 0.148, 0.641, 0])],
    ]),
    // Upright, a light belly.
    ...skin(PART.body, [0.059, 0.086, 0.054], [0, y + 0.07, 0], 'y', near ? [30, 62, 108, 155] : [40, 110], near ? [0, 38, 72, 105, 140, 180] : [0, 50, 95, 140, 180],
      (turn, tilt) => (Math.abs(turn) < 62 && tilt > 38 ? '#a6dc7e' : green), [-0.18, 0, 0]),
    // The green cap comes down behind; round rosy cheeks, painted on like the rest.
    ...skin(PART.head, [0.058, 0.055, 0.055], [0, y + 0.168, 0.012], 'y', near ? [26, 66, 108, 154] : [40, 110], near ? [0, 34, 62, 96, 126, 180] : [0, 45, 90, 180],
      (turn, tilt) => (near && tilt > 96 && tilt < 126 && Math.abs(turn) > 26 && Math.abs(turn) < 66 ? '#f0884a' : tilt < 62 || Math.abs(turn) > 105 ? green : '#f7d04c'), [-0.2, 0, 0]),
    [PART.head, part(new THREE.ConeGeometry(0.019, 0.042, near ? 5 : 4, 1, true), '#4b4650', [0, y + 0.152, 0.071], [Math.PI - 0.5, 0, 0])],
    ...eyes([0, y + 0.178, 0.0605], 0.034, near ? 0.0135 : 0.014, DARK, near, null, 0.6),
    ...smile([0, y + 0.178, 0.0615], 0.034, 0.0145, DARK, 0.6),
    ...[-1, 1].flatMap(s => skin(s < 0 ? PART.legFL : PART.legFR, [0.018, 0.074, 0.043], [s * 0.056, y + 0.062, -0.018], 'y', near ? [40, 130] : [90], near ? [0, 45, 90, 128, 180] : [0, 90, 180],
      (_, tilt) => (tilt > (near ? 125 : 130) ? blue : shade(green, 0.82)), [0.28, 0, s * 0.12])),
    ...skin(PART.tail, [0.021, 0.085, 0.013], [0, y - 0.052, -0.05], 'y', near ? [45, 135] : [90], [0, 100, 180], (_, tilt) => (tilt > 100 ? '#d9574f' : blue), [0.32, 0, 0]),
  ];
}

const HEART_AT: Record<PetKind, number> = { 'orange-cat': 0.44, 'tuxedo-cat': 0.44, shiba: 0.47, corgi: 0.47, goldfish: 0.5, parrot: 0.92 };

function piecesOf(kind: PetKind, detail: Detail): Piece[] {
  const near = detail === 'near';
  const own = kind === 'goldfish' ? goldfish(near) : kind === 'parrot' ? parrot(near) : kind === 'shiba' || kind === 'corgi' ? dog(kind, near) : cat(kind, near);
  return [...own, HEART_PIECE(HEART_AT[kind])];
}

const PIVOTS: Record<PetKind, PetBuild['pivots']> = (() => {
  const legs = (x: number, y: number, front: number, back: number) => ({
    [PART.legFL]: [-x, y, front] as Vec3, [PART.legFR]: [x, y, front] as Vec3, [PART.legBL]: [-x, y, back] as Vec3, [PART.legBR]: [x, y, back] as Vec3,
  });
  const catPivots: PetBuild['pivots'] = {
    [PART.body]: [0, 0.1, -0.09], [PART.head]: [0, 0.2, 0.07], [PART.tail]: [0, 0.15, -0.125], [PART.earL]: [-0.062, 0.32, 0.098], [PART.earR]: [0.062, 0.32, 0.098],
    [PART.eyes]: [0, 0.268, 0.196], [PART.smile]: [0, 0.268, 0.196], ...legs(0.046, 0.11, 0.055, -0.09), [PART.heart]: [0, HEART_AT['orange-cat'], 0],
  };
  return {
    'orange-cat': catPivots, 'tuxedo-cat': catPivots,
    shiba: {
      [PART.body]: [0, 0.11, -0.09], [PART.head]: [0, 0.225, 0.07], [PART.tail]: [0, 0.215, -0.125], [PART.earL]: [-0.066, 0.35, 0.096], [PART.earR]: [0.066, 0.35, 0.096],
      [PART.eyes]: [0, 0.302, 0.2], [PART.smile]: [0, 0.302, 0.2], ...legs(0.05, 0.12, 0.06, -0.09), [PART.heart]: [0, HEART_AT.shiba, 0],
    },
    corgi: {
      [PART.body]: [0, 0.085, -0.12], [PART.head]: [0, 0.2, 0.095], [PART.tail]: [0, 0.17, -0.155], [PART.earL]: [-0.062, 0.315, 0.123], [PART.earR]: [0.062, 0.315, 0.123],
      [PART.eyes]: [0, 0.274, 0.225], [PART.smile]: [0, 0.274, 0.225], ...legs(0.05, 0.092, 0.085, -0.12), [PART.heart]: [0, HEART_AT.corgi, 0],
    },
    goldfish: { [PART.body]: [0, 0.32, 0], [PART.extra]: [0, 0.32, 0], [PART.tail]: [-0.12, 0.215, -0.05], [PART.heart]: [0, HEART_AT.goldfish, 0] },
    parrot: {
      [PART.body]: [0, 0.61, 0], [PART.head]: [0, 0.745, 0.01], [PART.tail]: [0, 0.62, -0.03], [PART.eyes]: [0, 0.796, 0.054], [PART.smile]: [0, 0.796, 0.054],
      [PART.legFL]: [-0.05, 0.74, 0], [PART.legFR]: [0.05, 0.74, 0], [PART.heart]: [0, HEART_AT.parrot, 0],
    },
  };
})();

/** The geometry of one pet at rest (position, normal, color, no index); round where it is round. The caller owns it. */
export function petGeometry(kind: PetKind, detail: Detail): PetBuild {
  const pieces = piecesOf(kind, detail).map(([id, g]): Piece => [id, withoutFlat(g)]);
  const parts = new Uint8Array(pieces.reduce((n, [, g]) => n + g.getAttribute('position').count, 0));
  let at = 0;
  for (const [id, g] of pieces) {
    const n = g.getAttribute('position').count;
    parts.fill(id, at, at + n);
    at += n;
  }
  const geometry = mergeGeometries(pieces.map(([, g]) => g), false);
  for (const [, g] of pieces) g.dispose();
  if (!geometry) throw new Error('office3d: a pet could not be merged');
  return { geometry, parts, pivots: PIVOTS[kind] };
}

/** `part` leaves the corners of a ball's poles as triangles without area; they are dropped. */
function withoutFlat(g: THREE.BufferGeometry): THREE.BufferGeometry {
  const { position, normal, color } = g.attributes;
  const [a, b, c] = [new THREE.Vector3(), new THREE.Vector3(), new THREE.Vector3()];
  const kept: number[] = [];
  for (let i = 0; i < position.count; i += 3) {
    a.fromBufferAttribute(position, i);
    b.fromBufferAttribute(position, i + 1).sub(a);
    c.fromBufferAttribute(position, i + 2).sub(a);
    if (b.cross(c).lengthSq() > 1e-14) kept.push(i, i + 1, i + 2);
  }
  const out = new THREE.BufferGeometry();
  for (const [name, attribute] of [['position', position], ['normal', normal], ['color', color]] as const) {
    const values = new Float32Array(kept.length * 3);
    kept.forEach((i, k) => values.set([attribute.getX(i), attribute.getY(i), attribute.getZ(i)], k * 3));
    out.setAttribute(name, new THREE.BufferAttribute(values, 3));
  }
  g.dispose();
  return out;
}

/** The round basket a cat or a dog sleeps in: a soft ring with a cushion. */
export function basketParts(kind: PetKind): THREE.BufferGeometry[] {
  const [ring, cushion] = kind === 'orange-cat' ? ['#7fb9b3', '#fdf0d9'] : kind === 'tuxedo-cat' ? ['#d98f8a', '#fbeee6'] : kind === 'shiba' ? ['#c96f5a', '#fae6c8'] : ['#6f9ccb', '#eef4fb'];
  return [
    part(new THREE.TorusGeometry(0.185, 0.045, 5, 14).rotateX(Math.PI / 2), ring, [0, 0.042, 0], [0, 0, 0], [1, 1, 1.05]),
    part(new THREE.CircleGeometry(0.185, 14).rotateX(-Math.PI / 2), cushion, [0, 0.035, 0], [0, 0, 0], [1, 1, 1.05]),
  ];
}
