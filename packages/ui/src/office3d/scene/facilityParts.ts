// What the facilities of logic/facilities.ts look like (block U10): everything is made here from small rounded
// shapes, coloured per vertex, and merges into one batch with one material, so all ten together cost two draw calls
// in the picture (small things cast no shadow) and one in the shadow map. Same roughness and shadow settings as the wings (scene/wingParts.ts):
// no new shader. Each piece is built around its own middle, its front towards +z, and turned into place.
import * as THREE from 'three';
import type { FacilityId, FacilityPlace, FacilityThing } from '../logic/facilities.ts';
import { SEAT_Y } from '../logic/layout.ts';
import { C, DESK_TOP, T, placeMatrix, shape, times, type Part } from './instancing.ts';
import { WING, roundedBox } from './wingParts.ts';

/** Added colours (sRGB): soft, a little candy, next to those of the wings. */
export const FACILITY = {
  mint: '#bfe0cf', mintDark: '#93c4ad', peach: '#f9cdb0', peachDark: '#eea98a', butter: '#fbe3a2', sky: '#bcd9ef', skyDark: '#8db8d8',
  lilac: '#d9cdf0', lilacDark: '#b6a4dc', rose: '#f3b2bd', red: '#e2786f', ink: '#4a4f5c', steel: '#c3c9d1', paper: '#fffdf6', screen: '#7fd3e6',
  carpet: '#e8dcc6', tea: '#c98f5a', water: '#a9d8ee', grass: '#a3cf90', yellow: '#f5c84c',
} as const;

const F = FACILITY;
type V3 = readonly [number, number, number];
type Add = {
  /** A rounded box: size, middle, colour. */
  box: (size: V3, at: V3, color: string, turn?: V3, radius?: number) => void;
  /** A standing cylinder: top and bottom radius, height, middle, colour. */
  can: (top: number, bottom: number, height: number, at: V3, color: string, sides?: number, turn?: V3) => void;
  ball: (radius: number, at: V3, color: string, squash?: V3) => void;
  ring: (radius: number, thick: number, at: V3, color: string, turn?: V3, arc?: number) => void;
  /** The back half of an egg, open towards +z: half axes, middle, colour outside and inside, leaning forward. */
  hood: (half: V3, at: V3, outside: string, inside: string, lean: number) => void;
};

/** Under this size (room units, a person is 0.75 tall) a thing is a few pixels: it casts no shadow of its own. */
const SHADOW_SIZE = 0.13;
/** Rounded edges only show on pieces at least this thick. */
const ROUND_SIZE = 0.065;

function builder(out: Part[], place: THREE.Matrix4): Add {
  const put = (g: THREE.BufferGeometry, at: V3, color: string, size: number, turn?: V3) => {
    const local = turn
      ? new THREE.Matrix4().compose(new THREE.Vector3(...at), new THREE.Quaternion().setFromEuler(new THREE.Euler(...turn)), new THREE.Vector3(1, 1, 1))
      : T(...at);
    out.push(shape(g, times(place, local), color, { rough: 0.9, cast: size >= SHADOW_SIZE, receive: true }));
  };
  // Fewer sides on small round things: nobody can count them from where the camera may stand.
  const sidesFor = (radius: number, wanted: number) => Math.min(wanted, radius < 0.012 ? 4 : radius < 0.03 ? 6 : radius < 0.06 ? 9 : 16);
  return {
    box: (size, at, color, turn, radius = 0.014) => put(
      Math.min(...size) >= ROUND_SIZE ? roundedBox(size[0], size[1], size[2], radius) : new THREE.BoxGeometry(...size), at, color, Math.max(...size), turn),
    can: (top, bottom, height, at, color, sides = 10, turn) => put(
      new THREE.CylinderGeometry(top, bottom, height, sidesFor(Math.max(top, bottom), sides), 1), at, color, Math.max(top * 2, bottom * 2, height), turn),
    ball: (radius, at, color, squash) => {
      const [w, h] = radius < 0.03 ? [5, 3] : radius < 0.105 ? [7, 4] : radius < 0.16 ? [9, 5] : [14, 7];
      put(new THREE.SphereGeometry(radius, w, h).scale(...(squash ?? [1, 1, 1])), at, color, radius * 2);
    },
    ring: (radius, thick, at, color, turn, arc = Math.PI * 2) => put(new THREE.TorusGeometry(radius, thick, 3, 12, arc), at, color, 0, turn),
    hood: (half, at, outside, inside, lean) => {
      const half1 = () => new THREE.SphereGeometry(1, 9, 7, Math.PI, Math.PI);
      put(half1().scale(...half), at, outside, half[1] * 2, [lean, 0, 0]);
      // The lining: mirrored, so its faces look inwards, and its normals with them.
      const lining = half1().scale(-half[0] * 0.94, half[1] * 0.94, half[2] * 0.9);
      const normals = lining.getAttribute('normal');
      for (let i = 0; i < normals.count; i++) normals.setXYZ(i, -normals.getX(i), -normals.getY(i), -normals.getZ(i));
      put(lining, at, inside, 0, [lean, 0, 0]);
      const rim = new THREE.TorusGeometry(0.97, 0.05, 3, 16).scale(half[0], half[1], 0.45);
      put(rim, at, C.wallCap, 0, [lean, 0, 0]);
    },
  };
}

/** A pot with a round bush, or with flowers when `bloom` names their colour. */
function potted(a: Add, x: number, z: number, y: number, size: number, bloom?: string): void {
  a.can(0.085 * size, 0.06 * size, 0.13 * size, [x, y + 0.065 * size, z], WING.pot, 10);
  a.ball(0.12 * size, [x, y + 0.22 * size, z], WING.leaf, [1, 1.05, 1]);
  a.ball(0.085 * size, [x + 0.07 * size, y + 0.31 * size, z - 0.02 * size], WING.leafDark);
  a.ball(0.08 * size, [x - 0.07 * size, y + 0.3 * size, z + 0.02 * size], WING.leaf);
  if (!bloom) return;
  for (const [dx, dy, dz] of [[0.06, 0.27, 0.1], [-0.07, 0.2, 0.1], [0, 0.36, 0.06]]) a.ball(0.025 * size, [x + dx * size, y + dy * size, z + dz * size], bloom);
}

/** A cup standing on something. */
function cup(a: Add, x: number, y: number, z: number, color: string): void {
  a.can(0.021, 0.017, 0.045, [x, y + 0.0225, z], color, 8);
}

/** The beam of the swing: its bench hangs from here and turns about it. */
const SWING_BEAM_Y = 0.95;

type Draw = (a: Add, w: number, d: number) => void;

const DRAW: Readonly<Record<FacilityId, Readonly<Record<string, { turn?: number; draw: Draw }>>>> = {
  'facility.print-corner': {
    // Against the left wall, facing the room (its width runs along z).
    printer: { turn: Math.PI / 2, draw: (a, w, d) => {
      a.box([w, 0.3, d], [0, 0.15, 0], WING.cream);
      a.box([w * 0.44, 0.23, 0.012], [-w * 0.24, 0.155, d / 2], F.sky);
      a.box([w * 0.44, 0.23, 0.012], [w * 0.24, 0.155, d / 2], F.sky);
      a.box([0.06, 0.014, 0.014], [-w * 0.24, 0.235, d / 2 + 0.01], C.wood);
      a.box([0.06, 0.014, 0.014], [w * 0.24, 0.235, d / 2 + 0.01], C.wood);
      a.box([0.42, 0.17, 0.3], [-0.04, 0.385, -0.03], C.wallCap, undefined, 0.03);
      a.box([0.42, 0.05, 0.31], [-0.04, 0.485, -0.03], F.steel, undefined, 0.02);
      a.box([0.32, 0.028, 0.02], [-0.04, 0.37, 0.125], F.ink);
      a.box([0.22, 0.008, 0.17], [-0.04, 0.35, 0.17], F.paper, [0.1, 0, 0], 0.003);
      a.box([0.21, 0.13, 0.008], [-0.04, 0.56, -0.13], F.paper, [-0.35, 0, 0], 0.003);
      a.box([0.09, 0.012, 0.06], [0.1, 0.513, 0.07], F.mintDark, [0.3, 0, 0]);
      a.box([0.16, 0.05, 0.21], [w / 2 - 0.1, 0.325, 0], F.butter, [0, 0.12, 0]);
      a.box([0.15, 0.03, 0.2], [w / 2 - 0.1, 0.365, 0], F.paper, [0, -0.08, 0]);
    } },
    cabinet: { turn: Math.PI / 2, draw: (a, w, d) => {
      a.box([w, 0.56, d], [0, 0.28, 0], F.mint, undefined, 0.02);
      for (let i = 0; i < 3; i++) {
        a.box([w - 0.05, 0.155, 0.014], [0, 0.105 + i * 0.175, d / 2], F.paper);
        a.box([0.08, 0.016, 0.016], [0, 0.135 + i * 0.175, d / 2 + 0.012], F.mintDark);
      }
      potted(a, -0.08, 0, 0.56, 0.7);
      for (const [i, c] of [F.rose, F.sky, F.butter].entries()) a.box([0.03, 0.17 - i * 0.015, 0.17], [0.05 + i * 0.036, 0.645 - i * 0.0075, 0], c);
    } },
  },
  'facility.pet-corner': {
    tree: { turn: Math.PI / 2, draw: (a, w, d) => {
      a.box([w, 0.05, d], [0, 0.025, 0], F.carpet, undefined, 0.02);
      a.can(0.045, 0.045, 0.42, [-w * 0.26, 0.25, -d * 0.18], '#e3c9a0', 9);
      a.can(0.045, 0.045, 0.72, [w * 0.24, 0.4, -d * 0.18], '#e3c9a0', 9);
      for (const y of [0.13, 0.22, 0.31]) a.ring(0.047, 0.008, [-w * 0.26, y, -d * 0.18], C.wood, [Math.PI / 2, 0, 0]);
      for (const y of [0.13, 0.22, 0.55, 0.64]) a.ring(0.047, 0.008, [w * 0.24, y, -d * 0.18], C.wood, [Math.PI / 2, 0, 0]);
      a.box([0.28, 0.035, 0.3], [-w * 0.24, 0.475, -d * 0.08], F.peach, undefined, 0.016);
      // A little house with a round door half way up.
      a.box([0.27, 0.22, 0.27], [w * 0.22, 0.43, -d * 0.02], F.peach, undefined, 0.03);
      a.can(0.075, 0.075, 0.012, [w * 0.22, 0.42, -d * 0.02 + 0.136], WING.soil, 14, [Math.PI / 2, 0, 0]);
      a.can(0.16, 0.14, 0.05, [w * 0.24, 0.785, -d * 0.12], F.peachDark, 14);
      a.can(0.13, 0.13, 0.012, [w * 0.24, 0.812, -d * 0.12], WING.cream, 14);
      a.box([0.006, 0.13, 0.006], [-w * 0.42, 0.39, d * 0.16], F.ink);
      a.ball(0.03, [-w * 0.42, 0.315, d * 0.16], F.red);
    } },
    bed: { turn: Math.PI / 2, draw: (a, w, d) => {
      a.ball(0.22, [0, 0.03, 0], F.skyDark, [w / 0.46, 0.14, d / 0.46]);
      for (let i = 0; i < 9; i++) {
        const t = -Math.PI * 0.16 + (i / 8) * Math.PI * 1.32;
        a.ball(0.075, [Math.cos(t) * (w / 2 - 0.07), 0.085, -Math.sin(t) * (d / 2 - 0.07)], F.sky, [1.15, 0.85, 1.15]);
      }
      a.ball(0.2, [0, 0.05, 0.02], WING.cream, [1, 0.24, 0.82]);
      // A bone to chew on.
      a.can(0.013, 0.013, 0.1, [0.02, 0.112, 0.06], C.wallCap, 6, [0, 0.5, Math.PI / 2]);
      for (const s of [-1, 1]) for (const e of [-1, 1]) a.ball(0.018, [0.02 + s * 0.05, 0.112, 0.06 - s * 0.027 + e * 0.013], C.wallCap);
      // At its head a little sign: a paw and a heart, for whoever comes to look while nobody lies here.
      const z = -d / 2 + 0.05;
      a.box([0.022, 0.3, 0.022], [0, 0.15, z - 0.012], C.wood);
      a.box([0.25, 0.19, 0.022], [0, 0.34, z], C.wood, undefined, 0.01);
      a.box([0.222, 0.162, 0.01], [0, 0.34, z + 0.008], F.paper);
      a.can(0.027, 0.027, 0.008, [-0.045, 0.325, z + 0.015], F.ink, 9, [Math.PI / 2, 0, 0]);
      for (const [x, y] of [[-0.08, 0.358], [-0.045, 0.374], [-0.01, 0.358]]) a.can(0.0118, 0.0118, 0.008, [x, y, z + 0.015], F.ink, 6, [Math.PI / 2, 0, 0]);
      for (const s of [-1, 1]) a.can(0.017, 0.017, 0.008, [0.064 + s * 0.012, 0.352, z + 0.015], F.red, 8, [Math.PI / 2, 0, 0]);
      a.box([0.034, 0.034, 0.008], [0.064, 0.341, z + 0.015], F.red, [0, 0, Math.PI / 4]);
    } },
    bowls: { turn: Math.PI / 2, draw: a => {
      a.box([0.27, 0.008, 0.18], [0, 0.005, 0], F.mint, undefined, 0.003);
      a.can(0.045, 0.058, 0.035, [-0.065, 0.026, 0], F.red, 12);
      a.can(0.038, 0.038, 0.004, [-0.065, 0.045, 0], F.tea, 12);
      a.can(0.045, 0.058, 0.035, [0.065, 0.026, 0], F.skyDark, 12);
      a.can(0.038, 0.038, 0.004, [0.065, 0.045, 0], F.water, 12);
    } },
  },
  'facility.reading-corner': {
    shelf: { draw: (a, w, d) => {
      const H = 0.74;
      a.box([w, H, 0.02], [0, H / 2, -d / 2 + 0.01], '#cfae84', undefined, 0.004);
      for (const x of [-w / 2 + 0.015, -w / 6, w / 6, w / 2 - 0.015]) a.box([0.03, H, d], [x, H / 2, 0], C.wood, undefined, 0.006);
      for (const y of [0.03, 0.38, H - 0.012]) a.box([w, 0.028, d], [0, y, 0], C.wood, undefined, 0.006);
      const spines = [F.red, F.butter, F.skyDark, F.mintDark, F.rose, F.lilacDark, WING.cream, F.peachDark];
      const bay = w / 3 - 0.05;
      for (let shelf = 0; shelf < 2; shelf++) {
        for (let b = 0; b < 3; b++) {
          // Books in small runs of one colour, leaning ends, and a gap for something nice.
          const x0 = -w / 2 + 0.04 + b * (w / 3);
          const count = (shelf + b) % 3 === 0 ? 5 : 8;
          for (let i = 0; i < count; i++) {
            const k = (i * 5 + b * 3 + shelf * 7) % 8;
            const h = 0.2 + (k % 4) * 0.018;
            a.box([bay / 8 - 0.006, h, 0.15], [x0 + (i + 0.5) * (bay / 8), 0.046 + shelf * 0.35 + h / 2, 0.02], spines[k], i === count - 1 && count < 8 ? [0, 0, -0.16] : undefined, 0.004);
          }
          if (count < 8 && shelf === 0) a.ball(0.055, [x0 + bay * 0.84, 0.1, 0.03], F.yellow);
          if (count < 8 && shelf === 1) potted(a, x0 + bay * 0.84, 0.03, 0.394, 0.5, F.rose);
        }
      }
      // A cat bookend and a pile of books on top.
      a.ball(0.045, [-w * 0.36, H + 0.05, 0], F.ink, [1, 1.1, 0.9]);
      a.ball(0.034, [-w * 0.36, H + 0.115, 0.012], F.ink);
      for (const s of [-1, 1]) a.can(0, 0.014, 0.026, [-w * 0.36 + s * 0.02, H + 0.15, 0.012], F.ink, 4);
      for (const [i, c] of [F.skyDark, F.rose, F.butter].entries()) a.box([0.19 - i * 0.014, 0.03, 0.14], [w * 0.3, H + 0.018 + i * 0.03, 0], c, [0, 0.2 - i * 0.3, 0], 0.006);
    } },
    bagA: { draw: (a, w) => beanbag(a, w, F.rose) },
    bagB: { draw: (a, w) => beanbag(a, w, F.lilac) },
  },
  'facility.tea-room': {
    counter: { draw: (a, w, d) => {
      const top = 0.42;
      a.box([w, top - 0.03, d - 0.03], [0, (top - 0.03) / 2, -0.01], F.mint);
      a.box([w + 0.02, 0.03, d], [0, top - 0.015, 0], C.wood);
      for (let i = 0; i < 3; i++) {
        a.box([w / 3 - 0.04, 0.29, 0.014], [(i - 1) * (w / 3), 0.2, d / 2 - 0.02], F.paper);
        a.ball(0.012, [(i - 1) * (w / 3) + (i === 2 ? -1 : 1) * (w / 6 - 0.05), 0.24, d / 2 - 0.008], F.peachDark);
      }
      // Kettle, tea tins, biscuits.
      const k = -w * 0.32;
      a.can(0.05, 0.068, 0.1, [k, top + 0.055, 0], F.red, 12);
      a.ball(0.05, [k, top + 0.105, 0], F.red, [1, 0.45, 1]);
      a.ball(0.013, [k, top + 0.135, 0], C.wood);
      a.can(0.01, 0.016, 0.07, [k + 0.08, top + 0.075, 0], F.red, 6, [0, 0, -0.9]);
      a.ring(0.05, 0.007, [k, top + 0.11, 0], F.ink, undefined, Math.PI);
      for (const [i, c] of [F.butter, F.skyDark, F.peachDark].entries()) {
        a.can(0.034, 0.034, 0.08, [k + 0.2 + i * 0.08, top + 0.04, -0.07], c, 10);
        a.can(0.036, 0.036, 0.014, [k + 0.2 + i * 0.08, top + 0.085, -0.07], WING.cream, 10);
      }
      a.can(0.075, 0.05, 0.012, [k + 0.28, top + 0.008, 0.075], C.wallCap, 14);
      for (const [x, z] of [[-0.025, 0.01], [0.028, -0.012], [0.004, 0.03]]) a.can(0.024, 0.024, 0.012, [k + 0.28 + x, top + 0.02, 0.075 + z], F.tea, 9);
      // The rack with everybody's cup.
      const r = w * 0.27;
      a.box([0.42, 0.025, 0.13], [r, top + 0.15, -d / 2 + 0.08], C.wood, undefined, 0.006);
      for (const s of [-1, 1]) a.box([0.025, 0.3, 0.13], [r + s * 0.2, top + 0.15, -d / 2 + 0.08], C.wood, undefined, 0.006);
      a.box([0.42, 0.025, 0.13], [r, top + 0.3, -d / 2 + 0.08], C.wood, undefined, 0.006);
      const cups = [F.rose, F.skyDark, F.butter, F.lilacDark, F.mintDark, C.wallCap, F.peachDark, F.red];
      cups.forEach((c, i) => cup(a, r - 0.14 + (i % 4) * 0.093, top + (i < 4 ? 0.002 : 0.163), -d / 2 + 0.085, c));
      potted(a, w / 2 - 0.07, 0.09, top, 0.5, F.yellow);
    } },
    dispenser: { draw: (a, w, d) => {
      a.box([w, 0.52, d], [0, 0.26, 0], C.wallCap, undefined, 0.03);
      a.box([w - 0.06, 0.13, 0.012], [0, 0.39, d / 2], F.sky);
      a.box([0.03, 0.03, 0.03], [-0.045, 0.375, d / 2 + 0.018], F.red);
      a.box([0.03, 0.03, 0.03], [0.045, 0.375, d / 2 + 0.018], F.skyDark);
      a.box([w - 0.08, 0.016, 0.05], [0, 0.29, d / 2 + 0.02], F.steel);
      a.can(0.105, 0.105, 0.17, [0, 0.63, 0], F.water, 14);
      a.can(0.045, 0.1, 0.05, [0, 0.535, 0], F.water, 14);
      a.ball(0.105, [0, 0.715, 0], F.water, [1, 0.35, 1]);
    } },
  },
  'facility.nap-pods': {
    podA: { draw: (a, w, d) => napPod(a, w, d, F.sky, F.skyDark) },
    podB: { draw: (a, w, d) => napPod(a, w, d, F.rose, '#e597a5') },
  },
  'facility.music-corner': {
    deck: { draw: (a, w, d) => {
      a.box([w, 0.34, d], [0, 0.21, 0], C.wood, undefined, 0.02);
      for (const x of [-1, 1]) for (const z of [-1, 1]) a.can(0.014, 0.01, 0.05, [x * (w / 2 - 0.05), 0.025, z * (d / 2 - 0.05)], F.ink, 6);
      // Records in the open half, a door on the other.
      a.box([w * 0.46, 0.26, 0.012], [-w * 0.24, 0.21, d / 2 - 0.004], F.ink);
      for (let i = 0; i < 9; i++) a.box([0.013, 0.22, 0.02], [-w * 0.42 + i * 0.027, 0.2, d / 2 + 0.002], [F.rose, F.butter, F.sky, F.mint, F.lilac][i % 5], [0, 0, i > 6 ? 0.12 : 0], 0.003);
      a.box([w * 0.44, 0.26, 0.014], [w * 0.24, 0.21, d / 2], F.peach);
      a.ball(0.013, [w * 0.08, 0.21, d / 2 + 0.014], F.ink);
      a.box([0.4, 0.045, 0.28], [0, 0.405, 0], F.red, undefined, 0.012);
      a.can(0.115, 0.115, 0.01, [-0.05, 0.435, 0], F.ink, 20);
      a.can(0.038, 0.038, 0.006, [-0.05, 0.442, 0], F.yellow, 12);
      a.can(0.02, 0.024, 0.02, [0.13, 0.437, -0.08], F.steel, 10);
      a.box([0.012, 0.01, 0.17], [0.09, 0.452, -0.005], F.steel, [0, -0.45, 0], 0.003);
      a.box([0.4, 0.012, 0.28], [0, 0.545, -0.17], F.sky, [-1.25, 0, 0], 0.005);
      // Two notes standing on it.
      note(a, 0.24, 0.42, 0.05, F.lilacDark);
    } },
    speakerA: { draw: speaker },
    speakerB: { draw: speaker },
  },
  'facility.game-corner': {
    // On the right, its screen towards the sofa on the left.
    tv: { turn: -Math.PI / 2, draw: (a, w, d) => {
      a.box([w, 0.2, d], [0, 0.13, 0], F.lilac, undefined, 0.02);
      for (const x of [-1, 1]) a.box([w * 0.42, 0.13, 0.014], [x * w * 0.24, 0.13, d / 2], WING.cream);
      a.box([0.24, 0.02, 0.14], [0, 0.24, -0.03], F.ink);
      a.box([0.03, 0.08, 0.03], [0, 0.28, -0.05], F.ink);
      a.box([0.84, 0.48, 0.045], [0, 0.55, -0.05], F.ink, undefined, 0.02);
      a.box([0.78, 0.42, 0.01], [0, 0.55, -0.024], F.screen, undefined, 0.004);
      // The game: hills, a cloud, coins and a small hero.
      a.box([0.78, 0.1, 0.006], [0, 0.39, -0.018], F.grass, undefined, 0.003);
      for (const [x, r] of [[-0.24, 0.1], [0.2, 0.13]]) a.can(r, r, 0.006, [x, 0.42, -0.0185], F.mintDark, 14, [Math.PI / 2, 0, 0]);
      for (const [x, y, r] of [[-0.2, 0.68, 0.035], [-0.155, 0.69, 0.045], [-0.11, 0.68, 0.03]]) a.can(r, r, 0.006, [x, y, -0.017], C.wallCap, 10, [Math.PI / 2, 0, 0]);
      for (const x of [0.02, 0.09, 0.16]) a.can(0.018, 0.018, 0.008, [x, 0.61, -0.016], F.yellow, 10, [Math.PI / 2, 0, 0]);
      a.box([0.05, 0.075, 0.01], [-0.05, 0.475, -0.014], F.red, undefined, 0.003);
      a.box([0.042, 0.036, 0.012], [-0.05, 0.525, -0.013], F.peach, undefined, 0.003);
      // The console with its two controllers.
      a.box([0.17, 0.045, 0.12], [0.36, 0.253, 0.06], C.wallCap, undefined, 0.012);
      a.box([0.05, 0.006, 0.012], [0.36, 0.278, 0.11], F.skyDark, undefined, 0.002);
      for (const [x, c] of [[-0.36, F.red], [-0.22, F.skyDark]] as const) {
        a.box([0.09, 0.022, 0.045], [x, 0.243, 0.08], c, undefined, 0.01);
        for (const s of [-1, 1]) a.ball(0.02, [x + s * 0.04, 0.245, 0.095], c);
      }
    } },
    sofa: { turn: Math.PI / 2, draw: (a, w, d) => {
      const seat = SEAT_Y + 0.07;
      a.box([w, seat - 0.05, d], [0, (seat - 0.05) / 2 + 0.02, 0], F.lilacDark, undefined, 0.03);
      for (const s of [-1, 1]) {
        a.box([w / 2 - 0.09, 0.075, d - 0.14], [s * (w / 4 - 0.035), seat - 0.018, 0.05], F.lilac, undefined, 0.03);
        a.box([w / 2 - 0.09, 0.24, 0.12], [s * (w / 4 - 0.035), seat + 0.12, -d / 2 + 0.085], F.lilac, [-0.1, 0, 0], 0.035);
        a.box([0.09, 0.2, d], [s * (w / 2 - 0.045), seat - 0.01, 0], F.lilacDark, undefined, 0.035);
      }
      a.box([0.17, 0.16, 0.06], [w / 2 - 0.17, seat + 0.1, -d / 2 + 0.2], F.butter, [-0.3, -0.3, 0.2], 0.03);
    } },
  },
  'facility.gym-corner': {
    rack: { draw: (a, w, d) => {
      for (const s of [-1, 1]) {
        a.box([0.035, 0.46, 0.035], [s * (w / 2 - 0.02), 0.23, -d / 2 + 0.05], F.ink);
        a.box([0.035, 0.03, d], [s * (w / 2 - 0.02), 0.015, 0], F.ink);
      }
      for (const [y, z, c] of [[0.2, 0.05, F.red], [0.38, -0.05, F.skyDark]] as const) {
        a.box([w, 0.022, 0.13], [0, y, z], F.steel, [0.25, 0, 0]);
        for (let i = 0; i < 3; i++) {
          const x = (i - 1) * (w / 3);
          a.can(0.011, 0.011, 0.1, [x, y + 0.045, z], F.steel, 6, [Math.PI / 2, 0, 0]);
          for (const s of [-1, 1]) a.can(0.036, 0.036, 0.03, [x, y + 0.045, z + s * 0.045], c, 10, [Math.PI / 2, 0, 0]);
        }
      }
      a.ball(0.085, [0, 0.53, -d / 2 + 0.06], F.butter);
    } },
    // Faces the back: whoever runs looks at the windows.
    treadmill: { turn: Math.PI, draw: (a, w, d) => {
      a.box([w, 0.02, d], [0, 0.01, 0], F.steel, undefined, 0.008);
      a.box([w - 0.14, 0.006, d - 0.12], [0, 0.021, -0.03], F.ink, undefined, 0.002);
      for (const s of [-1, 1]) {
        a.box([0.06, 0.03, d - 0.1], [s * (w / 2 - 0.035), 0.03, -0.02], C.wallCap);
        a.box([0.03, 0.52, 0.04], [s * (w / 2 - 0.035), 0.28, d / 2 - 0.09], C.wallCap, [0.12, 0, 0]);
        a.box([0.03, 0.03, 0.28], [s * (w / 2 - 0.035), 0.44, d / 2 - 0.2], F.ink);
      }
      a.box([w - 0.02, 0.13, 0.04], [0, 0.56, d / 2 - 0.05], C.wallCap, [-0.35, 0, 0], 0.018);
      a.box([w - 0.16, 0.08, 0.012], [0, 0.565, d / 2 - 0.075], F.screen, [-0.35, 0, 0], 0.004);
    } },
  },
  'facility.rooftop-garden': {
    flowers: { draw: (a, w, d) => {
      a.box([w, 0.16, d], [0, 0.08, 0], C.wood, undefined, 0.02);
      a.box([w - 0.05, 0.02, d - 0.05], [0, 0.16, 0], WING.soil, undefined, 0.005);
      const blooms = [F.rose, F.yellow, F.lilacDark, C.wallCap, F.red, F.peachDark];
      const n = 13;
      for (let i = 0; i < n; i++) {
        const x = -w / 2 + ((i + 0.5) * w) / n;
        const tall = 0.1 + ((i * 7) % 5) * 0.022;
        a.ball(0.1, [x, 0.2, (i % 2 ? 0.03 : -0.03)], i % 3 ? WING.leaf : WING.leafDark, [1.35, 0.7, 1]);
        for (let k = 0; k < 2; k++) {
          const fx = x + (k ? 0.075 : -0.05);
          const fz = k ? -0.05 : 0.06;
          const y = 0.2 + tall + (k ? 0.04 : 0);
          a.box([0.009, tall, 0.009], [fx, y - tall / 2, fz], WING.leafDark);
          a.can(0.044, 0.02, 0.026, [fx, y, fz], blooms[(i + k * 2) % 6], 6);
          a.ball(0.014, [fx, y + 0.016, fz], F.butter);
        }
      }
      // A small windmill at one end.
      a.box([0.012, 0.42, 0.012], [w / 2 - 0.12, 0.36, 0], C.wallCap);
      for (let k = 0; k < 4; k++) {
        const t = (k * Math.PI) / 2 + 0.4;
        a.box([0.1, 0.045, 0.008], [w / 2 - 0.12 + Math.cos(t) * 0.06, 0.57 + Math.sin(t) * 0.06, 0.014], [F.red, F.yellow, F.skyDark, F.mintDark][k], [0, 0, t], 0.003);
      }
    } },
    swing: { draw: (a, w, d) => {
      // Two A-frames and a striped roof; the bench hangs from it (swingBenchParts).
      for (const s of [-1, 1]) {
        for (const e of [-1, 1]) a.box([0.03, 0.98, 0.03], [s * (w / 2 - 0.03), 0.48, e * 0.13], C.wood, [e * 0.17, 0, 0]);
      }
      a.box([w, 0.03, 0.03], [0, SWING_BEAM_Y, 0], C.wood);
      const stripes = 7;
      for (let i = 0; i < stripes; i++) a.box([w / stripes, 0.018, d * 0.95], [-w / 2 + ((i + 0.5) * w) / stripes, 0.985, 0], i % 2 ? WING.cream : F.peachDark, [0.14, 0, 0], 0.004);
    } },
    // Low, its lid open to the side away from the usual view, so whoever stands behind it is seen.
    grill: { draw: (a, _w, d) => {
      for (const s of [-1, 1]) for (const e of [-1, 1]) a.box([0.024, 0.24, 0.024], [s * 0.15, 0.12, e * (d / 2 - 0.07)], F.ink);
      a.box([0.4, 0.12, d - 0.06], [0, 0.26, 0], F.red, undefined, 0.035);
      a.box([0.36, 0.012, d - 0.1], [0, 0.325, 0], F.ink, undefined, 0.004);
      a.box([0.05, 0.2, d - 0.07], [-0.22, 0.4, 0], F.red, [0, 0, 0.35], 0.022);
      a.box([0.1, 0.018, 0.3], [0.255, 0.3, 0], C.wood);
      // Skewers, a corn cob and a bottle of sauce.
      for (const [x, c] of [[-0.12, F.peachDark], [-0.05, F.yellow], [0.02, F.mintDark]] as const) {
        a.can(0.004, 0.004, 0.26, [x, 0.34, 0], C.wood, 4, [Math.PI / 2, 0, 0]);
        for (const z of [-0.045, 0.045]) a.ball(0.022, [x, 0.345, z], z < 0 ? F.red : c);
      }
      a.can(0.022, 0.018, 0.12, [0.11, 0.345, 0], F.yellow, 8, [Math.PI / 2, 0, 0]);
      a.can(0.018, 0.022, 0.08, [0.26, 0.35, 0.05], F.red, 8);
      a.can(0.006, 0.014, 0.025, [0.26, 0.402, 0.05], F.yellow, 6);
    } },
  },
  'facility.front-desk': {
    // A round sign with a smile and a heart; what the office is called stands on the nameplate beside it.
    sign: { draw: (a, w) => {
      for (const s of [-1, 1]) a.box([0.03, 0.6, 0.03], [s * (w / 2 - 0.05), 0.3, 0], C.wood);
      a.box([w, 0.34, 0.035], [0, 0.7, 0], F.butter, undefined, 0.017);
      a.box([w - 0.06, 0.28, 0.012], [0, 0.7, 0.016], F.paper, undefined, 0.005);
      const face: V3 = [-0.14, 0.7, 0.026];
      a.can(0.095, 0.095, 0.01, face, F.yellow, 18, [Math.PI / 2, 0, 0]);
      for (const s of [-1, 1]) a.can(0.011, 0.011, 0.008, [face[0] + s * 0.032, 0.72, 0.033], F.ink, 8, [Math.PI / 2, 0, 0]);
      a.ring(0.04, 0.006, [face[0], 0.695, 0.032], F.ink, [0, 0, Math.PI], Math.PI);
      for (const s of [-1, 1]) a.can(0.042, 0.042, 0.012, [0.14 + s * 0.03, 0.725, 0.026], F.red, 12, [Math.PI / 2, 0, 0]);
      a.box([0.084, 0.084, 0.012], [0.14, 0.7, 0.026], F.red, [0, 0, Math.PI / 4], 0.004);
      for (const [i, c] of [F.rose, F.skyDark, F.mintDark, F.lilacDark, F.peachDark].entries()) a.can(0, 0.028, 0.05, [-w / 2 + 0.09 + i * ((w - 0.18) / 4), 0.505, 0], c, 3, [Math.PI, 0, 0]);
    } },
    plantA: { draw: a => tallPlant(a, F.rose) },
    plantB: { draw: a => tallPlant(a, F.yellow) },
    top: { draw: a => {
      // Bell, guest book with a pen, sweets and a vase, on the desk that stands there anyway.
      const y = DESK_TOP + 0.06;
      a.can(0.045, 0.05, 0.012, [0.32, y + 0.006, 0.09], F.ink, 14);
      a.ball(0.042, [0.32, y + 0.012, 0.09], WING.gold, [1, 0.85, 1]);
      a.ball(0.008, [0.32, y + 0.05, 0.09], F.ink);
      for (const s of [-1, 1]) a.box([0.1, 0.012, 0.15], [-0.06 + s * 0.05, y + 0.009, 0.08], F.paper, [0, 0, s * 0.06], 0.004);
      a.can(0.005, 0.005, 0.11, [0.06, y + 0.022, 0.09], F.red, 5, [Math.PI / 2, 0, 0.5]);
      a.can(0.06, 0.04, 0.045, [0.18, y + 0.0225, 0.1], F.mintDark, 12);
      for (const [x, z, c] of [[0.16, 0.09, F.red], [0.2, 0.09, F.yellow], [0.18, 0.12, F.skyDark], [0.18, 0.08, F.lilacDark]] as const) a.ball(0.017, [x, y + 0.05, z], c);
    } },
  },
};

function beanbag(a: Add, w: number, color: string): void {
  const top = SEAT_Y + 0.05;
  a.ball(w / 2 + 0.02, [0, top * 0.52, 0], color, [1, 0.44, 0.96]);
  a.ball(w * 0.36, [0, top + 0.07, -w * 0.3], color, [1.1, 0.75, 0.6]);
  a.ball(0.02, [0, top + 0.19, -w * 0.34], WING.cream);
}

/** Shared nap-pod shell and blanket dimensions (in pod-local space) so tests check the exact rendered surfaces. */
export const NAP_POD_SHELL = Object.freeze({
  baseCenter: [0, 0.12, 0.05] as const,
  baseRy: 0.3 * 0.48,
  baseZTrim: 0.04,
  hoodCenter: [0, 0.44, -0.1] as const,
  hoodRy: 0.38,
  hoodLean: 0.12,
  blanketYOffset: 0.122,
  blanketZFromFront: 0.16,
  blanketThick: 0.04,
  blanketDepth: 0.3,
  blanketTilt: 0.12,
});

/** An open egg to lie back in: a round shell behind and above, a soft cushion inside, a small foot. */
function napPod(a: Add, w: number, d: number, light: string, dark: string): void {
  const seat = SEAT_Y + 0.05;
  a.can(0.17, 0.22, 0.05, [0, 0.025, -0.02], C.wallCap, 11);
  a.ball(0.3, NAP_POD_SHELL.baseCenter, C.wallCap, [w / 0.6, NAP_POD_SHELL.baseRy / 0.3, (d - NAP_POD_SHELL.baseZTrim) / 0.6]);
  a.box([w - 0.16, 0.07, d - 0.3], [0, seat - 0.01, 0.05], light, undefined, 0.03);
  a.box([w - 0.18, 0.1, 0.34], [0, seat + 0.1, -0.24], light, [0.95, 0, 0], 0.045);
  a.box([w - 0.28, 0.07, 0.13], [0, seat + 0.26, -0.34], WING.cream, [0.95, 0, 0], 0.033);
  // The hood behind and above, leaning a little over the sleeper.
  a.hood([w / 2 - 0.03, NAP_POD_SHELL.hoodRy, d / 2 - 0.12], NAP_POD_SHELL.hoodCenter, dark, light, NAP_POD_SHELL.hoodLean);
  // A blanket draped over the foot end with room underneath for tucked legs and shoes.
  a.box([w - 0.13, NAP_POD_SHELL.blanketThick, NAP_POD_SHELL.blanketDepth], [0, seat + NAP_POD_SHELL.blanketYOffset, d / 2 - NAP_POD_SHELL.blanketZFromFront], F.butter, [NAP_POD_SHELL.blanketTilt, 0, 0], 0.013);
}

function speaker(a: Add, w: number, d: number): void {
  a.box([w, 0.5, d], [0, 0.27, 0], WING.cream, undefined, 0.03);
  a.box([w - 0.03, 0.46, 0.012], [0, 0.27, d / 2], F.ink, undefined, 0.005);
  for (const [y, r] of [[0.19, 0.082], [0.38, 0.05]]) {
    a.can(r, r, 0.014, [0, y, d / 2 + 0.008], F.steel, 14, [Math.PI / 2, 0, 0]);
    a.can(r * 0.45, r * 0.8, 0.014, [0, y, d / 2 + 0.014], F.peachDark, 12, [Math.PI / 2, 0, 0]);
  }
  for (const s of [-1, 1]) a.box([0.03, 0.02, d - 0.04], [s * (w / 2 - 0.04), 0.01, 0], F.ink);
}

function note(a: Add, x: number, y: number, z: number, color: string): void {
  for (const s of [0, 1]) {
    a.ball(0.018, [x + s * 0.05, y + 0.012, z], color, [1.2, 0.85, 0.7]);
    a.box([0.008, 0.09, 0.008], [x + s * 0.05 + 0.017, y + 0.055, z], color, undefined, 0.003);
  }
  a.box([0.06, 0.016, 0.009], [x + 0.042, y + 0.098, z], color, [0, 0, 0.1], 0.003);
}

function tallPlant(a: Add, bloom: string): void {
  a.can(0.1, 0.075, 0.16, [0, 0.08, 0], C.wallCap, 14);
  a.can(0.102, 0.102, 0.02, [0, 0.13, 0], F.peachDark, 14);
  a.can(0.016, 0.02, 0.26, [0, 0.28, 0], WING.soil, 6);
  a.ball(0.13, [0, 0.46, 0], WING.leaf, [1, 1.05, 1]);
  a.ball(0.1, [0.05, 0.6, 0.01], WING.leafDark);
  a.ball(0.075, [-0.05, 0.62, 0.02], WING.leaf);
  for (const [x, y, z] of [[0.06, 0.47, 0.11], [-0.08, 0.45, 0.09], [0, 0.55, 0.11], [0.09, 0.62, 0.08], [-0.05, 0.66, 0.08]]) a.ball(0.024, [x, y, z], bloom);
}

/** Names of the pieces that are drawn; test/office3d/facilities.test.ts compares them with the plan's. */
export function drawnThings(id: FacilityId): string[] {
  return Object.keys(DRAW[id]);
}

function thingParts(id: FacilityId, thing: FacilityThing): Part[] {
  const spec = DRAW[id][thing.name];
  if (!spec) return [];
  const turn = spec.turn ?? 0;
  const sideways = Math.abs(Math.sin(turn)) > 0.5;
  const [w, d] = [thing.maxX - thing.minX, thing.maxZ - thing.minZ];
  const out: Part[] = [];
  spec.draw(builder(out, placeMatrix((thing.minX + thing.maxX) / 2, 0, (thing.minZ + thing.maxZ) / 2, turn)), sideways ? d : w, sideways ? w : d);
  return out;
}

export function facilityParts(places: readonly FacilityPlace[]): Part[] {
  return places.flatMap(p => p.things.flatMap(t => thingParts(p.id, t)));
}

const swingOf = (places: readonly FacilityPlace[]) => places.find(p => p.id === 'facility.rooftop-garden')?.things.find(t => t.name === 'swing');

/** The middle of the swing's beam in the room; null without the garden. */
export function swingBeam(places: readonly FacilityPlace[]): { x: number; y: number; z: number } | null {
  const thing = swingOf(places);
  return thing ? { x: (thing.minX + thing.maxX) / 2, y: SWING_BEAM_Y, z: (thing.minZ + thing.maxZ) / 2 } : null;
}

/** The part of the swing that moves (scene/Facilities.tsx), the middle of the beam at the origin; nothing without the garden. */
export function swingBenchParts(places: readonly FacilityPlace[]): Part[] {
  const thing = swingOf(places);
  if (!thing) return [];
  const w = thing.maxX - thing.minX;
  const seat = SEAT_Y + 0.07;
  const parts: Part[] = [];
  const a = builder(parts, T(0, -SWING_BEAM_Y, 0));
  for (const s of [-1, 1]) a.can(0.006, 0.006, 0.62, [s * (w / 2 - 0.12), seat + 0.36, 0.02], F.steel, 5);
  a.box([w - 0.2, 0.05, 0.36], [0, seat - 0.02, 0.05], WING.cream, undefined, 0.022);
  a.box([w - 0.2, 0.24, 0.05], [0, seat + 0.14, -0.15], WING.cream, [-0.12, 0, 0], 0.022);
  a.box([0.16, 0.15, 0.05], [-w / 2 + 0.2, seat + 0.09, -0.09], F.rose, [-0.2, 0.3, 0.1], 0.022);
  a.box([0.16, 0.15, 0.05], [w / 2 - 0.2, seat + 0.09, -0.09], F.skyDark, [-0.2, -0.3, -0.1], 0.022);
  return parts;
}
