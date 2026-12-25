// What people wear, hold and keep on the desk for a time of the year (logic/seasonLooks.ts), seen from close by:
// the same kind of parts and the same frames as scene/accessoryShapes.ts, which hands these shapes on to here.
// Their simple versions are in scene/farSeasonShapes.ts.
import * as THREE from 'three';
import type { SeasonHandShape, SeasonOrnamentShape, SeasonWearableShape } from '../logic/seasonLooks.ts';
import {
  EYE_Y, FACE_Z, ball, bent, box, boxy, boxyArch, dome, lighten, part, ridged, ring, shade, sheet, star, tube, type Part, type Vec3,
} from './accessoryShapes.ts';
import { discDrawing, laidOn, shapeDrawing, tileDrawing, type Drawing } from './laidOn.ts';

const CREAM = '#fff6e4';
const INK = '#2b2320';
const egg = (around: number, up: number) => new THREE.SphereGeometry(1, around, up);
const octa = (radius: number) => new THREE.OctahedronGeometry(radius);
/** A flat rectangle facing +z. */
const tile = (width: number, height: number) => new THREE.PlaneGeometry(width, height);
/** A flat disc facing +z. */
const spot = (radius: number, sides: number) => new THREE.CircleGeometry(radius, sides);

/** The straw hat sits a little to the back of the head, high enough to stay above the back of a desk chair. */
export function tippedBack(parts: Part[]): Part[] {
  const tip = new THREE.Matrix4().makeRotationX(-0.2).setPosition(0, 0.042, 0);
  for (const p of parts) p.applyMatrix4(tip);
  return parts;
}

/**
 * The outer edge of the straw hat's brim, before the hat is tipped: wide at the sides and in front, where it turns up
 * so that the eyes look out from under it, and short behind, where the back of the chair is.
 */
export function brimEdge(sides: number): Vec3[] {
  return Array.from({ length: sides }, (_, i) => {
    const a = (i / sides) * Math.PI * 2;
    const [x, z] = [Math.sin(a), Math.cos(a)];
    const k = 1 / Math.pow(x ** 4 + z ** 4, 1 / 4);
    const turnedUp = 0.058 * Math.max(0, z * k) ** 2 + 0.034 * Math.max(0, -z * k) ** 2;
    return [x * k * 0.318, 0.04 + turnedUp, 0.01 + z * k * (z > 0 ? 0.31 : 0.245)];
  });
}

/** The brim from the crown out to its edge: straw, a darker plaited rim, and the underside. */
function strawBrim(color: string): Part[] {
  const edge = brimEdge(14);
  const at = (t: number, dy = 0): Vec3[] => edge.map(([x, y, z], i) => {
    const a = (i / 14) * Math.PI * 2;
    const k = 1 / Math.pow(Math.sin(a) ** 4 + Math.cos(a) ** 4, 1 / 4);
    const [cx, cz] = [Math.sin(a) * k * 0.186, 0.01 + Math.cos(a) * k * 0.2];
    return [cx + (x - cx) * t, 0.068 + (y - 0.068) * t + dy, cz + (z - cz) * t];
  });
  const skin = (tone: string, low: Vec3[], high: Vec3[]) => sheet(tone, ...low.map((p, i) => [p, low[(i + 1) % 14], high[(i + 1) % 14], high[i]]));
  return [skin(shade(color, 0.94), at(0.84), at(0)), skin(shade(color, 0.72), at(1), at(0.84)), skin(shade(color, 0.8), at(0, -0.012), at(1))];
}

export function seasonWearableParts(shape: SeasonWearableShape, color: string, accent: string): Part[] {
  switch (shape) {
    case 'tiger-hat': {
      // The hat of a small child at New Year: round ears, big eyes and the sign 王 on the forehead.
      // A flat side looks to the front: the face is drawn on few faces of the cap.
      const round = (g: THREE.BufferGeometry) => boxy(g.rotateY(Math.PI / 12));
      const cap = part(round(dome(12, 3)), color, [0, 0.05, 0.01], [0, 0, 0], [0.193, 0.158, 0.207]);
      const nose = part(octa(1), CREAM, [0, 0.105, 0.212], [0, 0, 0], [0.04, 0.022, 0.024]);
      /** Drawn on the cap from the front and a little above. */
      const face = (d: Drawing, tone: string, x: number, y: number, layer = 1) => laidOn(cap, d, tone, [x, y + 0.07, 0.35], [-0.42, 0, 0], layer);
      const parts = [
        cap, nose,
        part(round(new THREE.LatheGeometry([[0.94, -0.12], [1.12, 0], [0.94, 0.12]].map(([x, y]) => new THREE.Vector2(x, y)), 12)), CREAM, [0, 0.06, 0.01], [0, 0, 0], [0.188, 0.2, 0.204]),
        part(round(tube(1, 1, 1, 12, true)), accent, [0, 0.088, 0.01], [0, 0, 0], [0.199, 0.014, 0.214]),
        ...[0.178, 0.16, 0.142].map((y, i) => face(tileDrawing(i === 1 ? 0.044 : 0.058, 0.0085), accent, 0, y)),
        face(tileDrawing(0.0085, 0.044), accent, 0, 0.16),
        laidOn(nose, discDrawing(0.011, 4), INK, [0, 0.112, 0.25], [-0.2, 0, 0]),
      ];
      for (const side of [-1, 1]) {
        parts.push(
          part(tube(0.058, 0.058, 0.034, 5), color, [side * 0.128, 0.195, 0.0], [Math.PI / 2, 0, side * 0.2]),
          part(spot(0.038, 6), accent, [side * 0.128, 0.195, 0.0185]),
          face(discDrawing(0.028, 7), '#ffffff', side * 0.082, 0.128),
          face(discDrawing(0.016, 6), INK, side * 0.079, 0.127, 2),
          // Stripes at the sides, a red pompon at each ear.
          ...[0.05, -0.02].map(z => laidOn(cap, tileDrawing(0.018, 0.05, side * 0.42), accent, [side * 0.3, 0.125, z], [0, side * Math.PI / 2, 0])),
          part(octa(0.026), accent, [side * 0.205, 0.028, 0.055]),
        );
      }
      return parts;
    }
    case 'antlers': {
      const parts = [part(boxyArch(new THREE.TorusGeometry(0.178, 0.011, 3, 12, Math.PI)), accent, [0, -0.006, -0.005], [0, 0, 0], [1, 1, 1.8])];
      for (const side of [-1, 1]) {
        parts.push(
          part(bent([[side * 0.075, 0.165, 0, 0.018], [side * 0.105, 0.24, 0, 0.016], [side * 0.16, 0.29, 0, 0.0135], [side * 0.182, 0.36, 0, 0]], 5), color),
          part(bent([[side * 0.1, 0.23, 0, 0.0125], [side * 0.082, 0.285, 0, 0.011], [side * 0.09, 0.33, 0, 0]], 5), color),
          part(bent([[side * 0.15, 0.28, 0, 0.0115], [side * 0.2, 0.285, 0, 0.0095], [side * 0.232, 0.315, 0, 0]], 5), color),
          // Soft ears beside them, and a bell in the middle.
          part(egg(6, 3), lighten(color, 0.2), [side * 0.178, 0.178, 0], [0, 0, side * -1.05], [0.028, 0.056, 0.016]),
          part(spot(1, 6), '#f6b6bd', [side * 0.178, 0.178, 0.0165], [0, 0, side * -1.05], [0.014, 0.034, 1]),
          part(new THREE.ConeGeometry(0.026, 0.048, 4).rotateZ(side * Math.PI / 2), '#3f8f58', [side * 0.026, 0.205, 0.012], [0, 0, side * 0.2], [1, 1, 0.5]),
        );
      }
      parts.push(part(ball(0.022), '#f3c24a', [0, 0.198, 0.022]));
      return parts;
    }
    case 'straw-hat':
      return tippedBack([
        part(boxy(tube(0.86, 1, 1, 14)), color, [0, 0.12, 0.01], [0, 0, 0], [0.194, 0.13, 0.208]),
        part(boxy(new THREE.SphereGeometry(1, 14, 2, 0, Math.PI * 2, 0, Math.PI / 2)), color, [0, 0.182, 0.01], [0, 0, 0], [0.167, 0.034, 0.179]),
        part(boxy(tube(1.02, 1.04, 1, 14, true)), accent, [0, 0.083, 0.01], [0, 0, 0], [0.194, 0.034, 0.208]),
        ...strawBrim(color),
        part(new THREE.ConeGeometry(0.03, 0.055, 4).rotateZ(Math.PI / 2), accent, [0.212, 0.085, 0.045], [0, Math.PI / 2, 0.2], [1, 1, 0.5]),
        part(new THREE.ConeGeometry(0.03, 0.055, 4).rotateZ(-Math.PI / 2), accent, [0.212, 0.085, 0.0], [0, Math.PI / 2, -0.2], [1, 1, 0.5]),
        part(ball(0.014), lighten(accent, 0.3), [0.218, 0.085, 0.022]),
      ]);
    case 'glasses-star': {
      const y = EYE_Y;
      const z = FACE_Z + 0.004;
      const parts = [part(box(0.05, 0.009, 0.009), color, [0, y + 0.012, z + 0.004])];
      for (const side of [-1, 1]) {
        parts.push(
          part(new THREE.ExtrudeGeometry(star(0.074), { depth: 0.012, bevelEnabled: false }), color, [side * 0.079, y - 0.002, z]),
          part(new THREE.ShapeGeometry(star(0.05)), accent, [side * 0.079, y - 0.002, z + 0.0135]),
          part(box(0.016, 0.006, 0.002), '#ffffff', [side * 0.079 - 0.012, y + 0.014, z + 0.0145], [0, 0, 0.7]),
          part(box(0.05, 0.011, 0.011), color, [side * 0.158, y + 0.016, z + 0.002]),
          part(box(0.01, 0.011, z + 0.04), color, [side * 0.177, y + 0.016, (z - 0.04) / 2]),
        );
      }
      return parts;
    }
  }
}

export function seasonOrnamentParts(shape: SeasonOrnamentShape, color: string): Part[] {
  switch (shape) {
    case 'ingot': {
      // A boat of gold on a red cushion, a round knob in the middle.
      const boat = new THREE.SphereGeometry(1, 12, 5, 0, Math.PI * 2, Math.PI * 0.42, Math.PI * 0.44);
      const p = boat.getAttribute('position');
      // The two ends rise.
      for (let i = 0; i < p.count; i++) if (p.getY(i) > -0.3) p.setY(i, p.getY(i) + p.getX(i) ** 2 * 0.75);
      return [
        part(new THREE.CylinderGeometry(0.066, 0.072, 0.018, 10), '#c23a35', [0, 0.009, 0], [0, 0, 0], [1.05, 1, 0.75]),
        part(boat, color, [0, 0.068, 0], [0, 0, 0], [0.075, 0.056, 0.042]),
        part(egg(9, 5), lighten(color, 0.25), [0, 0.07, 0], [0, 0, 0], [0.036, 0.034, 0.032]),
        part(new THREE.OctahedronGeometry(0.008), '#ffffff', [0.013, 0.096, 0.016]),
      ];
    }
    case 'jade-rabbit':
      return [
        part(new THREE.CylinderGeometry(0.056, 0.06, 0.016, 8), '#8fc7a8', [0, 0.008, 0]),
        part(egg(8, 4), color, [0, 0.052, -0.008], [0.25, 0, 0], [0.038, 0.04, 0.046]),
        part(egg(8, 4), color, [0, 0.1, 0.02], [0, 0, 0], [0.032, 0.029, 0.03]),
        part(octa(0.016), color, [0, 0.045, -0.054]),
        ...[-1, 1].flatMap(s => [
          part(egg(6, 3), color, [s * 0.015, 0.152, 0.008], [-0.18, 0, s * -0.16], [0.0115, 0.036, 0.0085]),
          part(spot(1, 6), '#f7b2c0', [s * 0.0153, 0.151, 0.0172], [-0.18, 0, s * -0.16], [0.006, 0.024, 1]),
          part(octa(0.0055), '#c23f4c', [s * 0.0125, 0.105, 0.047]),
          part(egg(5, 3), color, [s * 0.017, 0.032, 0.036], [0, 0, 0], [0.011, 0.011, 0.018]),
        ]),
        // The mooncake it holds.
        part(tube(0.014, 0.014, 0.01, 8), '#d9964a', [0, 0.062, 0.043], [Math.PI / 2 - 0.2, 0, 0]),
      ];
    case 'snowman':
      return [
        part(egg(9, 4), color, [0, 0.042, 0], [0, 0, 0], [0.048, 0.044, 0.048]),
        part(egg(9, 4), color, [0, 0.108, 0], [0, 0, 0], [0.035, 0.034, 0.035]),
        part(tube(0.032, 0.034, 0.012, 9, true), '#d8403f', [0, 0.083, 0]),
        part(box(0.013, 0.032, 0.007), '#d8403f', [0.02, 0.066, 0.041], [-0.2, 0, 0.12]),
        part(new THREE.ConeGeometry(0.0065, 0.03, 5), '#f08a3c', [0, 0.108, 0.045], [Math.PI / 2, 0, 0]),
        ...[-1, 1].flatMap(s => [
          part(octa(0.0052), INK, [s * 0.012, 0.118, 0.032]),
          part(tube(0.0026, 0.0032, 0.05, 4), '#7b5638', [s * 0.06, 0.065, 0], [0, 0, s * -1.05]),
        ]),
        ...[0.05, 0.034].map(y => part(octa(0.0054), INK, [0, y, 0.047])),
        part(tube(0.036, 0.036, 0.006, 8), '#2f4a78', [0, 0.137, 0], [0, 0, -0.08]),
        part(tube(0.022, 0.024, 0.032, 9), '#2f4a78', [0.002, 0.155, 0], [0, 0, -0.08]),
      ];
    case 'goldfish-bowl':
      return [
        // The bowl is open in front of the fish: glass is drawn as a rim, a back and the water it holds.
        part(new THREE.SphereGeometry(1, 10, 4, Math.PI * 1.02, Math.PI * 0.96, Math.PI * 0.26, Math.PI * 0.5).scale(-1, 1, 1), lighten(color, 0.3), [0, 0.06, 0], [0, 0, 0], [0.062, 0.06, 0.062]),
        part(tube(0.048, 0.042, 0.012, 10), '#e8c98f', [0, 0.012, 0]),
        part(ring(0.0445, 0.005, 10, 3), color, [0, 0.105, 0]),
        part(tube(0.05, 0.056, 0.012, 10, true), color, [0, 0.005, 0]),
        part(new THREE.CircleGeometry(0.052, 12).rotateX(-Math.PI / 2), '#cfeef5', [0, 0.083, -0.004]),
        // The fish: round body, tail like a veil, two eyes.
        part(egg(7, 4), '#f4742f', [0.006, 0.052, 0.012], [0, 0, 0], [0.024, 0.0175, 0.015]),
        part(new THREE.ConeGeometry(0.019, 0.03, 4, 1, true), '#ffa25e', [-0.028, 0.054, 0.012], [0, 0, -Math.PI / 2], [1, 1, 0.35]),
        part(new THREE.ConeGeometry(0.009, 0.016, 4, 1, true), '#ffa25e', [0.004, 0.073, 0.012], [0, 0, 0.3], [1, 1, 0.4]),
        ...[-1, 1].map(s => part(octa(0.004), INK, [0.02, 0.056, 0.012 + s * 0.012])),
        part(new THREE.ConeGeometry(0.01, 0.046, 4, 1, true), '#58ad68', [-0.026, 0.038, -0.02], [0, 0, 0.18]),
        part(new THREE.ConeGeometry(0.008, 0.034, 4, 1, true), '#7cc47a', [-0.036, 0.032, -0.012], [0, 0, 0.35]),
      ];
    case 'ghost': {
      const skirt = ridged(new THREE.SphereGeometry(1, 12, 6, 0, Math.PI * 2, 0, Math.PI * 0.62), 12, 1);
      const p = skirt.getAttribute('position');
      // The hem swings in and out.
      for (let i = 0; i < p.count; i++) {
        if (p.getY(i) > 0.1) continue;
        const step = Math.round((Math.atan2(p.getX(i), p.getZ(i)) / (Math.PI * 2)) * 12);
        const out = 1.08 + (0.1 - p.getY(i)) * (Math.abs(step) % 2 ? 0.16 : 0.42);
        p.setXYZ(i, p.getX(i) * out, p.getY(i) * 2.2, p.getZ(i) * out);
      }
      return [
        part(skirt, color, [0, 0.092, 0], [0, 0, 0], [0.047, 0.066, 0.042]),
        ...[-1, 1].flatMap(s => [
          part(egg(5, 3), INK, [s * 0.016, 0.112, 0.038], [0, s * 0.3, 0], [0.0065, 0.0105, 0.005]),
          part(spot(0.007, 7), '#ff9db0', [s * 0.028, 0.097, 0.0385], [0, s * 0.65, 0], [1.2, 0.8, 1]),
          part(egg(5, 3), color, [s * 0.052, 0.085, 0.012], [0, 0, s * 0.7], [0.021, 0.0125, 0.013]),
        ]),
        part(octa(1), INK, [0, 0.092, 0.0435], [0, 0, 0], [0.0065, 0.0085, 0.004]),
        // A tiny pumpkin beside it.
        part(ridged(egg(8, 4), 8, 0.85), '#ef8a30', [0.05, 0.017, 0.035], [0, 0, 0], [0.021, 0.017, 0.021]),
        part(tube(0.003, 0.004, 0.012, 4, true), '#5f7d3c', [0.05, 0.038, 0.035]),
      ];
    }
  }
}

/** A stick from below the hand up to `top`. */
const stick = (color: string, top: number, bottom = -0.06): Part => part(tube(0.0045, 0.0045, top - bottom, 5), color, [0, (top + bottom) / 2, 0]);

export function seasonHandParts(shape: SeasonHandShape, color: string, accent: string): Part[] {
  switch (shape) {
    case 'red-envelope': {
      const parts = [
        part(box(0.108, 0.172, 0.01), color, [0, 0.05, 0]),
        part(box(0.109, 0.004, 0.0112), accent, [0, 0.092, 0]),
      ];
      for (const s of [1, -1]) {
        const turn: Vec3 = [0, s > 0 ? 0 : Math.PI, 0];
        parts.push(
          // The flap, and a golden seal with a flower on it.
          part(new THREE.CircleGeometry(0.054, 8, Math.PI, Math.PI), shade(color, 0.86), [0, 0.135, s * 0.0054], turn, [1, 0.8, 1]),
          part(spot(0.027, 12), accent, [0, 0.086, s * 0.0062], turn),
          part(new THREE.ShapeGeometry(star(0.016)), color, [0, 0.086, s * 0.0068], turn),
          ...[-1, 1].map(x => part(box(0.012, 0.012, 0.0014), accent, [x * 0.036, -0.018, s * 0.0052], [0, 0, Math.PI / 4])),
          part(box(0.05, 0.005, 0.0014), accent, [0, 0.01, s * 0.0052]),
          part(box(0.034, 0.005, 0.0014), accent, [0, -0.003, s * 0.0052]),
        );
      }
      return parts;
    }
    case 'candied-haws': {
      const parts = [stick(accent, 0.215)];
      for (let i = 0; i < 5; i++) {
        const y = 0.03 + i * 0.041;
        parts.push(
          part(egg(8, 4), i % 2 ? shade(color, 0.92) : color, [0, y, 0], [0, i, 0], [0.0245, 0.0225, 0.0245]),
          part(tile(0.008, 0.006), '#ffe9e2', [0.0105, y + 0.012, 0.0195], [-0.5, 0.4, 0.5]),
        );
      }
      // The sheet of sugar on top.
      parts.push(part(egg(6, 3), '#f6b36a', [0, 0.214, 0], [0, 0, 0], [0.018, 0.009, 0.018]));
      return parts;
    }
    case 'mooncake': {
      const parts = [
        part(ridged(new THREE.CylinderGeometry(1, 1, 1, 24), 24, 0.9), color, [0, 0.05, 0], [Math.PI / 2, 0, 0], [0.072, 0.036, 0.072]),
        part(ring(0.052, 0.004, 12, 3), accent, [0, 0.05, 0.018], [Math.PI / 2, 0, 0]),
      ];
      // Four petals and a heart pressed into the top.
      for (let k = 0; k < 4; k++) {
        const a = (k / 4) * Math.PI * 2 + Math.PI / 4;
        parts.push(part(egg(6, 3), accent, [Math.cos(a) * 0.024, 0.05 + Math.sin(a) * 0.024, 0.018], [0, 0, a], [0.019, 0.012, 0.004]));
      }
      parts.push(part(ball(0.009), '#f9dd8f', [0, 0.05, 0.019]), part(spot(0.056, 12), shade(color, 0.82), [0, 0.05, -0.0184], [0, Math.PI, 0]));
      return parts;
    }
    case 'candy-cane': {
      // A bent stick in rings of white and red.
      const path: Array<[number, number, number]> = [];
      for (let i = 0; i <= 8; i++) path.push([0, -0.06 + i * 0.021, 0]);
      for (let i = 1; i <= 7; i++) {
        const a = (i / 7) * Math.PI * 1.08;
        path.push([0.036 - Math.cos(a) * 0.036, 0.108 + Math.sin(a) * 0.042, 0]);
      }
      const r = 0.0145;
      return path.slice(0, -1).map((p, i) => {
        const [q, last] = [path[i + 1], i === path.length - 2];
        return part(bent([[p[0], p[1], 0, r], [q[0], q[1], 0, r], ...(last ? [[q[0] + 0.0005, q[1] - 0.007, 0, 0] as const] : [])], 7, i === 0), i % 2 ? accent : color);
      });
    }
    case 'popsicle':
      return [
        part(dome(10, 3).rotateX(Math.PI), accent, [0, 0.0625, 0], [0, 0, 0], [0.0375, 0.0375, 0.021]),
        part(box(0.016, 0.085, 0.007), '#e3bd8a', [0, -0.022, 0]),
        part(new THREE.CapsuleGeometry(0.034, 0.066, 2, 10), color, [0, 0.095, 0], [0, 0, 0], [1, 1, 0.55]),
        // The creamy lower half and two grooves.
        part(tube(0.0355, 0.0375, 0.03, 10, true), accent, [0, 0.077, 0], [0, 0, 0], [1, 1, 0.56]),
        ...[-1, 1].flatMap(x => [1, -1].map(s => part(tile(0.006, 0.05), shade(color, 0.84), [x * 0.011, 0.112, s * 0.0192], [0, s > 0 ? 0 : Math.PI, 0]))),
      ];
    case 'watermelon': {
      const slice = (r: number, thick: number, tone: string) => part(new THREE.CylinderGeometry(r, r, thick, 12, 1, false, Math.PI * 1.5, Math.PI).rotateX(Math.PI / 2), tone, [0, 0.098, 0]);
      const parts = [slice(0.112, 0.024, accent), slice(0.102, 0.0252, '#eef6d8'), slice(0.095, 0.0264, color), part(box(0.189, 0.003, 0.0264), color, [0, 0.0995, 0])];
      for (const s of [1, -1]) for (const [x, y] of [[-0.055, 0.072], [-0.02, 0.078], [0.02, 0.078], [0.055, 0.072], [-0.036, 0.044], [0, 0.046], [0.036, 0.044]] as const) {
        parts.push(part(new THREE.OctahedronGeometry(0.0055), INK, [x, y, s * 0.0135], [0, 0, 0], [0.8, 1.35, 0.4]));
      }
      return parts;
    }
    case 'dango': {
      const parts = [stick('#d9b27c', 0.155, -0.065)];
      for (const [i, tone] of [accent, '#fffaf1', color].entries()) {
        parts.push(part(egg(9, 5), tone, [0, 0.04 + i * 0.05, 0], [0, 0, 0], [0.029, 0.027, 0.029]), part(tile(0.009, 0.007), '#ffffff', [0.0115, 0.054 + i * 0.05, 0.0235], [-0.5, 0.4, 0.5]));
      }
      return parts;
    }
    case 'pumpkin-bucket': {
      const bucket = part(ridged(new THREE.SphereGeometry(1, 14, 5, 0, Math.PI * 2, Math.PI * 0.2, Math.PI * 0.7), 14, 0.9), color, [0, -0.005, 0], [0, 0, 0], [0.068, 0.062, 0.066]);
      const face = (points: Array<readonly [number, number]>, x: number, y: number) =>
        laidOn(bucket, shapeDrawing(points), accent, [x, y, 0.1]);
      const parts = [
        bucket,
        part(new THREE.CircleGeometry(0.04, 10).rotateX(-Math.PI / 2), shade(color, 0.55), [0, 0.034, 0]),
        part(new THREE.TorusGeometry(0.044, 0.004, 3, 9, Math.PI), accent, [0, 0.042, 0], [0, 0, 0], [1, 1.2, 1]),
        // Sweets that look over the edge.
        part(ball(0.0145), '#f27d9b', [-0.017, 0.043, 0.01]), part(ball(0.0135), '#7ecbe8', [0.015, 0.043, 0.014]), part(ball(0.0135), '#a8d977', [0.004, 0.044, -0.015]),
        ...[-1, 1].map(s => face([[-0.012, -0.008], [0.012, -0.008], [0, 0.013]], s * 0.023, 0.01)),
        face([[-0.026, 0.004], [-0.012, -0.003], [-0.004, 0.0], [0.004, -0.003], [0.012, 0.0], [0.026, 0.004], [0.014, -0.014], [-0.014, -0.014]], 0, -0.011),
      ];
      return parts;
    }
  }
}
