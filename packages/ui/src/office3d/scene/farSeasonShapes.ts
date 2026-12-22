// The simple versions of scene/seasonShapes.ts for the usual view of the room, within FAR_LIMIT (scene/farShapes.ts):
// the same outline, place and colours with a handful of triangles.
import * as THREE from 'three';
import type { SeasonHandShape, SeasonOrnamentShape, SeasonWearableShape } from '../logic/seasonLooks.ts';
import { EYE_Y, FACE_Z, boxy, dome, lighten, part, shade, sheet, tube, type Part, type Vec3 } from './accessoryShapes.ts';
import { pushedBack } from './seasonShapes.ts';
import { around, band, both, card, cone, diamond, disc, lid, loft, octa, pair } from './farShapes.ts';

const CREAM = '#fff6e4';
const INK = '#2b2320';

export function farSeasonWearableParts(shape: SeasonWearableShape, color: string, accent: string): Part[] {
  switch (shape) {
    case 'tiger-hat':
      return [
        part(boxy(dome(8, 2)), color, [0, 0.05, 0.01], [0, 0, 0], [0.194, 0.16, 0.208]),
        loft(CREAM, [around(0.034, 0.206, 0.224), around(0.085, 0.2, 0.216)]),
        // Two ears and two eyes.
        ...[-1, 1].flatMap(s => [
          part(diamond(0.064), color, [s * 0.132, 0.195, 0.018], [0, 0, s * 0.2]),
          part(diamond(0.027), INK, [s * 0.08, 0.126, 0.215], [-0.4, s * 0.2, 0]),
        ]),
      ];
    case 'antlers':
      return [
        band(accent, 0.022, -0.005, 0.02),
        ...[-1, 1].flatMap(s => {
          const at = (x: number, y: number): Vec3 => [s * x, y, 0.004];
          const beam = [[0.06, 0.165], [0.096, 0.165], [0.172, 0.28], [0.184, 0.36], [0.146, 0.3]] as const;
          const tines = [[[0.1, 0.23], [0.12, 0.25], [0.09, 0.335]], [[0.152, 0.272], [0.158, 0.296], [0.232, 0.318]]] as const;
          return [both(color, beam.map(([x, y]) => at(x, y))), ...tines.map(t => both(color, t.map(([x, y]) => at(x, y))))];
        }),
        part(cone(0.06, 0.05, 4).rotateX(Math.PI / 2), '#3f8f58', [0, 0.2, 0.015], [0, 0, 0], [1, 0.5, 1]),
        ...[-1, 1].map(s => sheet(lighten(color, 0.2), s > 0 ? [[0.13, 0.17, 0.012], [0.224, 0.18, 0.012], [0.175, 0.216, 0.012]] : [[-0.13, 0.17, 0.012], [-0.175, 0.216, 0.012], [-0.224, 0.18, 0.012]])),
      ];
    case 'straw-hat':
      return pushedBack([
        sheet(color, around(0.212, 0.15, 0.162)),
        loft(color, [around(0.095, 0.194, 0.208), around(0.212, 0.15, 0.162)]),
        // The ribbon is the lowest part of the crown, the brim goes out from it.
        loft(accent, [around(0.064, 0.202, 0.216), around(0.1, 0.198, 0.212)]),
        loft(shade(color, 0.94), [around(0.04, 0.317, 0.329), [[0, 0.082, 0.01]]]),
      ]);
    case 'glasses-star': {
      const [y, z] = [EYE_Y, FACE_Z + 0.012];
      return [
        // Five points around a dark lens.
        ...[-1, 1].map(s => part(new THREE.ShapeGeometry(starFew()), color, [s * 0.079, y - 0.002, z])),
        ...[-1, 1].map(s => part(diamond(0.034), accent, [s * 0.079, y - 0.002, z + 0.003])),
        pair(color, [[0.13, y + 0.012, z], [0.184, y + 0.014, 0], [0.13, y + 0.028, z]]),
      ];
    }
  }
}

/** A star in 4 triangles: five points with one notch at the bottom; between the others the outline runs straight. */
function starFew(): THREE.Shape {
  const r = 0.074;
  const at = (i: number, k = 1) => new THREE.Vector2(Math.sin((i / 5) * Math.PI * 2) * r * k, Math.cos((i / 5) * Math.PI * 2) * r * k);
  return new THREE.Shape([at(0), at(1), at(2), at(2.5, 0.45), at(3), at(4)]);
}

export function farSeasonOrnamentParts(shape: SeasonOrnamentShape, color: string): Part[] {
  switch (shape) {
    case 'ingot':
      return [
        both(color, [[-0.074, 0.105, 0], [-0.036, 0.024, 0], [0.036, 0.024, 0], [0.074, 0.105, 0]]),
        part(octa(0.042), lighten(color, 0.15), [0, 0.066, 0], [0, 0, 0], [1.1, 0.95, 0.95]),
        part(lid(0.07, 4), '#c23a35', [0, 0.018, 0], [0, 0, 0], [1.05, 1, 0.8]),
      ];
    case 'jade-rabbit':
      return [
        part(lid(0.06, 4), '#8fc7a8', [0, 0.016, 0]),
        part(cone(0.052, 0.12, 4), color, [0, 0.075, -0.004]),
        part(octa(0.036), color, [0, 0.103, 0.018], [0, Math.PI / 4, 0]),
        sheet(color, [[-0.004, 0.12, 0.014], [-0.022, 0.188, 0.002], [-0.028, 0.12, 0.014]], [[0.004, 0.12, 0.014], [0.028, 0.12, 0.014], [0.022, 0.188, 0.002]]),
      ];
    case 'snowman':
      return [
        part(tube(0.034, 0.056, 0.14, 4, true), color, [0, 0.07, 0]),
        // Scarf and hat are wide enough to be seen past the snow.
        part(cone(0.052, 0.03, 4), '#d8403f', [0, 0.092, 0]),
        part(cone(0.046, 0.055, 4), '#2f4a78', [0, 0.147, 0]),
      ];
    case 'goldfish-bowl':
      return [
        part(tube(0.05, 0.06, 0.1, 4, true), lighten(color, 0.3), [0, 0.054, 0], [0, Math.PI / 4, 0]),
        part(lid(0.055, 4), color, [0, 0.104, 0], [0, Math.PI / 4, 0]),
        part(diamond(0.021), '#f4742f', [0.004, 0.056, 0.0485], [-0.08, 0, 0], [1.3, 0.9, 1]),
        sheet('#ffa25e', [[-0.018, 0.056, 0.0485], [-0.042, 0.072, 0.047], [-0.042, 0.04, 0.05]]),
      ];
    case 'ghost':
      return [
        part(tube(0.034, 0.056, 0.105, 4, true), color, [0, 0.055, 0], [0, Math.PI / 4, 0]),
        part(cone(0.034, 0.045, 4), color, [0, 0.13, 0], [0, Math.PI / 4, 0]),
        ...[-1, 1].map(s => sheet(INK, [[s * 0.013 - 0.006, 0.096, 0.03], [s * 0.013 + 0.006, 0.096, 0.03], [s * 0.013, 0.114, 0.028]])),
      ];
  }
}

/** A stick seen from the front and from behind. */
const stick = (color: string, bottom: number, top: number): Part => both(color, [[-0.006, bottom, 0], [0.006, bottom, 0], [0.006, top, 0], [-0.006, top, 0]]);
/** The same flat piece in front and behind. */
const twice = (draw: () => THREE.BufferGeometry, tone: string, x: number, y: number, z: number): Part[] =>
  [1, -1].map(s => part(draw(), tone, [x, y, s * z], [0, s > 0 ? 0 : Math.PI, 0]));

export function farSeasonHandParts(shape: SeasonHandShape, color: string, accent: string): Part[] {
  switch (shape) {
    case 'red-envelope':
      return [part(new THREE.BoxGeometry(0.108, 0.172, 0.01), color, [0, 0.05, 0]), ...twice(() => disc(0.027, 6), accent, 0, 0.086, 0.0062)];
    case 'candied-haws':
      return [
        stick(accent, -0.06, 0.04),
        // One long bead with notches reads as five.
        ...[0.05, 0.125, 0.195].map((y, i) => part(cone(0.03, i === 2 ? 0.06 : 0.075, 5), i % 2 ? shade(color, 0.92) : color, [0, y, 0])),
      ];
    case 'mooncake':
      return [
        part(tube(0.072, 0.072, 0.036, 6, true), color, [0, 0.05, 0], [Math.PI / 2, 0, 0]),
        ...twice(() => disc(0.072, 6, Math.PI / 2), color, 0, 0.05, 0.018),
        part(diamond(0.034), accent, [0, 0.05, 0.02]),
      ];
    case 'candy-cane': {
      const out: Part[] = [];
      const p: Array<readonly [number, number]> = [[0, -0.06], [0, 0.02], [0, 0.105], [0.036, 0.152], [0.076, 0.098]];
      for (let i = 0; i + 1 < p.length; i++) {
        const [a, b] = [p[i], p[i + 1]];
        const l = Math.hypot(b[0] - a[0], b[1] - a[1]);
        const [nx, ny] = [((b[1] - a[1]) / l) * 0.015, (-(b[0] - a[0]) / l) * 0.015];
        out.push(both(i % 2 ? accent : color, [[a[0] + nx, a[1] + ny, 0], [b[0] + nx, b[1] + ny, 0], [b[0] - nx, b[1] - ny, 0], [a[0] - nx, a[1] - ny, 0]]));
      }
      return out;
    }
    case 'popsicle':
      return [
        stick('#e3bd8a', -0.064, 0.03),
        part(tube(0.036, 0.036, 0.04, 5, true), accent, [0, 0.05, 0], [0, 0, 0], [1, 1, 0.55]),
        part(cone(0.044, 0.105, 5), color, [0, 0.114, 0], [0, 0, 0], [1, 1, 0.55]),
      ];
    case 'watermelon': {
      const half = (r: number, y: number) => () => new THREE.CircleGeometry(r, 4, Math.PI, Math.PI).translate(0, y, 0);
      return [...twice(half(0.114, 0), accent, 0, 0.099, 0.012), ...twice(half(0.096, 0), color, 0, 0.0995, 0.0135), part(card(0.224, 0.024).rotateX(-Math.PI / 2), color, [0, 0.099, 0])];
    }
    case 'dango':
      return [
        stick('#d9b27c', -0.065, 0.02),
        ...[accent, '#fffaf1', color].map((tone, i) => part(cone(0.036, i === 2 ? 0.05 : 0.055, 5), tone, [0, 0.042 + i * 0.05, 0])),
      ];
    case 'pumpkin-bucket':
      return [
        part(tube(0.064, 0.05, 0.092, 5, true), color, [0, -0.008, 0], [0, Math.PI / 5, 0], [1.05, 1, 1.05]),
        part(lid(0.06, 5), shade(color, 0.7), [0, 0.036, 0], [0, Math.PI, 0]),
        both(accent, [[-0.046, 0.036, 0], [-0.03, 0.094, 0], [-0.02, 0.086, 0]]),
        both(accent, [[0.046, 0.036, 0], [0.02, 0.086, 0], [0.03, 0.094, 0]]),
        both(accent, [[-0.03, 0.094, 0], [-0.02, 0.086, 0], [0.02, 0.086, 0], [0.03, 0.094, 0]]),
        sheet(accent, [[-0.026, -0.004, 0.062], [0, -0.026, 0.058], [0.026, -0.004, 0.062]]),
      ];
  }
}
