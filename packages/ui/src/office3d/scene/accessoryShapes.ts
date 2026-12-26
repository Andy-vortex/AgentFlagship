// The shapes of everything small a person wears, holds or keeps on the desk (look slots head, face, hand and
// desk): low-poly parts built from three's primitives, coloured per vertex and merged into one geometry per
// shape. No textures and no outside assets, except the sunglasses, a CC0 model of the character pack that gets
// its colours here (modelPart). These are the versions seen from close by; scene/farShapes.ts has the simple ones
// of the usual view. Only geometry is made here; who wears what, sharing and disposal are in scene/dress.ts.
// Triangle limits: test/office3d/accessories.test.ts.
import * as THREE from 'three';
import { mergeGeometries } from 'three/examples/jsm/utils/BufferGeometryUtils.js';
import { seasonHandParts, seasonOrnamentParts, seasonWearableParts } from './seasonShapes.ts';
import type { AccessoryModel, HandShape, OrnamentShape, SkinTone, WearableShape } from '../logic/appearance.ts';

export type Part = THREE.BufferGeometry;
export type Vec3 = [number, number, number];

/** A part placed and painted: non-indexed, with a colour attribute, ready to merge. */
export function part(geometry: THREE.BufferGeometry, color: string, at: Vec3 = [0, 0, 0], rotation: Vec3 = [0, 0, 0], scale: Vec3 = [1, 1, 1]): Part {
  const g = geometry.index ? geometry.toNonIndexed() : geometry;
  if (g !== geometry) geometry.dispose();
  g.deleteAttribute('uv');
  g.applyMatrix4(new THREE.Matrix4().compose(new THREE.Vector3(...at), new THREE.Quaternion().setFromEuler(new THREE.Euler(...rotation)), new THREE.Vector3(...scale)));
  const c = new THREE.Color(color);
  const colors = new Float32Array(g.getAttribute('position').count * 3);
  for (let i = 0; i < colors.length; i += 3) c.toArray(colors, i);
  g.setAttribute('color', new THREE.BufferAttribute(colors, 3));
  return g;
}

export function mergeParts(parts: Part[]): THREE.BufferGeometry {
  const merged = mergeGeometries(parts, false);
  for (const p of parts) p.dispose();
  if (!merged) throw new Error('accessory parts do not merge');
  merged.computeVertexNormals();
  merged.computeBoundingSphere();
  return merged;
}

export function shade(hex: string, factor: number): string {
  return '#' + new THREE.Color(hex).multiplyScalar(factor).getHexString();
}

/** `color` mixed with white (0 = as it is, 1 = white). */
export function lighten(hex: string, amount: number): string {
  return '#' + new THREE.Color(hex).lerp(new THREE.Color('#ffffff'), amount).getHexString();
}

/**
 * The characters' heads are rounded boxes, not balls: this pushes the ring of a round shape (around the y
 * axis) out towards a rounded square, so a hat follows the head instead of cutting its corners.
 */
export function boxy(geometry: THREE.BufferGeometry): THREE.BufferGeometry {
  const pos = geometry.getAttribute('position');
  for (let i = 0; i < pos.count; i++) {
    const x = pos.getX(i);
    const z = pos.getZ(i);
    const r = Math.hypot(x, z);
    if (r < 1e-6) continue;
    const k = 1 / Math.pow((x / r) ** 4 + (z / r) ** 4, 1 / 4);
    pos.setX(i, x * k);
    pos.setZ(i, z * k);
  }
  return geometry;
}

/** Every second step around the y axis pulled in to `inner` of its radius: knitted ribs, pumpkin ridges, petals. */
export function ridged(geometry: THREE.BufferGeometry, steps: number, inner: number): THREE.BufferGeometry {
  const pos = geometry.getAttribute('position');
  for (let i = 0; i < pos.count; i++) {
    // The hair keeps corners that lie half a step on (a ball of 14 begins there) on one side, so the ball closes.
    const step = Math.round((Math.atan2(pos.getX(i), pos.getZ(i)) / (Math.PI * 2)) * steps + 1e-4);
    if (Math.abs(step) % 2 === 0) continue;
    pos.setX(i, pos.getX(i) * inner);
    pos.setZ(i, pos.getZ(i) * inner);
  }
  return geometry;
}

/** The same for an arch in the xy plane (a hair band over the top of the head). */
export const boxyArch = (geometry: THREE.BufferGeometry) => boxy(geometry.rotateX(-Math.PI / 2)).rotateX(Math.PI / 2);

/** A bent tube through `path` (x, y, z, radius); closed at an end whose radius is 0. `level`: it starts on a level ring. */
export function bent(path: readonly (readonly [number, number, number, number])[], sides: number, level = false): THREE.BufferGeometry {
  const at = path.map(p => new THREE.Vector3(p[0], p[1], p[2]));
  const rings = at.map((p, i) => {
    const along = new THREE.Vector3().subVectors(at[Math.min(i + 1, at.length - 1)], at[Math.max(i - 1, 0)]).normalize();
    if (level && i === 0) along.set(0, 1, 0);
    const side = new THREE.Vector3(0, 0, 1);
    const up = new THREE.Vector3().crossVectors(side, along).normalize();
    side.crossVectors(along, up);
    return Array.from({ length: sides + 1 }, (_, k) => {
      const a = (k / sides) * Math.PI * 2;
      return p.clone().addScaledVector(up, Math.cos(a) * path[i][3]).addScaledVector(side, Math.sin(a) * path[i][3]);
    });
  });
  const out: number[] = [];
  const triangle = (a: THREE.Vector3, b: THREE.Vector3, c: THREE.Vector3) => out.push(...a.toArray(), ...b.toArray(), ...c.toArray());
  for (let i = 0; i + 1 < rings.length; i++) {
    for (let k = 0; k < sides; k++) {
      const [a, b, c, d] = [rings[i][k], rings[i][k + 1], rings[i + 1][k], rings[i + 1][k + 1]];
      if (path[i][3] > 0) triangle(a, b, c);
      if (path[i + 1][3] > 0) triangle(b, d, c);
    }
  }
  const g = new THREE.BufferGeometry();
  g.setAttribute('position', new THREE.Float32BufferAttribute(out, 3));
  g.computeVertexNormals();
  return g;
}

/** A lathe turns its points on the axis into triangles without area; they are left out. */
export function withoutSlivers(g: THREE.BufferGeometry): THREE.BufferGeometry {
  const pos = g.getAttribute('position');
  const kept: number[] = [];
  for (let i = 0; i < g.index!.count; i += 3) {
    const corners = [0, 1, 2].map(k => g.index!.getX(i + k));
    const [a, b, c] = corners.map(v => new THREE.Vector3().fromBufferAttribute(pos, v));
    if (b.sub(a).cross(c.sub(a)).lengthSq() > 1e-12) kept.push(...corners);
  }
  g.setIndex(kept);
  return g;
}

export const dome = (around = 12, up = 4) => new THREE.SphereGeometry(1, around, up, 0, Math.PI * 2, 0, Math.PI / 2);
export const tube = (top: number, bottom: number, height: number, sides: number, open = false) => new THREE.CylinderGeometry(top, bottom, height, sides, 1, open);
export const ring = (radius: number, thickness: number, around: number, sides = 4) => new THREE.TorusGeometry(radius, thickness, sides, around).rotateX(Math.PI / 2);
export const box = (x: number, y: number, z: number) => new THREE.BoxGeometry(x, y, z);
export const ball = (radius: number, detail = 0) => new THREE.IcosahedronGeometry(radius, detail);

/** A small flower facing +z: petals (a flat ridged cone) and a heart. */
function flower(color: string, at: Vec3, yaw: number, size: number, heart = '#ffd65c'): Part[] {
  const petals = ridged(new THREE.ConeGeometry(size, size * 0.4, 10, 1, true), 10, 0.72);
  return [
    part(petals.rotateX(Math.PI / 2), color, at, [0, yaw, 0]),
    part(new THREE.OctahedronGeometry(size * 0.4), heart, [at[0] + Math.sin(yaw) * size * 0.16, at[1], at[2] + Math.cos(yaw) * size * 0.16], [0, yaw, 0], [1, 1, 0.55]),
  ];
}

/** A heart outline of about `size` across, centred on the origin, in the xy plane. */
export function heart(size: number): THREE.Shape {
  const s = new THREE.Shape();
  s.moveTo(0, -0.5 * size);
  s.bezierCurveTo(-0.32 * size, -0.22 * size, -0.55 * size, 0.02 * size, -0.52 * size, 0.24 * size);
  s.bezierCurveTo(-0.48 * size, 0.5 * size, -0.12 * size, 0.52 * size, 0, 0.26 * size);
  s.bezierCurveTo(0.12 * size, 0.52 * size, 0.48 * size, 0.5 * size, 0.52 * size, 0.24 * size);
  s.bezierCurveTo(0.55 * size, 0.02 * size, 0.32 * size, -0.22 * size, 0, -0.5 * size);
  return s;
}

/** A five-pointed star, `size` from the middle to a point, in the xy plane. */
export function star(size: number): THREE.Shape {
  return new THREE.Shape(Array.from({ length: 10 }, (_, i) => {
    const [a, r] = [(i / 10) * Math.PI * 2, i % 2 ? size * 0.5 : size];
    return new THREE.Vector2(Math.sin(a) * r, Math.cos(a) * r);
  }));
}

/** A flat surface through `corners` (counter-clockwise seen from its front), as triangles from the first corner. */
export function sheet(color: string, ...faces: ReadonlyArray<readonly Vec3[]>): Part {
  const out: number[] = [];
  for (const f of faces) for (let i = 1; i + 1 < f.length; i++) out.push(...f[0], ...f[i], ...f[i + 1]);
  const g = new THREE.BufferGeometry();
  g.setAttribute('position', new THREE.Float32BufferAttribute(out, 3));
  g.computeVertexNormals();
  return part(g, color);
}

/** The same face on the other side of the middle. */
export const mirrored = (face: readonly Vec3[]): Vec3[] => face.map(([x, y, z]): Vec3 => [-x, y, z]).reverse();

/**
 * The face mask from its middle to its right edge (x, z): around the cheek, outside the hair at the sides (0.17),
 * and back to where the ear begins. Each row of the mask is this line, a little wider or narrower.
 */
export const MASK_LINE = [[0, 0.194], [0.06, 0.188], [0.138, 0.165], [0.181, 0.112], [0.181, 0.045]] as const;

/** One row of the mask between two heights; `k` widens its upper and lower edge, `dip` is how much lower the edge hangs at the ears. */
function maskRow(color: string, top: [y: number, k: number, dip: number], bottom: [y: number, k: number, dip: number], out = 0): Part {
  const faces: Vec3[][] = [];
  const at = (i: number, [y, k, dip]: [number, number, number]): Vec3 => {
    const [x, z] = MASK_LINE[i];
    // Only the front bulges; the edge at the ears stays where it is.
    const f = i < 3 ? k : 1;
    // Raised strips lie flatter at the sides, where one looks along the panel.
    const o = i < 3 ? out : out * 0.3;
    return [x * f + (i > 1 ? o : 0), y - dip * (i / 4), z * f + o];
  };
  for (let i = 0; i + 1 < MASK_LINE.length; i++) {
    const face = [at(i, bottom), at(i + 1, bottom), at(i + 1, top), at(i, top)];
    faces.push(face, mirrored(face));
  }
  return sheet(color, ...faces);
}

/** Bridge and side arms shared by the glasses; the rims reach from x = inner to x = outer. */
function glassesArms(color: string, inner: number, outer: number, y: number, z: number): Part[] {
  const parts = [part(box(inner * 2, 0.009, 0.009), color, [0, y + 0.008, z])];
  for (const side of [-1, 1]) {
    parts.push(
      part(box(0.18 - outer, 0.011, 0.011), color, [side * (outer + 0.18) / 2, y + 0.008, z]),
      part(box(0.01, 0.011, z + 0.04), color, [side * 0.177, y + 0.008, (z - 0.04) / 2]),
    );
  }
  return parts;
}

/** Height of the eyes and distance of an eye from the middle, in the head frame. */
export const EYE_Y = -0.02;
export const EYE_X = 0.076;
/** Just in front of the face (the skin ends at 0.158, the eyes and the mouth lie at 0.16). */
export const FACE_Z = 0.164;

/** Freckles (x, y, radius) on one cheek: below the glasses one character is born with. */
export const FRECKLES: readonly Vec3[] = [[0.062, -0.082, 0.0072], [0.085, -0.077, 0.0082], [0.107, -0.084, 0.0072], [0.074, -0.1, 0.0076], [0.097, -0.101, 0.0068]];
export const FRECKLE_COLOR: Partial<Record<SkinTone, string>> = { dark: '#35160b', tan: '#6e2f17' };

/**
 * Headwear and glasses in the head frame: model units (a person is about 0.8 tall), origin in the middle of
 * the skull, +y up, +z the face. The skull is the same in every character: 0.17 to each side, front and back
 * with its hair, top of the hair at 0.164, chin at -0.164, ears at y -0.045 out to 0.227. Hats that cover the
 * head come down to about 0.05 (scene/hiddenPieces.ts takes away the hair above that). `skin` is the wearer's:
 * freckles are darker than any skin.
 */
export function wearableParts(shape: WearableShape, color: string, accent: string, skin: SkinTone = 'light'): Part[] {
  switch (shape) {
    case 'cap':
      return [
        part(boxy(dome()), color, [0, 0.045, 0.012], [0, 0, 0], [0.19, 0.145, 0.204]),
        part(boxy(tube(1, 1, 1, 12, true)), shade(color, 0.86), [0, 0.056, 0.012], [0, 0, 0], [0.193, 0.024, 0.207]),
        part(new THREE.CylinderGeometry(0.17, 0.17, 0.014, 10, 1, false, -Math.PI / 2, Math.PI), accent, [0, 0.055, 0.185], [0.14, 0, 0], [1, 1, 0.92]),
        part(ball(0.016), accent, [0, 0.19, 0.012]),
        part(new THREE.ExtrudeGeometry(star(0.046), { depth: 0.01, bevelEnabled: false }), lighten(accent, 0.6), [0, 0.112, 0.196], [-0.42, 0, 0]),
      ];
    case 'beanie':
      return [
        part(boxy(ridged(dome(20, 4), 20, 0.955)), color, [0, 0.05, 0.01], [0, 0, 0], [0.192, 0.165, 0.206]),
        part(boxy(ridged(tube(1, 1, 1, 20, true), 20, 0.96)), accent, [0, 0.07, 0.01], [0, 0, 0], [0.206, 0.062, 0.22]),
        part(boxy(new THREE.RingGeometry(0.72, 1, 20).rotateX(-Math.PI / 2)), accent, [0, 0.1, 0.01], [0, 0, 0], [0.206, 1, 0.22]),
        part(ball(0.05, 1), '#fbf7ee', [0, 0.235, 0.01]),
      ];
    case 'headphones':
      return [
        part(new THREE.TorusGeometry(0.2, 0.019, 3, 12, Math.PI), color, [0, -0.03, -0.035], [0, 0, 0], [1.03, 1.1, 1.7]),
        ...[-1, 1].flatMap(side => [
          part(tube(0.066, 0.066, 0.04, 10), color, [side * 0.224, -0.04, -0.035], [0, 0, Math.PI / 2]),
          part(tube(0.056, 0.056, 0.03, 10, true), lighten(color, 0.16), [side * 0.197, -0.04, -0.035], [0, 0, Math.PI / 2]),
          part(tube(0.04, 0.046, 0.012, 8), accent, [side * 0.248, -0.04, -0.035], [0, 0, side * -Math.PI / 2]),
        ]),
      ];
    case 'party-hat': {
      const parts: Part[] = [];
      const steps = 4;
      for (let i = 0; i < steps; i++) {
        const r = (k: number) => 0.092 * (1 - k / steps) + 0.004;
        parts.push(part(tube(r(i + 1), r(i), 0.056, 12, true), i % 2 ? accent : color, [0, 0.028 + i * 0.056, 0]));
      }
      parts.push(part(ball(0.03, 1), '#fbf7ee', [0, 0.235, 0]), part(ring(0.092, 0.009, 12, 3), '#fbf7ee', [0, 0.004, 0]));
      // Worn a little to the side, in front of a bun.
      const tilt = new THREE.Matrix4().compose(new THREE.Vector3(0.045, 0.156, 0.035), new THREE.Quaternion().setFromEuler(new THREE.Euler(0.06, 0, -0.24)), new THREE.Vector3(1, 1, 1));
      return parts.map(p => p.applyMatrix4(tilt));
    }
    case 'bucket-hat':
      return [
        part(boxy(tube(0.84, 1, 1, 14)), color, [0, 0.115, 0.01], [0, 0, 0], [0.196, 0.13, 0.21]),
        part(boxy(tube(1, 1.03, 1, 14, true)), accent, [0, 0.074, 0.01], [0, 0, 0], [0.196, 0.026, 0.21]),
        part(boxy(tube(0.74, 1, 1, 14)), shade(color, 0.92), [0, 0.052, 0.01], [0, 0, 0], [0.265, 0.036, 0.285]),
      ];
    case 'beret':
      return [
        part(boxy(tube(1, 1, 1, 14, true)), accent, [0, 0.083, 0.01], [0, 0, 0], [0.186, 0.07, 0.202]),
        part(boxy(new THREE.SphereGeometry(1, 14, 7)), color, [0.018, 0.125, 0.004], [0.04, 0, -0.08], [0.222, 0.075, 0.232]),
        part(bent([[0.022, 0.19, 0, 0.011], [0.028, 0.213, 0, 0.009], [0.044, 0.23, 0, 0]], 5), accent),
      ];
    case 'flower-crown': {
      const parts = [part(boxy(ring(1, 0.055, 14, 3)), '#6fa35a', [0, 0.092, 0.012], [0, 0, 0], [0.186, 0.24, 0.21])];
      const colors = [color, '#ffffff', accent, color, '#ffffff', accent, color, accent];
      colors.forEach((c, i) => {
        const a = (i / colors.length) * Math.PI * 2;
        const k = 1 / Math.pow(Math.sin(a) ** 4 + Math.cos(a) ** 4, 1 / 4);
        parts.push(...flower(c, [Math.sin(a) * k * 0.192, 0.09 + (i % 2) * 0.014, 0.012 + Math.cos(a) * k * 0.216], a, i % 2 ? 0.05 : 0.062, c === '#ffffff' ? '#ffc93c' : '#ffe9a8'));
      });
      return parts;
    }
    case 'cat-ears':
      return [
        part(boxyArch(new THREE.TorusGeometry(0.178, 0.011, 3, 12, Math.PI)), color, [0, -0.006, -0.005], [0, 0, 0], [1, 1, 1.8]),
        ...[-1, 1].flatMap(side => [
          part(new THREE.ConeGeometry(0.074, 0.125, 4).rotateY(Math.PI / 4), color, [side * 0.108, 0.212, -0.005], [0, 0, side * -0.3], [1, 1, 0.55]),
          part(new THREE.ConeGeometry(0.047, 0.084, 4).rotateY(Math.PI / 4), accent, [side * 0.106, 0.204, 0.013], [0.06, 0, side * -0.3], [1, 1, 0.5]),
        ]),
      ];
    case 'bunny-ears':
      return [
        part(boxyArch(new THREE.TorusGeometry(0.178, 0.011, 3, 12, Math.PI)), color, [0, -0.006, -0.005], [0, 0, 0], [1, 1, 1.8]),
        // One ear stands up, the other one flops over.
        part(new THREE.SphereGeometry(1, 8, 5), color, [-0.075, 0.29, -0.005], [0, 0, 0.14], [0.04, 0.135, 0.022]),
        part(new THREE.SphereGeometry(1, 6, 4), accent, [-0.075, 0.285, 0.008], [0, 0, 0.14], [0.024, 0.1, 0.018]),
        part(tube(0.036, 0.032, 0.12, 8), color, [0.08, 0.232, -0.005], [0, 0, -0.16], [1, 1, 0.55]),
        part(new THREE.SphereGeometry(1, 8, 5), color, [0.132, 0.272, 0.004], [0, 0, -1.95], [0.038, 0.085, 0.024]),
        part(tube(0.02, 0.019, 0.1, 6), accent, [0.08, 0.232, 0.009], [0, 0, -0.16], [1, 1, 0.45]),
      ];
    case 'chef-hat': {
      const parts = [
        part(boxy(tube(0.97, 1, 1, 12)), color, [0, 0.1, 0.01], [0, 0, 0], [0.192, 0.11, 0.207]),
        part(boxy(tube(1, 1, 1, 12, true)), accent, [0, 0.062, 0.01], [0, 0, 0], [0.196, 0.022, 0.211]),
        part(new THREE.SphereGeometry(0.13, 7, 4), color, [0, 0.235, 0.01]),
      ];
      for (let i = 0; i < 5; i++) {
        const a = (i / 5) * Math.PI * 2 + 0.3;
        parts.push(part(new THREE.SphereGeometry(0.098, 6, 4), i % 2 ? shade(color, 0.95) : color, [Math.sin(a) * 0.112, 0.2, 0.01 + Math.cos(a) * 0.118]));
      }
      return parts;
    }
    case 'santa-hat':
      return [
        part(boxy(ring(1, 0.13, 12, 5)), accent, [0, 0.068, 0.01], [0, 0, 0], [0.19, 0.26, 0.206]),
        part(boxy(tube(0.72, 1, 1, 12)), color, [0, 0.13, 0.01], [0, 0, 0], [0.188, 0.11, 0.203]),
        // The tip begins level and well inside the body, so no gap opens between them on any side.
        part(bent([[0, 0.145, 0.01, 0.146], [0.014, 0.225, 0.01, 0.114], [0.06, 0.28, 0.01, 0.08], [0.118, 0.294, 0.01, 0.052], [0.168, 0.264, 0.01, 0.03]], 10, true), color),
        part(new THREE.SphereGeometry(0.048, 6, 5), accent, [0.186, 0.232, 0.01]),
      ];
    case 'pumpkin-hat':
      return [
        part(boxy(ridged(new THREE.SphereGeometry(1, 16, 7), 16, 0.82)), color, [0, 0.17, 0.01], [0, 0, 0], [0.222, 0.158, 0.236]),
        part(tube(0.016, 0.032, 0.085, 6), accent, [0.01, 0.352, 0.01], [0, 0, -0.3]),
        part(new THREE.ConeGeometry(0.05, 0.1, 4), '#6ba84f', [-0.055, 0.33, 0.03], [0.3, 0.5, 1.25], [1, 1, 0.3]),
        part(new THREE.ConeGeometry(0.036, 0.07, 4), '#7fbe5f', [0.058, 0.33, 0.045], [0.5, -0.4, -1.15], [1, 1, 0.3]),
      ];
    case 'crown': {
      const parts = [
        part(boxy(tube(1.04, 1, 1, 14, true)), color, [0, 0.092, 0.01], [0, 0, 0], [0.19, 0.075, 0.204]),
        part(boxy(tube(1.04, 1.04, 1, 14, true)), lighten(color, 0.35), [0, 0.062, 0.01], [0, 0, 0], [0.19, 0.016, 0.204]),
        part(boxy(dome(10, 3)), accent, [0, 0.09, 0.01], [0, 0, 0], [0.182, 0.1, 0.196]),
      ];
      const gems = ['#e8486a', '#4fa3e8', '#54c08a', '#4fa3e8', '#e8486a', '#4fa3e8', '#54c08a', '#4fa3e8'];
      gems.forEach((gem, i) => {
        const a = (i / gems.length) * Math.PI * 2;
        const k = 1 / Math.pow(Math.sin(a) ** 4 + Math.cos(a) ** 4, 1 / 4);
        const [x, z] = [Math.sin(a) * k, Math.cos(a) * k];
        parts.push(
          part(new THREE.ConeGeometry(0.042, 0.085, 4, 1, true).rotateY(Math.PI / 4), color, [x * 0.194, 0.166, 0.01 + z * 0.208], [0, a, 0], [1, 1, 0.45]),
          part(new THREE.OctahedronGeometry(0.014), '#fff3c9', [x * 0.194, 0.212, 0.01 + z * 0.208]),
          part(new THREE.OctahedronGeometry(0.02), gem, [x * 0.194, 0.094, 0.01 + z * 0.208], [0, a, 0], [1, 1, 0.6]),
        );
      });
      return parts;
    }
    case 'glasses-round': {
      const rim = (x: number) => part(new THREE.TorusGeometry(0.047, 0.0075, 4, 12), color, [x, EYE_Y, FACE_Z + 0.012]);
      return [rim(-EYE_X), rim(EYE_X), ...glassesArms(color, 0.03, 0.123, EYE_Y, FACE_Z + 0.012)];
    }
    case 'glasses-square': {
      const rim = (x: number) => part(new THREE.TorusGeometry(0.058, 0.0085, 4, 4).rotateZ(Math.PI / 4), color, [x, EYE_Y, FACE_Z + 0.012], [0, 0, 0], [1.12, 0.92, 1]);
      return [rim(-EYE_X), rim(EYE_X), ...glassesArms(color, 0.03, 0.123, EYE_Y, FACE_Z + 0.012)];
    }
    case 'glasses-heart': {
      const lens = (x: number) => [
        part(new THREE.ExtrudeGeometry(heart(0.118), { depth: 0.012, bevelEnabled: false, curveSegments: 4 }), color, [x, EYE_Y, FACE_Z + 0.004]),
        part(new THREE.ShapeGeometry(heart(0.088), 4), accent, [x, EYE_Y, FACE_Z + 0.018]),
        part(box(0.018, 0.007, 0.002), '#ffffff', [x - 0.02, EYE_Y + 0.02, FACE_Z + 0.019], [0, 0, 0.7]),
      ];
      return [...lens(-0.078), ...lens(0.078), ...glassesArms(color, 0.03, 0.128, EYE_Y, FACE_Z + 0.008)];
    }
    case 'monocle':
      return [
        part(new THREE.TorusGeometry(0.05, 0.0075, 4, 14), color, [EYE_X, EYE_Y, FACE_Z + 0.01]),
        part(ball(0.011), accent, [EYE_X + 0.05, EYE_Y - 0.02, FACE_Z + 0.01]),
        // The chain hangs in a bow from the rim to behind the ear.
        part(bent([[0.126, -0.042, 0.174, 0.0045], [0.142, -0.085, 0.168, 0.0045], [0.166, -0.112, 0.135, 0.0045], [0.182, -0.115, 0.09, 0.0045],
          [0.194, -0.1, 0.045, 0.0045], [0.2, -0.07, 0.01, 0.0045]], 4), color),
      ];
    case 'face-mask': {
      // A soft panel from ear to ear over nose, mouth and the hair at the cheeks, two pleats, a nose wire, and
      // loops that go on to the front of the ears.
      const parts = [
        maskRow(color, [-0.042, 1, 0.012], [-0.092, 1.06, 0.004]),
        maskRow(color, [-0.092, 1.06, 0.004], [-0.146, 0.985, -0.012]),
        maskRow(accent, [-0.04, 1, 0.012], [-0.05, 1.012, 0.011], 0.002),
        maskRow(shade(color, 0.84), [-0.088, 1.055, 0.005], [-0.093, 1.06, 0.004], 0.003),
        maskRow(shade(color, 0.84), [-0.112, 1.032, -0.002], [-0.117, 1.025, -0.003], 0.003),
        part(new THREE.ShapeGeometry(heart(0.034), 3), '#ff8fa8', [0.088, -0.104, 0.1975], [0, 0.29, 0]),
      ];
      for (const side of [-1, 1]) {
        for (const [y, ear] of [[-0.062, -0.034], [-0.126, -0.066]]) {
          parts.push(part(bent([[side * 0.181, y, 0.052, 0.0045], [side * 0.183, ear, 0.01, 0.0045], [side * 0.186, ear, -0.036, 0.0045]], 4), accent));
        }
      }
      return parts;
    }
    case 'cat-muzzle': {
      // A kitten's mouth and nose stuck on: two round cheeks, a chin, a pink nose and three whiskers on each side.
      const parts = [
        part(new THREE.SphereGeometry(1, 7, 4), shade(color, 0.96), [0, -0.112, FACE_Z], [0, 0, 0], [0.03, 0.02, 0.018]),
        part(ball(1), accent, [0, -0.057, FACE_Z + 0.022], [0, 0, 0], [0.018, 0.013, 0.012]),
      ];
      for (const side of [-1, 1]) {
        parts.push(part(new THREE.SphereGeometry(1, 8, 5), color, [side * 0.031, -0.083, FACE_Z], [0, 0, side * 0.2], [0.038, 0.029, 0.026]));
        for (const [i, y] of [-0.07, -0.084, -0.098].entries()) {
          const [from, to]: Vec3[] = [[side * 0.05, y, FACE_Z + 0.016], [side * 0.132, y + (1 - i) * 0.014, FACE_Z + 0.02]];
          const face: Vec3[] = [[from[0], from[1] - 0.0035, from[2]], to, [from[0], from[1] + 0.0035, from[2]]];
          parts.push(sheet('#5b4a45', side > 0 ? face : [...face].reverse()));
        }
      }
      return parts;
    }
    case 'blush':
      return [-1, 1].flatMap(side => [
        part(new THREE.CircleGeometry(0.026, 12), color, [side * 0.106, -0.066, FACE_Z], [0, 0, 0], [1.15, 0.8, 1]),
        part(new THREE.CircleGeometry(0.015, 10), accent, [side * 0.106, -0.066, FACE_Z + 0.0015], [0, 0, 0], [1.2, 0.8, 1]),
      ]);
    case 'freckles':
      return [-1, 1].flatMap(side => FRECKLES.map(([x, y, r]) => part(new THREE.CircleGeometry(r, 7), FRECKLE_COLOR[skin] ?? color, [side * x, y, FACE_Z])));
    default:
      return seasonWearableParts(shape, color, accent);
  }
}

/** A star with five points, thick in the middle and sharp at the rim: 10 triangles on each side. */
export function solidStar(radius: number, thick: number, color: string, at: Vec3, back = true): Part {
  const rim = Array.from({ length: 10 }, (_, i) => {
    const [a, r] = [(i / 10) * Math.PI * 2 + Math.PI / 2, i % 2 ? radius * 0.45 : radius];
    return [Math.cos(a) * r, Math.sin(a) * r, 0];
  });
  const out: number[] = [];
  for (let i = 0; i < 10; i++) {
    const [p, q] = [rim[i], rim[(i + 1) % 10]];
    out.push(0, 0, thick, ...p, ...q);
    if (back) out.push(0, 0, -thick, ...q, ...p);
  }
  const g = new THREE.BufferGeometry();
  g.setAttribute('position', new THREE.Float32BufferAttribute(out, 3));
  g.computeVertexNormals();
  return part(g, color, at);
}

/** The number 100 as flat strokes on a side looking along z (`side` 1 or -1), `height` tall around (0, y). */
function hundred(height: number, y: number, z: number, side: number, color: string): Part {
  const w = height * 0.62;
  const line = height * 0.2;
  const strokes: Array<[number, number, number, number]> = [[-w * 1.35 - line / 2, -height / 2, line, height]];
  for (const x of [-w * 0.75, w * 0.6]) {
    strokes.push([x, -height / 2, line, height], [x + w - line, -height / 2, line, height], [x + line, height / 2 - line, w - line * 2, line], [x + line, -height / 2, w - line * 2, line]);
  }
  const out = strokes.flatMap(([x, bottom, wide, tall]) => {
    const [l, r, t] = [x, x + wide, bottom + tall].map((v, i) => (i < 2 ? v * side : v));
    return [[l, bottom, 0], [r, bottom, 0], [r, t, 0], [l, bottom, 0], [r, t, 0], [l, t, 0]].flat();
  });
  const g = new THREE.BufferGeometry();
  g.setAttribute('position', new THREE.Float32BufferAttribute(out, 3));
  g.computeVertexNormals();
  return part(g, color, [0, y, z * side]);
}

/** Desk ornaments in world units (a desk top is about 0.73 × 0.56), standing on y = 0. */
export function ornamentParts(shape: OrnamentShape, color: string): Part[] {
  switch (shape) {
    case 'cactus':
      return [
        part(new THREE.CylinderGeometry(0.045, 0.035, 0.055, 8), '#c8693f', [0, 0.0275, 0]),
        part(new THREE.CylinderGeometry(0.028, 0.03, 0.1, 7), color, [0, 0.1, 0]),
        part(new THREE.SphereGeometry(0.028, 7, 4), color, [0, 0.15, 0]),
        part(new THREE.CylinderGeometry(0.014, 0.014, 0.05, 6), color, [0.035, 0.11, 0], [0, 0, -0.5]),
        part(new THREE.SphereGeometry(0.018, 6, 4), '#f08fb0', [0, 0.18, 0]),
      ];
    case 'trophy':
      return [
        part(new THREE.BoxGeometry(0.08, 0.025, 0.08), '#4a3b2f', [0, 0.0125, 0]),
        part(new THREE.CylinderGeometry(0.012, 0.018, 0.05, 6), color, [0, 0.05, 0]),
        part(new THREE.CylinderGeometry(0.045, 0.022, 0.06, 8), color, [0, 0.105, 0]),
        part(new THREE.TorusGeometry(0.022, 0.006, 4, 8, Math.PI), color, [-0.046, 0.11, 0], [0, 0, Math.PI / 2]),
        part(new THREE.TorusGeometry(0.022, 0.006, 4, 8, Math.PI), color, [0.046, 0.11, 0], [0, 0, -Math.PI / 2]),
      ];
    case 'cup-100':
      return [
        part(new THREE.BoxGeometry(0.112, 0.014, 0.084), '#2f2622', [0, 0.007, 0]),
        part(new THREE.BoxGeometry(0.098, 0.046, 0.07), '#4a3b2f', [0, 0.037, 0]),
        hundred(0.03, 0.037, 0.0356, 1, lighten(color, 0.35)),
        hundred(0.03, 0.037, 0.0356, -1, lighten(color, 0.35)),
        part(new THREE.CylinderGeometry(0.012, 0.027, 0.03, 8), color, [0, 0.075, 0]),
        part(new THREE.CylinderGeometry(0.052, 0.018, 0.068, 10), color, [0, 0.122, 0]),
        part(new THREE.CylinderGeometry(0.056, 0.056, 0.008, 10), lighten(color, 0.35), [0, 0.158, 0]),
        part(new THREE.TorusGeometry(0.024, 0.006, 4, 6, Math.PI), color, [-0.05, 0.126, 0], [0, 0, Math.PI / 2]),
        part(new THREE.TorusGeometry(0.024, 0.006, 4, 6, Math.PI), color, [0.05, 0.126, 0], [0, 0, -Math.PI / 2]),
        solidStar(0.033, 0.01, '#d8453f', [0, 0.196, 0]),
      ];
    case 'duck':
      return [
        part(new THREE.SphereGeometry(0.045, 8, 5), color, [0, 0.038, 0], [0, 0, 0], [1, 0.8, 1.25]),
        part(new THREE.SphereGeometry(0.03, 8, 5), color, [0, 0.09, 0.03]),
        part(new THREE.ConeGeometry(0.014, 0.03, 6), '#ee8a3c', [0, 0.085, 0.066], [Math.PI / 2, 0, 0]),
        part(new THREE.SphereGeometry(0.006, 4, 3), '#1f2228', [-0.016, 0.1, 0.054]),
        part(new THREE.SphereGeometry(0.006, 4, 3), '#1f2228', [0.016, 0.1, 0.054]),
      ];
    default:
      return seasonOrnamentParts(shape, color);
  }
}

/** Middle of the balloon above the hand that holds its string. */
export const BALLOON_Y = 0.74;

/**
 * Things held in the hand, in world units: the hand closes around the origin, +y up, +z away from the
 * person. The front (a screen, a page, a cup's sleeve) faces the person's own side of -z unless noted.
 */
export function handParts(shape: HandShape, color: string, accent: string): Part[] {
  switch (shape) {
    case 'mug':
      return [
        part(tube(0.046, 0.042, 0.088, 12, true), color, [0, 0.02, 0]),
        part(tube(0.043, 0.043, 0.006, 12), '#6b4428', [0, 0.056, 0]),
        part(ring(0.0445, 0.004, 12, 3), lighten(color, 0.4), [0, 0.064, 0]),
        part(tube(0.042, 0.042, 0.004, 12), shade(color, 0.8), [0, -0.024, 0]),
        part(new THREE.TorusGeometry(0.026, 0.007, 4, 8, Math.PI), color, [0.043, 0.02, 0], [0, 0, -Math.PI / 2]),
        part(new THREE.ShapeGeometry(heart(0.036), 3), accent, [0, 0.022, 0.0455]),
      ];
    case 'thermos':
      return [
        part(tube(0.036, 0.036, 0.13, 12), color, [0, 0.025, 0]),
        part(tube(0.0375, 0.0375, 0.012, 12, true), accent, [0, 0.07, 0]),
        part(tube(0.026, 0.031, 0.034, 12), lighten(color, 0.55), [0, 0.107, 0]),
        part(tube(0.0375, 0.0375, 0.012, 12), shade(color, 0.7), [0, -0.041, 0]),
        part(new THREE.TorusGeometry(0.024, 0.005, 4, 8, Math.PI), accent, [0, 0.124, 0]),
      ];
    case 'bubble-tea': {
      const parts = [
        part(tube(0.044, 0.034, 0.105, 12), color, [0, 0.02, 0]),
        part(tube(0.0365, 0.0335, 0.028, 12, true), shade(color, 0.86), [0, -0.018, 0], [0, 0, 0], [1.02, 1, 1.02]),
        part(tube(0.0475, 0.0475, 0.01, 12), '#fdfaf3', [0, 0.076, 0]),
        part(dome(10, 3), '#fdfaf3', [0, 0.08, 0], [0, 0, 0], [0.042, 0.022, 0.042]),
        part(tube(0.0065, 0.0065, 0.13, 6), accent, [0.008, 0.125, 0], [0, 0, -0.14]),
      ];
      for (let i = 0; i < 8; i++) {
        const a = (i / 8) * Math.PI * 2;
        parts.push(part(new THREE.OctahedronGeometry(0.0085), '#3b2418', [Math.sin(a) * 0.0335, -0.02 + (i % 2) * 0.014, Math.cos(a) * 0.0335]));
      }
      return parts;
    }
    case 'tablet': {
      const parts = [
        part(box(0.15, 0.19, 0.012), color, [0, 0.045, 0]),
        part(box(0.138, 0.176, 0.002), '#23262e', [0, 0.046, -0.0058]),
        part(box(0.128, 0.164, 0.002), '#dff0ff', [0, 0.047, -0.0065]),
        part(box(0.112, 0.05, 0.002), accent, [0, 0.095, -0.0075]),
        part(tube(0.01, 0.01, 0.004, 8), '#20232b', [0.052, 0.12, 0.007], [Math.PI / 2, 0, 0]),
        part(new THREE.ShapeGeometry(heart(0.05), 4), accent, [0, 0.05, 0.0068]),
      ];
      ['#ffb65c', '#7ed29a', '#ff8fa8', '#8fa8ff', '#ffd65c', '#6fd0d8'].forEach((c, i) => {
        parts.push(part(box(0.028, 0.028, 0.002), c, [-0.04 + (i % 3) * 0.04, 0.042 - Math.floor(i / 3) * 0.042, -0.0075]));
      });
      return parts;
    }
    case 'notebook': {
      const parts = [
        part(box(0.13, 0.17, 0.008), color, [0, 0.04, 0.009]),
        part(box(0.122, 0.162, 0.012), '#fdf9ee', [0.002, 0.04, 0]),
        part(box(0.13, 0.17, 0.004), color, [0, 0.04, -0.008]),
        part(box(0.016, 0.171, 0.0235), accent, [0.045, 0.04, 0.0005]),
        part(box(0.05, 0.03, 0.002), '#fffdf6', [-0.02, 0.085, 0.0135]),
        part(tube(0.006, 0.006, 0.15, 6), '#ffb84d', [0.078, 0.045, 0], [0, 0, 0.03]),
        part(new THREE.ConeGeometry(0.006, 0.016, 6), '#3a3027', [0.0755, 0.128, 0], [0, 0, 0.03]),
      ];
      for (let i = 0; i < 5; i++) parts.push(part(ring(0.009, 0.0025, 5, 3), '#8b919c', [-0.064, -0.02 + i * 0.03, 0]));
      return parts;
    }
    case 'book': {
      // Open towards the reader: two halves of cover and pages, a ribbon in the middle.
      const parts: Part[] = [];
      for (const side of [-1, 1]) {
        const turn: Vec3 = [-0.35, side * 0.32, 0];
        parts.push(
          part(box(0.108, 0.15, 0.008), color, [side * 0.054, 0.045, 0.014], turn),
          part(box(0.1, 0.138, 0.014), '#fdf6e3', [side * 0.051, 0.048, 0.004], turn),
          part(box(0.066, 0.006, 0.001), '#b9ad95', [side * 0.05, 0.08, -0.0145], turn),
          part(box(0.072, 0.006, 0.001), '#b9ad95', [side * 0.05, 0.058, -0.007], turn),
          part(box(0.055, 0.006, 0.001), '#b9ad95', [side * 0.05, 0.036, 0.0005], turn),
          part(new THREE.OctahedronGeometry(0.02), accent, [side * 0.056, 0.045, 0.021], turn, [1, 1, 0.25]),
        );
      }
      parts.push(part(box(0.01, 0.16, 0.003), accent, [0, 0.035, 0.0], [-0.35, 0, 0]));
      return parts;
    }
    case 'fan': {
      const parts = [
        part(tube(0.016, 0.019, 0.09, 8), color, [0, -0.005, 0]),
        part(tube(0.02, 0.016, 0.018, 8), shade(color, 0.85), [0, 0.046, 0]),
        part(new THREE.TorusGeometry(0.062, 0.008, 3, 14), color, [0, 0.118, 0]),
        part(tube(0.019, 0.019, 0.03, 8), accent, [0, 0.118, 0], [Math.PI / 2, 0, 0]),
        part(new THREE.OctahedronGeometry(0.006), '#ffffff', [0, 0.02, 0.018]),
      ];
      for (let i = 0; i < 4; i++) {
        const a = (i / 4) * Math.PI * 2 + 0.4;
        parts.push(part(box(0.044, 0.028, 0.004), lighten(accent, 0.45), [Math.cos(a) * 0.036, 0.118 + Math.sin(a) * 0.036, 0], [0.5, 0, a]));
      }
      for (let i = 0; i < 4; i++) {
        const a = (i / 4) * Math.PI;
        parts.push(part(box(0.124, 0.003, 0.003), color, [0, 0.118, 0.012], [0, 0, a]));
      }
      return parts;
    }
    case 'balloon':
      // On a long string: it floats above its owner's head, clear of every face (scene/dress.ts keeps it upright).
      return [
        part(tube(0.0028, 0.0028, 0.62, 4, true), '#8d93a0', [0, 0.28, 0]),
        part(new THREE.SphereGeometry(1, 12, 8), color, [0, BALLOON_Y, 0], [0, 0, 0], [0.12, 0.142, 0.12]),
        part(new THREE.ConeGeometry(0.018, 0.026, 6), shade(color, 0.85), [0, BALLOON_Y - 0.142, 0]),
        part(new THREE.CircleGeometry(0.024, 8), lighten(color, 0.7), [0.054, BALLOON_Y + 0.062, 0.1], [-0.42, 0.5, 0.5], [0.55, 1.1, 1]),
        // The little weight that keeps it down on a desk.
        part(new THREE.OctahedronGeometry(0.02), accent, [0, -0.04, 0]),
      ];
    default:
      return seasonHandParts(shape, color, accent);
  }
}

// ---- The model of the character pack --------------------------------------------------------------

/** Colour of a corner of the sunglasses by its place in the pack's colour map: the lenses are the lowest cells. */
const modelColor = (v: number, color: string, accent: string): string => (v > 0.85 ? accent : color);

/** Where a model sits in the head frame: scale, then shift. The model is made in units of the characters. */
const MODEL_AT: Record<AccessoryModel, { scale: Vec3; at: Vec3 }> = {
  '/models/characters/aid-sunglasses.glb': { scale: [1.07, 1.1, 1.02], at: [0, -0.058, 0.09] },
};

/** One accessory model as a painted part in the head frame; the loaded geometry itself is not changed. */
export function modelPart(model: AccessoryModel, source: THREE.BufferGeometry, color: string, accent: string): Part {
  const g = source.index ? source.toNonIndexed() : source.clone();
  const uv = g.getAttribute('uv');
  const colors = new Float32Array(g.getAttribute('position').count * 3);
  const c = new THREE.Color();
  for (let i = 0; i < uv.count; i++) c.set(modelColor(uv.getY(i), color, accent)).toArray(colors, i * 3);
  for (const name of Object.keys(g.attributes)) if (name !== 'position' && name !== 'normal') g.deleteAttribute(name);
  g.setAttribute('color', new THREE.BufferAttribute(colors, 3));
  const { scale, at } = MODEL_AT[model];
  return g.applyMatrix4(new THREE.Matrix4().compose(new THREE.Vector3(...at), new THREE.Quaternion(), new THREE.Vector3(...scale)));
}
