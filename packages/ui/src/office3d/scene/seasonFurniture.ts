// Furniture of a time of the year (block SW-E), drawn by code like scene/madeFurniture.ts, which hands these pieces on
// to here: fronts face +z, everything stands on y = 0 around x = z = 0, sizes in room units (a cell is 0.4, a person
// 0.8 tall). They have a triangle budget of their own: test/office3d/seasonFurniture.test.ts.
import * as THREE from 'three';
import { SEASON_MODELS, type SeasonModel } from '../logic/furniture.ts';
import { bent, lighten, part, ridged, shade, solidStar, star, type Part, type Vec3 } from './accessoryShapes.ts';
import { roundedBox } from './wingParts.ts';

const WOOD = '#8a5f3f';
const RED = '#d2352f';
const GOLD = '#efbd45';
const INK = '#2b2320';

const box = (w: number, h: number, d: number, color: string, at: Vec3, rotation: Vec3 = [0, 0, 0]): Part => part(new THREE.BoxGeometry(w, h, d), color, at, rotation);
const soft = (w: number, h: number, d: number, r: number, color: string, at: Vec3, rotation: Vec3 = [0, 0, 0]): Part => part(roundedBox(w, h, d, r), color, at, rotation);
const ball = (r: number, color: string, at: Vec3, scale: Vec3 = [1, 1, 1], detail = 1): Part => part(new THREE.IcosahedronGeometry(r, detail), color, at, [0, 0, 0], scale);
const rod = (top: number, bottom: number, h: number, sides: number, color: string, at: Vec3, rotation: Vec3 = [0, 0, 0]): Part => part(new THREE.CylinderGeometry(top, bottom, h, sides), color, at, rotation);
const cone = (r: number, h: number, sides: number, color: string, at: Vec3, rotation: Vec3 = [0, 0, 0], scale: Vec3 = [1, 1, 1]): Part => part(new THREE.ConeGeometry(r, h, sides), color, at, rotation, scale);
const flat = (points: ReadonlyArray<readonly [number, number]>, color: string, at: Vec3, rotation: Vec3 = [0, 0, 0]): Part =>
  part(new THREE.ShapeGeometry(new THREE.Shape(points.map(([x, y]) => new THREE.Vector2(x, y)))), color, at, rotation);

/** A round red lantern with golden caps and a tassel, hanging with its middle at `at`. */
function lantern(at: Vec3, size: number): Part[] {
  const [x, y, z] = at;
  return [
    part(ridged(new THREE.SphereGeometry(size, 12, 6), 12, 0.93), RED, at, [0, 0, 0], [1, 0.86, 1]),
    rod(size * 0.5, size * 0.5, size * 0.2, 8, GOLD, [x, y + size * 0.84, z]),
    rod(size * 0.5, size * 0.5, size * 0.2, 8, GOLD, [x, y - size * 0.84, z]),
    rod(size * 0.09, size * 0.2, size * 0.62, 5, '#f2a53a', [x, y - size * 1.2, z]),
  ];
}

/** 红灯笼架: two lanterns at different heights on a wooden stand. */
function lanternStand(): Part[] {
  return [
    soft(0.34, 0.045, 0.2, 0.012, shade(WOOD, 0.8), [0, 0.0225, 0]),
    rod(0.015, 0.018, 0.86, 6, WOOD, [0, 0.47, 0]),
    box(0.36, 0.024, 0.026, WOOD, [0, 0.86, 0]),
    ...[-1, 1].map(s => part(bent([[s * 0.17, 0.86, 0, 0.013], [s * 0.2, 0.885, 0, 0.011], [s * 0.195, 0.92, 0, 0]], 5), GOLD)),
    ball(0.024, GOLD, [0, 0.912, 0], [1, 1, 1], 0),
    box(0.004, 0.08, 0.004, INK, [-0.12, 0.81, 0]),
    box(0.004, 0.24, 0.004, INK, [0.12, 0.73, 0]),
    ...lantern([-0.12, 0.7, 0], 0.088),
    ...lantern([0.12, 0.53, 0], 0.088),
  ];
}

/** 年桔盆栽: a kumquat bush in a red pot, full of fruit, with little red envelopes. */
function kumquat(): Part[] {
  const fruit: Vec3[] = [
    [0.02, 0.46, 0.165], [-0.09, 0.4, 0.14], [0.11, 0.37, 0.14], [-0.03, 0.33, 0.165], [-0.15, 0.48, 0.05], [0.16, 0.47, 0.04], [0.06, 0.55, 0.115],
    [-0.07, 0.56, 0.1], [0.0, 0.64, 0.02], [0.13, 0.42, -0.09], [-0.13, 0.38, -0.1], [0.02, 0.5, -0.155],
  ];
  return [
    rod(0.13, 0.1, 0.15, 10, RED, [0, 0.085, 0]),
    rod(0.143, 0.143, 0.03, 10, shade(RED, 0.85), [0, 0.165, 0]),
    rod(0.105, 0.115, 0.014, 10, GOLD, [0, 0.007, 0]),
    rod(0.123, 0.123, 0.012, 9, '#6d4c37', [0, 0.178, 0]),
    // A golden diamond on the pot.
    flat([[0, -0.045], [0.04, 0], [0, 0.045], [-0.04, 0]], GOLD, [0, 0.085, 0.1215], [-0.2, 0, 0]),
    rod(0.018, 0.024, 0.11, 5, WOOD, [0, 0.23, 0]),
    ball(0.165, '#4d9a4f', [0, 0.4, 0], [1, 0.85, 1]),
    ball(0.115, '#61ad57', [0, 0.54, 0], [1, 0.95, 1]),
    ...fruit.map((at): Part => ball(0.024, '#f7982c', at, [1, 1, 1], 0)),
    ...([[-0.1, 0.49, 0.125, 0.15], [0.11, 0.3, 0.125, -0.1]] as const).flatMap(([x, y, z, turn]) => [
      box(0.036, 0.058, 0.004, RED, [x, y, z], [-0.1, x * 2, turn]),
      box(0.014, 0.014, 0.003, GOLD, [x, y, z + 0.003], [-0.1, x * 2, turn + Math.PI / 4]),
    ]),
  ];
}

/** 月亮灯: a full moon with a sleeping rabbit, on a cloud. */
function moonLamp(): Part[] {
  const white = '#fbf8f1';
  return [
    rod(0.13, 0.145, 0.03, 12, '#5b6496', [0, 0.015, 0]),
    ...([[0, 0.075, 0, 0.075], [-0.1, 0.058, 0.02, 0.05], [0.1, 0.06, 0.01, 0.054], [0.05, 0.055, 0.075, 0.045], [-0.045, 0.055, 0.075, 0.042]] as const)
      .map(([x, y, z, r]) => part(new THREE.SphereGeometry(r, 7, 4), '#eef2fb', [x, y, z], [0, 0, 0], [1.1, 0.72, 1])),
    part(new THREE.SphereGeometry(0.17, 13, 7), '#ffdf83', [0, 0.29, 0]),
    // Craters.
    ...([[0.06, 0.05, 0.034], [-0.07, 0.0, 0.024], [0.02, -0.07, 0.028], [0.105, -0.03, 0.018]] as const).map(([x, y, r]) => {
      const out = new THREE.Vector3(x, y, Math.sqrt(0.1695 ** 2 - x * x - y * y));
      return part(new THREE.CircleGeometry(r, 7), '#f2c65f', [out.x, 0.29 + out.y, out.z + 0.0015], [-Math.asin(y / 0.17), Math.asin(x / 0.17), 0]);
    }),
    // The rabbit sits on top and looks at the room.
    part(new THREE.SphereGeometry(0.052, 8, 5), white, [0, 0.488, -0.008], [0, 0, 0], [1, 0.95, 1.1]),
    part(new THREE.SphereGeometry(0.041, 8, 5), white, [0, 0.55, 0.018]),
    ...[-1, 1].flatMap(s => [
      part(new THREE.SphereGeometry(1, 6, 4), white, [s * 0.021, 0.617, 0.006], [-0.15, 0, s * -0.2], [0.0145, 0.048, 0.011]),
      part(new THREE.CircleGeometry(1, 6), '#f7b2c0', [s * 0.0213, 0.616, 0.0185], [-0.15, 0, s * -0.2], [0.0075, 0.032, 1]),
      ball(0.0065, '#c23f4c', [s * 0.016, 0.557, 0.054], [1, 1, 1], 0),
    ]),
  ];
}

/** 圣诞树: three green tiers with snow, lights, a star and a red pot. */
function christmasTree(): Part[] {
  const tiers = [[0.215, 0.3, 0.33], [0.172, 0.27, 0.52], [0.125, 0.25, 0.7]] as const;
  const lights = ['#f25c54', '#f7c948', '#5bb8e8', '#f58fb4'];
  const parts: Part[] = [
    rod(0.095, 0.075, 0.12, 10, RED, [0, 0.06, 0]),
    rod(0.102, 0.102, 0.022, 10, GOLD, [0, 0.118, 0]),
    rod(0.028, 0.03, 0.1, 6, WOOD, [0, 0.16, 0]),
    solidStar(0.062, 0.02, '#ffd34d', [0, 0.865, 0]),
  ];
  tiers.forEach(([r, h, y], i) => {
    parts.push(part(ridged(new THREE.ConeGeometry(r, h, 12), 12, 0.86), i % 2 ? '#3f9560' : '#358553', [0, y, 0], [0, i * 0.26, 0]));
    parts.push(part(ridged(new THREE.ConeGeometry(r * 0.52, h * 0.5, 12, 1, true), 12, 0.8), '#f4f9fb', [0, y + h * 0.262, 0], [0, i * 0.26, 0]));
    const n = 7 - i * 2;
    for (let k = 0; k < n; k++) {
      const a = (k / n) * Math.PI * 2 + i * 0.5;
      parts.push(ball(0.0185, lights[(k + i) % 4], [Math.sin(a) * r * 0.83, y - h * 0.36, Math.cos(a) * r * 0.83], [1, 1, 1], 0));
    }
  });
  return parts;
}

/** A wrapped box with a ribbon round it and a bow. */
function gift(w: number, h: number, color: string, ribbon: string, at: Vec3, turn: number): Part[] {
  const parts = [
    box(w, h, w, color, [0, h / 2, 0]),
    box(w * 1.06, h * 0.2, w * 1.06, lighten(color, 0.14), [0, h * 0.9, 0]),
    box(w * 0.16, h * 1.015, w * 1.075, ribbon, [0, h * 0.508, 0]),
    box(w * 1.075, h * 1.015, w * 0.16, ribbon, [0, h * 0.508, 0]),
    ...[-1, 1].map(s => cone(w * 0.15, w * 0.28, 5, ribbon, [s * w * 0.15, h + w * 0.08, 0], [0, 0, s * (Math.PI / 2 - 0.35)], [1, 1, 0.6])),
  ];
  return parts.map(p => p.applyMatrix4(new THREE.Matrix4().makeRotationY(turn).setPosition(...at)));
}

/** 礼物堆: four presents, one on top. */
function gifts(): Part[] {
  return [
    ...gift(0.2, 0.17, RED, GOLD, [-0.09, 0, -0.05], 0.2),
    ...gift(0.17, 0.12, '#3f8f63', '#fbf4e4', [0.115, 0, -0.03], -0.25),
    ...gift(0.13, 0.1, '#5d86cf', '#fff3c9', [0.03, 0, 0.13], 0.5),
    ...gift(0.13, 0.11, '#fbf4e4', RED, [-0.075, 0.172, -0.045], -0.3),
  ];
}

/** 沙滩伞椅: a striped parasol over a deck chair, a ball beside it. */
function beachSet(): Part[] {
  const parts: Part[] = [];
  // The parasol: eight gores, white and coral in turn.
  const [r, y] = [0.36, 0.74];
  for (let i = 0; i < 8; i++) {
    const wedge = new THREE.ConeGeometry(r, 0.15, 2, 1, true, (i / 8) * Math.PI * 2, Math.PI / 4);
    parts.push(part(wedge, i % 2 ? '#fffaf0' : '#ff8a6b', [0, y, 0]), part(new THREE.ConeGeometry(r, 0.15, 1, 1, true, (i / 8) * Math.PI * 2, Math.PI / 4).scale(-1, 1, 1), i % 2 ? '#e8ded0' : '#df7355', [0, y - 0.002, 0]));
  }
  parts.push(ball(0.018, '#fffaf0', [0, y + 0.083, 0], [1, 1, 1], 0), rod(0.011, 0.012, 0.8, 6, '#f7f1e4', [0, 0.41, 0]), rod(0.075, 0.085, 0.035, 10, '#5d86cf', [0, 0.0175, 0]));
  const lean = parts.map(p => p.applyMatrix4(new THREE.Matrix4().makeTranslation(-0.05, 0, -0.03)));
  // The chair: a frame and a cloth in stripes, its back leaning against the frame.
  const chair: Part[] = [];
  for (const s of [-1, 1]) {
    chair.push(
      box(0.02, 0.02, 0.4, WOOD, [s * 0.125, 0.11, 0.02], [0.22, 0, 0]), box(0.02, 0.34, 0.02, WOOD, [s * 0.125, 0.26, -0.14], [-0.62, 0, 0]),
      box(0.018, 0.13, 0.018, WOOD, [s * 0.125, 0.065, 0.15]), box(0.018, 0.13, 0.018, WOOD, [s * 0.125, 0.06, -0.1], [0.25, 0, 0]),
    );
  }
  for (let i = 0; i < 5; i++) {
    const tone = i % 2 ? '#fffaf0' : '#4ab3cf';
    chair.push(box(0.046, 0.01, 0.3, tone, [-0.092 + i * 0.046, 0.125, 0.055], [0.22, 0, 0]), box(0.046, 0.3, 0.01, tone, [-0.092 + i * 0.046, 0.262, -0.133], [-0.62, 0, 0]));
  }
  chair.push(soft(0.2, 0.06, 0.03, 0.01, '#ffd36e', [0, 0.36, -0.185], [-0.62, 0, 0]));
  const seat = chair.map(p => p.applyMatrix4(new THREE.Matrix4().makeRotationY(-0.12).setPosition(0.17, 0, 0.0)));
  return [...lean, ...seat, ball(0.058, '#ffd34d', [-0.28, 0.058, 0.13]), rod(0.0585, 0.0585, 0.022, 10, '#f25c54', [-0.28, 0.058, 0.13], [0.5, 0, 0.6])];
}

/** 充气小泳池: two rings of air, water, a duck and a swimming ring. */
function pool(): Part[] {
  const ringOf = (radius: number, thick: number, color: string, at: Vec3, around: number, sides: number): Part => part(new THREE.TorusGeometry(radius, thick, sides, around).rotateX(Math.PI / 2), color, at);
  const duck = '#ffd34d';
  return [
    ringOf(0.36, 0.045, '#ff9fb6', [0, 0.045, 0], 16, 5),
    ringOf(0.36, 0.045, '#fff6f0', [0, 0.122, 0], 16, 5),
    part(new THREE.CircleGeometry(0.345, 16).rotateX(-Math.PI / 2), '#7fd3ea', [0, 0.118, 0]),
    ...([[0.13, 0.12, 0.07], [-0.2, -0.12, 0.055], [0.2, -0.13, 0.04]] as const).map(([x, z, r]) => part(new THREE.RingGeometry(r * 0.8, r, 8).rotateX(-Math.PI / 2), '#d6f3fa', [x, 0.12, z])),
    // The duck.
    part(new THREE.SphereGeometry(0.062, 7, 4), duck, [-0.08, 0.145, 0.06], [0, 0, 0], [1.25, 0.75, 1]),
    part(new THREE.SphereGeometry(0.042, 7, 5), duck, [-0.035, 0.212, 0.085]),
    cone(0.018, 0.034, 5, '#f08a3c', [0.004, 0.208, 0.108], [Math.PI / 2, 0, -0.9], [1, 1, 0.7]),
    ...([[-0.012, 0.226, 0.116], [0.0, 0.226, 0.066]] as const).map((at): Part => ball(0.006, INK, [...at], [1, 1, 1], 0)),
    ringOf(0.07, 0.026, '#f25c54', [0.13, 0.135, -0.05], 9, 4),
    ...[0, 1, 2, 3].map(i => box(0.03, 0.056, 0.056, '#fffaf0', [0.13 + Math.sin(i * Math.PI / 2 + 0.4) * 0.07, 0.135, -0.05 + Math.cos(i * Math.PI / 2 + 0.4) * 0.07], [0, i * Math.PI / 2 + 0.4, 0])),
  ];
}

/** 樱花树: a small cherry tree in a round pot, petals on the ground. */
function cherryTree(): Part[] {
  const [bark, pink] = ['#7a5344', '#f9b8cb'];
  const bloom = [[0, 0.8, 0, 0.13], [-0.13, 0.7, 0.03, 0.115], [0.14, 0.73, 0.01, 0.11], [0.03, 0.68, 0.12, 0.1], [-0.02, 0.7, -0.12, 0.105], [0.19, 0.6, 0.05, 0.066], [-0.2, 0.585, 0.0, 0.066]] as const;
  return [
    rod(0.125, 0.1, 0.13, 10, '#e9eef0', [0, 0.065, 0]),
    rod(0.135, 0.135, 0.024, 10, '#cfd9dd', [0, 0.125, 0]),
    rod(0.116, 0.116, 0.01, 9, '#7fb069', [0, 0.136, 0]),
    part(bent([[0, 0.13, 0, 0.036], [0.018, 0.3, 0, 0.027], [-0.012, 0.46, 0, 0.022], [0.0, 0.66, 0, 0.012]], 6), bark),
    part(bent([[-0.005, 0.42, 0, 0.017], [-0.1, 0.52, 0.0, 0.013], [-0.19, 0.57, 0, 0]], 5), bark),
    part(bent([[0.0, 0.47, 0, 0.016], [0.09, 0.55, 0.02, 0.012], [0.18, 0.6, 0.04, 0]], 5), bark),
    ...bloom.map(([x, y, z, r], i): Part => ball(r, i % 3 === 0 ? pink : i % 3 === 1 ? '#fccfdb' : '#f5a3bb', [x, y, z], [1, 0.84, 1], r > 0.08 ? 1 : 0)),
    // Single blossoms and petals that fell.
    ...([[0.06, 0.86, 0.09], [-0.1, 0.76, 0.115], [0.13, 0.66, 0.1], [-0.02, 0.63, 0.19]] as const).map((at): Part => part(new THREE.ShapeGeometry(star(0.026)), '#fff4f7', [...at], [-0.35, at[0] * 2, 0])),
    ...([[0.05, 0.07], [-0.06, 0.04], [0.02, -0.07], [-0.03, 0.09]] as const).map(([x, z], i): Part => part(new THREE.CircleGeometry(0.014, 5).rotateX(-Math.PI / 2), pink, [x, 0.143, z], [0, i, 0], [1, 1, 0.7])),
  ];
}

/** 南瓜灯: a big carved pumpkin with a glowing face, two small ones and a candle. */
function pumpkins(): Part[] {
  const orange = '#ee8a30';
  const glow = '#ffd95e';
  const pumpkin = (r: number, at: Vec3, tone: string): Part[] => [
    part(ridged(new THREE.SphereGeometry(r, 14, 7), 14, 0.87), tone, [at[0], at[1] + r * 0.78, at[2]], [0, 0, 0], [1, 0.8, 1]),
    rod(r * 0.09, r * 0.16, r * 0.4, 5, '#5f7d3c', [at[0], at[1] + r * 1.6, at[2]], [0, 0, -0.25]),
  ];
  const face = (points: ReadonlyArray<readonly [number, number]>, x: number, y: number, z: number): Part => flat(points, glow, [x, y, z], [-0.04, x * 3.2, 0]);
  return [
    ...pumpkin(0.17, [-0.03, 0, -0.04], orange),
    ...[-1, 1].map(s => face([[-0.032, -0.02], [0.032, -0.02], [0, 0.034]], -0.03 + s * 0.062, 0.168, 0.128)),
    flat([[-0.016, -0.012], [0.016, -0.012], [0, 0.014]], glow, [-0.03, 0.132, 0.139]),
    flat([[-0.085, 0.022], [-0.045, 0.002], [-0.028, 0.016], [-0.01, -0.002], [0.01, -0.002], [0.028, 0.016], [0.045, 0.002], [0.085, 0.022], [0.045, -0.034], [0.016, -0.04], [0.008, -0.026], [-0.01, -0.026], [-0.018, -0.04], [-0.045, -0.034]], glow, [-0.03, 0.092, 0.141], [0.12, 0, 0]),
    ...pumpkin(0.078, [0.155, 0, 0.09], shade(orange, 0.94)),
    ...pumpkin(0.06, [-0.16, 0, 0.135], '#f6b95d'),
    rod(0.026, 0.028, 0.09, 8, '#fbf4e4', [0.165, 0.045, -0.09]),
    cone(0.012, 0.036, 5, '#ffb03a', [0.165, 0.11, -0.09]),
  ];
}

const BUILD: Record<SeasonModel, () => Part[]> = {
  [SEASON_MODELS.lanternStand]: lanternStand, [SEASON_MODELS.kumquat]: kumquat, [SEASON_MODELS.moonLamp]: moonLamp,
  [SEASON_MODELS.christmasTree]: christmasTree, [SEASON_MODELS.gifts]: gifts, [SEASON_MODELS.beachSet]: beachSet,
  [SEASON_MODELS.pool]: pool, [SEASON_MODELS.cherryTree]: cherryTree, [SEASON_MODELS.pumpkins]: pumpkins,
};

export function seasonFurnitureParts(model: SeasonModel): Part[] {
  return BUILD[model]();
}
