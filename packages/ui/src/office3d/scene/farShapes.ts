// The simple version of everything in scene/accessoryShapes.ts, for the usual view of the room, where a head is
// some 40 pixels: the same outline, place and colours with a handful of triangles. Twenty people in full dress
// add at most 2,080 (FAR_LIMIT each); scene/dress.ts swaps in the full version when the camera comes close.
// Triangle limits: test/office3d/farView.test.ts.
import * as THREE from 'three';
import type { HandShape, OrnamentShape, SkinTone, WearableShape } from '../logic/appearance.ts';
import {
  BALLOON_Y, EYE_X, EYE_Y, FACE_Z, FRECKLES, FRECKLE_COLOR, MASK_LINE, box, boxy, dome, lighten, mirrored, part, ridged, shade, sheet, star, tube, withoutSlivers,
  type Part, type Vec3,
} from './accessoryShapes.ts';
import { farSeasonHandParts, farSeasonOrnamentParts, farSeasonWearableParts } from './farSeasonShapes.ts';

/** Most triangles of one thing, by where it goes: 104 for a person who wears one of each. */
export const FAR_LIMIT = { head: 48, face: 16, hand: 24, desk: 16 } as const;

export const octa = (radius: number) => new THREE.OctahedronGeometry(radius);
/** A cone or pyramid without its underside. */
export const cone = (radius: number, height: number, sides: number) => new THREE.ConeGeometry(radius, height, sides, 1, true);
/** A flat many-sided disc facing +z, drawn without a middle corner. */
export const disc = (radius: number, sides: number, turn = 0) => new THREE.ShapeGeometry(new THREE.Shape(
  Array.from({ length: sides }, (_, i) => new THREE.Vector2(Math.cos(turn + (i / sides) * Math.PI * 2) * radius, Math.sin(turn + (i / sides) * Math.PI * 2) * radius)),
));
/** A diamond facing +z, two triangles. */
export const diamond = (radius: number) => disc(radius, 4);
/** A flat rectangle facing +z. */
export const card = (width: number, height: number) => new THREE.PlaneGeometry(width, height);
export const lid = (radius: number, sides: number) => disc(radius, sides, Math.PI / 2).rotateX(-Math.PI / 2);
/** A face and its mirror image on the other side of the head. */
export const pair = (color: string, ...faces: Vec3[][]): Part => sheet(color, ...faces.flatMap(f => [f, mirrored(f)]));

/** Rings of the same number of points joined into a skin; a last ring of one point closes it. */
export function loft(color: string, rings: ReadonlyArray<readonly Vec3[]>): Part {
  const faces: Vec3[][] = [];
  for (let i = 0; i + 1 < rings.length; i++) {
    const [low, high] = [rings[i], rings[i + 1]];
    for (let k = 0; k < low.length; k++) {
      const n = (k + 1) % low.length;
      faces.push(high.length === 1 ? [low[k], low[n], high[0]] : [low[k], low[n], high[n], high[k]]);
    }
  }
  return sheet(color, ...faces);
}
/** Eight points around the head at height `y`, as a rounded square like the hats of the full version. */
export function around(y: number, x: number, z: number, cx = 0, cz = 0.01): Vec3[] {
  return Array.from({ length: 8 }, (_, i) => {
    const a = (i / 8) * Math.PI * 2;
    const k = 1 / Math.pow(Math.sin(a) ** 4 + Math.cos(a) ** 4, 1 / 4);
    return [cx + Math.sin(a) * k * x, y, cz + Math.cos(a) * k * z];
  });
}

/** A hair band over the head: its top and its front, 20 triangles. */
export function band(color: string, wide: number, z: number, depth: number): Part {
  const arch = [[0.206, -0.03], [0.2, 0.115], [0.115, 0.187]] as const;
  const [zf, zb] = [z + depth, z - depth];
  const faces: Vec3[][] = [];
  const add = (a: readonly [number, number], b: readonly [number, number]) => {
    const [ai, bi] = [a, b].map(([x, y]) => [x - Math.sign(x) * wide, y - (y > 0.15 ? wide : 0)] as const);
    faces.push(
      [[a[0], a[1], zf], [a[0], a[1], zb], [b[0], b[1], zb], [b[0], b[1], zf]],
      [[ai[0], ai[1], zf], [a[0], a[1], zf], [b[0], b[1], zf], [bi[0], bi[1], zf]],
    );
  };
  const left = arch.map(([x, y]) => [-x, y] as const);
  add(arch[0], arch[1]);
  add(arch[1], arch[2]);
  add(arch[2], left[2]);
  add(left[2], left[1]);
  add(left[1], left[0]);
  return sheet(color, ...faces);
}

/** The simple version of `shape` in the head frame (see wearableParts); `sunglasses` stands for the pack's model. */
export function farWearableParts(shape: WearableShape | 'sunglasses', color: string, accent: string, skin: SkinTone = 'light'): Part[] {
  const z = FACE_Z + 0.012;
  switch (shape) {
    case 'cap':
      return [
        part(boxy(dome(8, 2)), color, [0, 0.045, 0.012], [0, 0, 0], [0.193, 0.148, 0.207]),
        part(new THREE.CircleGeometry(0.17, 5, Math.PI, Math.PI).rotateX(-Math.PI / 2), accent, [0, 0.062, 0.185], [0.14, 0, 0], [1, 1, 0.92]),
        part(new THREE.ShapeGeometry(star(0.052)), lighten(accent, 0.6), [0, 0.116, 0.21], [-0.5, 0, 0]),
      ];
    case 'beanie':
      return [
        part(boxy(dome(8, 2)), color, [0, 0.07, 0.01], [0, 0, 0], [0.19, 0.152, 0.204]),
        loft(accent, [around(0.035, 0.206, 0.22), around(0.105, 0.198, 0.212)]),
        part(octa(0.056), '#fbf7ee', [0, 0.238, 0.01]),
      ];
    case 'headphones':
      return [
        band(color, 0.03, -0.035, 0.03),
        ...[-1, 1].map(side => {
          const at = (r: number, x: number): Vec3[] => Array.from({ length: 6 }, (_, i) => {
            const a = ((i + 0.5) / 6) * Math.PI * 2 + Math.PI / 6;
            return [side * x, -0.04 + Math.sin(a) * r, -0.035 + Math.cos(a) * r];
          });
          const [inner, outer] = [at(0.07, 0.196), at(0.058, 0.252)];
          // Without the side that looks at the floor.
          const faces = [0, 1, 2, 4, 5].map(i => [inner[i], outer[i], outer[(i + 1) % 6], inner[(i + 1) % 6]]);
          return [sheet(color, ...faces.map(f => (side < 0 ? [...f].reverse() : f))), sheet(accent, side > 0 ? [...outer].reverse() : outer)];
        }).flat(),
      ];
    case 'party-hat': {
      const r = (k: number) => 0.098 * (1 - k / 3) + 0.003;
      const parts = [0, 1].map(i => part(tube(r(i + 1), r(i), 0.075, 8, true), i % 2 ? accent : color, [0, 0.0375 + i * 0.075, 0]));
      parts.push(part(cone(r(2), 0.075, 8), color, [0, 0.1875, 0]), part(octa(0.034), '#fbf7ee', [0, 0.235, 0]));
      const tilt = new THREE.Matrix4().compose(new THREE.Vector3(0.045, 0.156, 0.035), new THREE.Quaternion().setFromEuler(new THREE.Euler(0.06, 0, -0.24)), new THREE.Vector3(1, 1, 1));
      return parts.map(p => p.applyMatrix4(tilt));
    }
    case 'bucket-hat': {
      const top = around(0.18, 0.166, 0.178);
      return [
        sheet(color, top),
        loft(color, [around(0.065, 0.197, 0.211), top]),
        loft(shade(color, 0.88), [around(0.034, 0.266, 0.286), around(0.07, 0.196, 0.21)]),
      ];
    }
    case 'beret':
      return [
        loft(accent, [around(0.048, 0.186, 0.202), around(0.108, 0.189, 0.205)]),
        part(boxy(dome(8, 2)), color, [0.018, 0.098, 0.004], [0.04, 0, -0.08], [0.222, 0.102, 0.232]),
        part(cone(0.013, 0.05, 4), accent, [0.03, 0.218, 0], [0, 0, -0.4]),
      ];
    case 'flower-crown': {
      const parts = [loft('#6fa35a', [around(0.075, 0.19, 0.214), around(0.112, 0.184, 0.208)])];
      [color, '#ffffff', accent, color, '#ffffff', accent, color, accent].forEach((c, i) => {
        const [x, , fz] = around(0, 0.192, 0.216, 0, 0.012)[i];
        parts.push(part(cone(0.052, 0.024, 4).rotateX(Math.PI / 2), c, [x, 0.092 + (i % 2) * 0.014, fz], [0, (i / 8) * Math.PI * 2, 0]));
      });
      return parts;
    }
    case 'cat-ears':
      return [
        band(color, 0.022, -0.005, 0.02),
        ...[-1, 1].flatMap(side => [
          part(cone(0.076, 0.135, 4).rotateY(Math.PI / 4), color, [side * 0.108, 0.214, -0.005], [0, 0, side * -0.3], [1, 1, 0.55]),
          part(sheet(accent, [[-0.032, -0.045, 0.031], [0.032, -0.045, 0.031], [0, 0.036, 0.013]]), accent, [side * 0.108, 0.21, -0.002], [0, 0, side * -0.3]),
        ]),
      ];
    case 'bunny-ears': {
      const tall = (p: Part) => p.applyMatrix4(new THREE.Matrix4().makeRotationZ(0.14).setPosition(-0.075, 0.29, -0.005));
      return [
        band(color, 0.022, -0.005, 0.02),
        // One ear stands up, the other one flops over.
        tall(part(tube(0.056, 0.03, 0.17, 4, true), color, [0, -0.055, 0], [0, 0, 0], [1, 1, 0.55])),
        tall(part(cone(0.056, 0.1, 4), color, [0, 0.08, 0], [0, 0, 0], [1, 1, 0.55])),
        tall(sheet(accent, [[0, -0.1, 0.036], [0.026, 0.01, 0.036], [0, 0.085, 0.024], [-0.026, 0.01, 0.036]])),
        part(tube(0.048, 0.036, 0.13, 4, true), color, [0.08, 0.235, -0.005], [0, 0, -0.16], [1, 1, 0.55]),
        part(cone(0.056, 0.17, 4), color, [0.148, 0.262, -0.002], [0, 0, -1.95], [1, 1, 0.6]),
        sheet(accent, [[0.064, 0.19, 0.022], [0.102, 0.19, 0.022], [0.112, 0.275, 0.03], [0.074, 0.28, 0.03]]),
      ];
    }
    case 'chef-hat':
      return [
        loft(color, [around(0.05, 0.194, 0.209), around(0.17, 0.186, 0.2)]),
        part(boxy(new THREE.SphereGeometry(1, 8, 3)), shade(color, 0.98), [0, 0.215, 0.01], [0, 0, 0], [0.232, 0.105, 0.24]),
      ];
    case 'santa-hat':
      return [
        loft(accent, [around(0.03, 0.212, 0.228), around(0.1, 0.206, 0.222)]),
        loft(color, [around(0.09, 0.198, 0.214), around(0.205, 0.098, 0.106, 0.016), [[0.176, 0.268, 0.01]]]),
        part(octa(0.056), accent, [0.186, 0.24, 0.01]),
      ];
    case 'pumpkin-hat':
      return [
        // Its underside is inside the head.
        part(boxy(ridged(new THREE.SphereGeometry(1, 12, 2, 0, Math.PI * 2, 0, Math.PI * 0.64), 12, 0.84)), color, [0, 0.165, 0.01], [0, 0, 0], [0.236, 0.158, 0.25]),
        part(cone(0.032, 0.11, 4), accent, [0.01, 0.36, 0.01], [0, 0, -0.3]),
      ];
    case 'crown': {
      const [low, high] = [around(0.054, 0.19, 0.204), around(0.128, 0.198, 0.212)];
      const faces: Vec3[][] = [];
      for (let i = 0; i < 8; i++) {
        const [a, b] = [high[i], high[(i + 1) % 8]];
        const tip: Vec3 = [(a[0] + b[0]) / 2, 0.198, (a[2] + b[2]) / 2];
        faces.push([a, b, tip], [b, a, tip]);
      }
      const gems = [0, 2, 4, 6].map(i => part(diamond(0.028), i % 4 ? '#4fa3e8' : '#e8486a', [Math.sin(i * Math.PI / 4) * 0.199, 0.092, 0.01 + Math.cos(i * Math.PI / 4) * 0.213], [0, i * Math.PI / 4, 0]));
      return [loft(color, [low, high]), sheet(color, ...faces), loft(accent, [around(0.128, 0.198, 0.212), [[0, 0.2, 0.01]]]), ...gems];
    }
    case 'glasses-round':
    case 'glasses-square': {
      // Two lens frames open at the top, one bar over both, an arm on each side.
      const round = shape === 'glasses-round';
      const [w, h, t] = round ? [0.055, 0.052, 0.015] : [0.066, 0.052, 0.015];
      const foot = round ? 0.72 : 0.92;
      const y = EYE_Y;
      const right: Vec3[][] = [];
      for (const s of [-1, 1]) {
        const face: Vec3[] = [[EYE_X + s * (w - t), y + h - t, z], [EYE_X + s * w, y + h - t, z], [EYE_X + s * w * foot, y - h, z], [EYE_X + s * (w * foot - t), y - h + t * 0.6, z]];
        right.push(s > 0 ? [...face].reverse() : face);
      }
      right.push([[EYE_X - w * foot, y - h, z], [EYE_X + w * foot, y - h, z], [EYE_X + w * foot - t, y - h + t, z], [EYE_X - w * foot + t, y - h + t, z]]);
      const end = EYE_X + w;
      return [
        pair(color, ...right, [[end, y + h - t, z], [0.182, y + 0.02, 0], [end, y + h, z]]),
        sheet(color, [[-end, y + h - t, z], [end, y + h - t, z], [end, y + h, z], [-end, y + h, z]]),
      ];
    }
    case 'sunglasses': {
      const y = EYE_Y;
      return [
        pair(accent, [[0.016, y + 0.036, z], [0.028, y - 0.034, z], [0.062, y - 0.052, z], [0.112, y - 0.04, z], [0.134, y + 0.036, z]]),
        pair(color, [[0.13, y + 0.018, z], [0.184, y + 0.02, 0], [0.134, y + 0.044, z]]),
        sheet(color, [[-0.136, y + 0.026, z + 0.002], [0.136, y + 0.026, z + 0.002], [0.136, y + 0.048, z + 0.002], [-0.136, y + 0.048, z + 0.002]]),
      ];
    }
    case 'glasses-heart': {
      const y = EYE_Y;
      const outline = (k: number, dz: number): Vec3[] => ([[0, -0.066], [0.066, 0.024], [0.038, 0.058], [0, 0.034], [-0.038, 0.058], [-0.066, 0.024]] as const)
        .map(([x, dy]): Vec3 => [0.078 + x * k, y + dy * k, z + dz]);
      return [
        pair(color, outline(1, 0), [[0.14, y + 0.012, z], [0.184, y + 0.02, 0], [0.14, y + 0.034, z]]),
        pair(accent, [[0.05, y - 0.004, z + 0.002], [0.078, y - 0.04, z + 0.002], [0.106, y - 0.004, z + 0.002]].map(p => p as Vec3)),
        sheet(color, [[-0.02, y + 0.012, z], [0.02, y + 0.012, z], [0.02, y + 0.028, z], [-0.02, y + 0.028, z]]),
      ];
    }
    case 'monocle':
      return [
        part(new THREE.RingGeometry(0.042, 0.06, 6, 1), color, [EYE_X, EYE_Y, z]),
        sheet(color, [[0.13, -0.05, z], [0.166, -0.128, 0.137], [0.174, -0.114, 0.137], [0.138, -0.038, z]], [[0.17, -0.128, 0.135], [0.204, -0.08, 0.008], [0.204, -0.066, 0.008], [0.17, -0.114, 0.135]]),
      ];
    case 'face-mask': {
      const [, front, corner, , back] = MASK_LINE;
      const row = ([x, zz]: readonly [number, number], y: number, k = 1): Vec3 => [x * k, y, zz * k];
      const [top, low] = [-0.042, -0.146];
      const cheek: readonly [number, number] = [0.172, 0.142];
      return [
        pair(color, [row(front, low), row(corner, low + 0.004), row(cheek, low + 0.008), row(cheek, top - 0.008), row(corner, top - 0.004), row(front, top)],
          [row(cheek, low + 0.008), row(back, low + 0.012), row(back, top - 0.012), row(cheek, top - 0.008)]),
        sheet(color, [row([-front[0], front[1]], low), row(front, low), row(front, top), row([-front[0], front[1]], top)]),
        sheet(shade(color, 0.84), [row([-front[0], front[1]], -0.102, 1.02), row(front, -0.102, 1.02), row(front, -0.092, 1.02), row([-front[0], front[1]], -0.092, 1.02)]),
      ];
    }
    case 'cat-muzzle': {
      const y = -0.083;
      return [
        pair(color, [[0, y + 0.018, z + 0.008], [0, y - 0.034, z + 0.006], [0.044, y - 0.03, z + 0.002], [0.072, y - 0.002, z - 0.004], [0.044, y + 0.03, z + 0.002]]),
        sheet(accent, [[-0.02, -0.048, z + 0.012], [0, -0.072, z + 0.014], [0.02, -0.048, z + 0.012]]),
        pair('#5b4a45', [[0.056, -0.075, z], [0.134, -0.066, z + 0.004], [0.056, -0.067, z]], [[0.056, -0.098, z], [0.132, -0.103, z + 0.004], [0.056, -0.09, z]]),
      ];
    }
    case 'blush':
      return [-1, 1].map(side => part(disc(0.027, 8), color, [side * 0.106, -0.066, FACE_Z], [0, 0, 0], [1.15, 0.8, 1]));
    case 'freckles':
      return [-1, 1].flatMap(side => FRECKLES.slice(0, 3).map(([x, y, r]) => part(diamond(r * 1.35), FRECKLE_COLOR[skin] ?? color, [side * x, y, FACE_Z])));
    default:
      return farSeasonWearableParts(shape, color, accent);
  }
}

/** A face that is also seen from its back. */
export const both = (tone: string, face: Vec3[]) => sheet(tone, face, [...face].reverse());

/** The simple version of a desk ornament (see ornamentParts). */
export function farOrnamentParts(shape: OrnamentShape, color: string): Part[] {
  switch (shape) {
    case 'cactus':
      return [
        // Pot and foot are cones whose points are inside the desk.
        part(cone(0.075, 0.09, 4).rotateX(Math.PI), '#c8693f', [0, 0.01, 0], [0, 0.4, 0]),
        part(tube(0.034, 0.042, 0.13, 4, true), color, [0, 0.108, 0], [0, 0.4, 0]),
        part(cone(0.034, 0.03, 4), '#f08fb0', [0, 0.188, 0], [0, 0.4, 0]),
      ];
    case 'trophy':
      return [
        part(cone(0.075, 0.09, 4), '#4a3b2f', [0, 0.02, 0], [0, Math.PI / 4, 0]),
        part(tube(0.06, 0.018, 0.09, 4, true), color, [0, 0.095, 0], [0, Math.PI / 4, 0]),
        part(lid(0.058, 4), shade(color, 0.8), [0, 0.132, 0], [0, Math.PI / 4, 0]),
      ];
    case 'cup-100':
      return [
        part(cone(0.084, 0.13, 4), '#4a3b2f', [0, 0.05, 0], [0, Math.PI / 4, 0]),
        part(tube(0.066, 0.018, 0.085, 4, true), color, [0, 0.12, 0], [0, Math.PI / 4, 0]),
        part(lid(0.066, 4), lighten(color, 0.35), [0, 0.162, 0], [0, Math.PI / 4, 0]),
        both('#d8453f', [[-0.034, 0.162, 0], [0.034, 0.162, 0], [0, 0.232, 0]]),
      ];
    case 'duck':
      return [
        part(cone(0.054, 0.075, 5), color, [0, 0.034, -0.008], [-0.2, 0, 0], [1, 1, 1.35]),
        part(octa(0.04), color, [0, 0.092, 0.024], [0, Math.PI / 4, 0]),
        sheet('#ee8a3c', [[-0.014, 0.088, 0.05], [0.014, 0.088, 0.05], [0, 0.084, 0.086]], [[-0.014, 0.088, 0.05], [0, 0.084, 0.086], [0, 0.076, 0.05]], [[0.014, 0.088, 0.05], [0, 0.076, 0.05], [0, 0.084, 0.086]]),
      ];
    default:
      return farSeasonOrnamentParts(shape, color);
  }
}

/** The simple version of a held thing (see handParts). */
export function farHandParts(shape: HandShape, color: string, accent: string): Part[] {
  switch (shape) {
    case 'mug':
      return [
        part(tube(0.05, 0.045, 0.092, 6, true), color, [0, 0.02, 0]),
        part(lid(0.046, 6).rotateY(Math.PI / 6), '#6b4428', [0, 0.06, 0]),
        both(color, [[0.04, 0.05, 0], [0.076, 0.042, 0], [0.076, 0, 0], [0.04, -0.01, 0]]),
        part(diamond(0.02), accent, [0, 0.022, 0.0475]),
      ];
    case 'thermos':
      return [
        part(tube(0.04, 0.04, 0.125, 5, true), color, [0, 0.0215, 0]),
        part(tube(0.026, 0.036, 0.045, 5, true), lighten(color, 0.55), [0, 0.107, 0]),
        part(lid(0.026, 5), accent, [0, 0.1295, 0]),
      ];
    case 'bubble-tea':
      return [
        part(tube(0.05, 0.038, 0.115, 5, true), color, [0, 0.02, 0]),
        part(cone(0.054, 0.034, 5), '#fdfaf3', [0, 0.09, 0]),
        both(accent, [[0.004, 0.09, 0], [0.018, 0.09, 0], [0.032, 0.195, 0], [0.018, 0.195, 0]]),
        part(disc(0.022, 6), '#3b2418', [0, -0.016, 0.036], [0.1, 0, 0], [1.2, 0.6, 1]),
      ];
    case 'tablet':
      return [
        part(box(0.15, 0.19, 0.012), color, [0, 0.045, 0]),
        part(card(0.132, 0.167), '#dff0ff', [0, 0.045, -0.0065], [0, Math.PI, 0]),
        part(card(0.113, 0.051), accent, [0, 0.092, -0.0072], [0, Math.PI, 0]),
        part(diamond(0.034), accent, [0, 0.05, 0.0068]),
      ];
    case 'notebook':
      return [
        part(box(0.13, 0.17, 0.022), color, [0, 0.04, 0]),
        part(card(0.014, 0.160), '#fdf9ee', [0.0655, 0.04, 0], [0, Math.PI / 2, 0]),
        ...[1, -1].map(s => part(card(0.017, 0.170), accent, [0.042, 0.04, s * 0.0116], [0, s > 0 ? 0 : Math.PI, 0])),
        part(card(0.051, 0.034), '#fffdf6', [-0.02, 0.08, 0.0116], [0, 0, 0]),
      ];
    case 'book':
      return [-1, 1].flatMap(side => {
        const turn: Vec3 = [-0.35, side * 0.32, 0];
        const page = (tone: string, x: number, y: number, z: number, w: number, h: number, back: boolean) =>
          part(card(w, h).rotateY(back ? Math.PI : 0), tone, [side * x, y, z], turn);
        return [
          page(color, 0.054, 0.045, 0.018, 0.108, 0.15, false),
          page(color, 0.054, 0.045, 0.012, 0.108, 0.15, true),
          page('#fdf6e3', 0.051, 0.048, -0.003, 0.1, 0.138, true),
          page('#b9ad95', 0.05, 0.06, -0.0052, 0.066, 0.014, true),
          part(diamond(0.022), accent, [side * 0.056, 0.045, 0.021], turn),
        ];
      });
    case 'fan':
      return [
        part(tube(0.017, 0.02, 0.1, 3, true), color, [0, 0, 0]),
        part(disc(0.07, 6), color, [0, 0.118, 0.004]),
        part(disc(0.07, 6), color, [0, 0.118, -0.004], [0, Math.PI, 0]),
        ...[1, -1].map(s => part(disc(0.05, 6), lighten(accent, 0.45), [0, 0.118, s * 0.006], [0, s > 0 ? 0 : Math.PI, 0])),
        part(diamond(0.02), accent, [0, 0.118, 0.009]),
      ];
    case 'balloon': {
      const string = (x: number, zz: number): Vec3[] => [[-x, -0.04, -zz], [x, -0.04, zz], [0, BALLOON_Y - 0.13, 0]];
      return [
        // Widest above the middle and drawn in towards the string.
        part(withoutSlivers(new THREE.LatheGeometry([[0, -0.155], [0.112, -0.045], [0.118, 0.07], [0, 0.145]].map(([x, y]) => new THREE.Vector2(x, y)), 5)), color, [0, BALLOON_Y, 0], [0, 0.3, 0]),
        both('#8d93a0', string(0.006, 0)),
        both('#8d93a0', string(0, 0.006)),
      ];
    }
    default:
      return farSeasonHandParts(shape, color, accent);
  }
}
