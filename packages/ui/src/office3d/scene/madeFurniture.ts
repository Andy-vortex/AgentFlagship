// Furniture drawn by code: what the company is given for its milestones (a plaque, a golden sign, a statue), the
// teddy bear, which the furniture pack does not have, and a meeting table as long as its three cells. Built from the same low-poly parts as hats and mugs, painted in
// its corners, without textures or files. Fronts face +z, everything stands on y = 0 around x = z = 0, sizes in room
// units (FURNITURE_MODEL_SIZE in logic/catalogArt.ts). test/office3d/madeFurniture.test.ts.
import * as THREE from 'three';
import { MADE_MODELS, MARKER_MODELS, isCushionModel, isSeasonModel, type CushionModel, type MadeModel, type SeasonModel } from '../logic/furniture.ts';
import { lighten, mergeParts, part, shade, solidStar, type Part, type Vec3 } from './accessoryShapes.ts';
import { BRACKET_ARM } from '../logic/placePreview.ts';
import { cushionParts } from './cushions.ts';
import { litMaterial } from './materials.ts';
import { seasonFurnitureParts } from './seasonFurniture.ts';
import { roundedBox } from './wingParts.ts';

const GOLD = '#e6b43a';
const GOLD_LIGHT = '#f6d272';
const RED = '#c8453f';
const WOOD = '#8a5f3f';
const CREAM = '#fbf1dc';
const INK = '#4a3528';

const box = (w: number, h: number, d: number, color: string, at: Vec3, rotation: Vec3 = [0, 0, 0]): Part => part(new THREE.BoxGeometry(w, h, d), color, at, rotation);
const soft = (w: number, h: number, d: number, r: number, color: string, at: Vec3, rotation: Vec3 = [0, 0, 0]): Part => part(roundedBox(w, h, d, r), color, at, rotation);
const ball = (r: number, color: string, at: Vec3, scale: Vec3 = [1, 1, 1], detail = 1): Part => part(new THREE.IcosahedronGeometry(r, detail), color, at, [0, 0, 0], scale);
const rod = (top: number, bottom: number, h: number, sides: number, color: string, at: Vec3, rotation: Vec3 = [0, 0, 0]): Part => part(new THREE.CylinderGeometry(top, bottom, h, sides), color, at, rotation);

/** A branch of laurel leaves bent around (cx, cy): `side` -1 to the left, 1 to the right. */
function laurel(cx: number, cy: number, radius: number, side: number, z: number, leaves: number, size: number, color: string): Part[] {
  return Array.from({ length: leaves }, (_, i) => {
    const a = -Math.PI / 2 + side * (0.35 + (i / (leaves - 1)) * 1.9);
    return part(new THREE.OctahedronGeometry(size), i % 2 ? color : lighten(color, 0.3), [cx + Math.cos(a) * radius, cy + Math.sin(a) * radius, z], [0, 0, a + side * 1.15], [1.7, 0.75, 0.45]);
  });
}

/** 开业纪念牌: a framed plaque on a wooden stand, with a red rosette. */
function plaque(): Part[] {
  const lean = -0.14;
  // The board leans back a little: everything on it is built upright and turned with it.
  const board = [
    soft(0.36, 0.27, 0.026, 0.008, GOLD, [0, 0, 0]),
    box(0.31, 0.22, 0.012, CREAM, [0, 0, 0.0095]),
    solidStar(0.052, 0.014, GOLD, [0, 0.04, 0.016], false),
    ...laurel(0, 0.035, 0.077, -1, 0.02, 4, 0.0125, GOLD),
    ...laurel(0, 0.035, 0.077, 1, 0.02, 4, 0.0125, GOLD),
    box(0.2, 0.011, 0.004, INK, [0, -0.062, 0.016]),
    box(0.13, 0.009, 0.004, INK, [0, -0.085, 0.016]),
    // Rosette on the upper corner.
    ...[-1, 1].map(s => part(new THREE.BoxGeometry(0.022, 0.085, 0.004), shade(RED, 0.85), [0.15 + s * 0.013, 0.082, 0.02], [0, 0, s * 0.28])),
    rod(0.036, 0.036, 0.012, 10, RED, [0.15, 0.125, 0.022], [Math.PI / 2, 0, 0]),
    rod(0.018, 0.018, 0.016, 8, GOLD_LIGHT, [0.15, 0.125, 0.026], [Math.PI / 2, 0, 0]),
  ].map(p => p.applyMatrix4(new THREE.Matrix4().makeRotationX(lean).setPosition(0, 0.47, 0.02)));
  return [
    ...board,
    ...[-1, 1].flatMap(s => [
      box(0.026, 0.6, 0.024, WOOD, [s * 0.1, 0.298, -0.012], [lean, 0, s * 0.16]),
      box(0.03, 0.014, 0.05, WOOD, [s * 0.14, 0.33, 0.045]),
    ]),
    box(0.024, 0.52, 0.022, shade(WOOD, 0.85), [0, 0.256, -0.115], [0.24, 0, 0]),
    box(0.34, 0.022, 0.026, WOOD, [0, 0.325, 0.02]),
  ];
}

/** 金色招牌: a shop sign of gold on two posts, a star between laurels, with two tassels. */
function goldenSign(): Part[] {
  return [
    ...[-1, 1].flatMap(s => [
      box(0.13, 0.05, 0.2, shade(WOOD, 0.8), [s * 0.31, 0.025, 0]),
      rod(0.02, 0.024, 0.62, 6, WOOD, [s * 0.31, 0.36, 0]),
      part(new THREE.SphereGeometry(0.034, 7, 4), GOLD, [s * 0.31, 0.69, 0]),
      // Tassel under the board.
      rod(0.01, 0.01, 0.03, 5, GOLD_LIGHT, [s * 0.2, 0.305, 0.012]),
      rod(0.012, 0.021, 0.085, 6, RED, [s * 0.2, 0.25, 0.012]),
    ]),
    soft(0.76, 0.3, 0.05, 0.016, GOLD, [0, 0.475, 0]),
    ...[1, -1].flatMap(side => [
      box(0.68, 0.225, 0.008, '#8f2d2b', [0, 0.475, side * 0.027]),
      solidStar(0.085, 0.022, GOLD_LIGHT, [0, 0.475, side * 0.031]),
    ]),
    ...[-1, 1].flatMap(s => laurel(s * 0.03, 0.485, 0.125, s, 0.033, 5, 0.017, GOLD)),
    ...[-1, 1].flatMap(s => [0, 1, 2].map(i => box(0.105 - i * 0.02, 0.014, 0.006, GOLD_LIGHT, [s * 0.245, 0.515 - i * 0.04, 0.033]))),
    // A small roof keeps the rain off.
    soft(0.84, 0.03, 0.13, 0.01, RED, [0, 0.645, 0]),
  ];
}

/** 千单纪念雕像: a golden colleague on a stone block, holding up a star. */
function statue(): Part[] {
  const stone = '#cfd3d8';
  const hair = shade(GOLD, 0.8);
  const FEET = 0.256;
  // The figure is built with its feet at 0 and stands on the block.
  const figure = [
    ...[-1, 1].flatMap(s => [
      soft(0.085, 0.045, 0.13, 0.014, hair, [s * 0.055, 0.387, 0.02]),
      rod(0.043, 0.04, 0.12, 8, GOLD, [s * 0.055, 0.46, 0]),
    ]),
    rod(0.075, 0.108, 0.22, 8, GOLD, [0, 0.61, 0]),
    // Tie and belt.
    box(0.2, 0.022, 0.17, hair, [0, 0.522, 0]),
    part(new THREE.OctahedronGeometry(0.03), GOLD_LIGHT, [0, 0.62, 0.088], [-0.12, 0, 0], [0.7, 2.1, 0.4]),
    // One hand on the hip, the other up with the star.
    rod(0.03, 0.028, 0.14, 7, GOLD, [-0.125, 0.645, 0], [0, 0, -0.75]),
    rod(0.028, 0.026, 0.12, 7, GOLD, [-0.125, 0.555, 0.02], [0, 0, 0.8]),
    rod(0.026, 0.031, 0.27, 7, GOLD, [0.16, 0.79, 0], [0, 0, -0.42]),
    ball(0.036, GOLD_LIGHT, [0.216, 0.92, 0], [1, 1, 1], 0),
    solidStar(0.105, 0.032, GOLD_LIGHT, [0.225, 1.03, 0]),
    // The head is a rounded box, like everybody's here.
    soft(0.25, 0.225, 0.22, 0.05, GOLD, [0, 0.835, 0]),
    soft(0.27, 0.085, 0.24, 0.036, hair, [0, 0.935, -0.008]),
    soft(0.27, 0.15, 0.07, 0.03, hair, [0, 0.87, -0.093]),
    ...[-1, 1].flatMap(s => [
      part(new THREE.CircleGeometry(0.017, 8), INK, [s * 0.056, 0.84, 0.1115], [0, 0, 0], [0.8, 1.25, 1]),
      part(new THREE.CircleGeometry(0.018, 7), '#ee9a4a', [s * 0.088, 0.797, 0.111], [0, 0, 0], [1.1, 0.7, 1]),
    ]),
    part(new THREE.CircleGeometry(0.026, 8, Math.PI, Math.PI), INK, [0, 0.8, 0.1115]),
  ].map(p => p.applyMatrix4(new THREE.Matrix4().makeTranslation(0, FEET, 0.01).multiply(new THREE.Matrix4().makeScale(1.32, 1.32, 1.32)).multiply(new THREE.Matrix4().makeTranslation(0, -0.365, 0))));
  return [
    soft(0.5, 0.06, 0.46, 0.012, shade(stone, 0.85), [0, 0.03, 0]),
    soft(0.42, 0.17, 0.38, 0.012, stone, [0, 0.14, 0]),
    soft(0.46, 0.035, 0.42, 0.01, lighten(stone, 0.35), [0, 0.24, 0]),
    box(0.24, 0.1, 0.012, GOLD, [0, 0.138, 0.191]),
    solidStar(0.038, 0.01, CREAM, [0, 0.138, 0.198], false),
    ...figure,
  ];
}

/** 泰迪熊: sitting, arms open, with a red bow. */
function teddy(): Part[] {
  const fur = '#b98352';
  const pale = '#ecd0a4';
  const eye = '#2b2320';
  return [
    ball(0.115, fur, [0, 0.12, 0], [1, 1.08, 0.9]),
    ball(0.078, pale, [0, 0.115, 0.05], [1, 1.1, 0.78]),
    ball(0.112, fur, [0, 0.31, 0.008], [1.08, 0.95, 0.95]),
    ball(0.05, pale, [0, 0.285, 0.098], [1.1, 0.82, 0.75], 1),
    ...[-1, 1].flatMap(s => [
      rod(0.042, 0.042, 0.03, 8, fur, [s * 0.092, 0.405, 0], [Math.PI / 2, 0, 0]),
      part(new THREE.CircleGeometry(0.026, 7), pale, [s * 0.092, 0.405, 0.017]),
      part(new THREE.CapsuleGeometry(0.038, 0.072, 1, 7), fur, [s * 0.125, 0.165, 0.045], [-0.7, 0, s * 0.75]),
      part(new THREE.CapsuleGeometry(0.045, 0.068, 1, 7), fur, [s * 0.082, 0.045, 0.11], [Math.PI / 2, 0, -s * 0.25]),
      part(new THREE.CircleGeometry(0.032, 9), pale, [s * 0.095, 0.046, 0.189], [0, s * 0.25, 0]),
      part(new THREE.OctahedronGeometry(0.0125), eye, [s * 0.043, 0.328, 0.106]),
      // Bow tie.
      part(new THREE.ConeGeometry(0.03, 0.055, 5), RED, [s * 0.032, 0.212, 0.103], [0, 0, s * Math.PI / 2], [1, 1, 0.55]),
    ]),
    part(new THREE.OctahedronGeometry(0.0165), eye, [0, 0.303, 0.137], [0, 0, 0], [1.15, 0.8, 0.7]),
    ball(0.014, shade(RED, 0.8), [0, 0.212, 0.108], [1, 1, 1], 0),
  ];
}

/** 会议长桌: a long oak table on two trestles, with a runner and a socket strip along the middle. */
function meetingTable(): Part[] {
  const oak = '#c99a63';
  return [
    soft(1.2, 0.036, 0.7, 0.012, oak, [0, 0.352, 0]),
    box(1.12, 0.03, 0.6, shade(oak, 0.72), [0, 0.325, 0]),
    box(0.62, 0.006, 0.2, lighten(oak, 0.35), [0, 0.372, 0]),
    box(0.22, 0.012, 0.06, INK, [0, 0.38, 0]),
    ...[-1, 1].flatMap(s => [
      box(0.07, 0.29, 0.07, INK, [s * 0.44, 0.17, -0.19]),
      box(0.07, 0.29, 0.07, INK, [s * 0.44, 0.17, 0.19]),
      soft(0.11, 0.032, 0.58, 0.01, shade(INK, 0.85), [s * 0.44, 0.016, 0]),
    ]),
    box(0.84, 0.05, 0.03, shade(oak, 0.72), [0, 0.15, 0]),
  ];
}

/**
 * One corner of a place that is being looked at: two bars that meet at the back left, dark with a pale stripe painted on top, so they
 * stand out on any floor. One bent bar and a flat stripe: 20 triangles, and four of them are there when the budget is tightest.
 */
function placeCorner(): Part[] {
  const [half, wide] = [BRACKET_ARM / 2, 0.045];
  /** The bent bar from above, `inset` smaller all round. */
  const bent = (inset: number) => {
    const [out, ends, inner] = [half - inset, half - inset, wide - half - inset];
    return new THREE.Shape([[-out, out], [-out, -ends], [inner, -ends], [inner, -inner], [ends, -inner], [ends, out]].map(([x, y]) => new THREE.Vector2(x, y)));
  };
  const flat: Vec3 = [-Math.PI / 2, 0, 0];
  return [
    part(new THREE.ExtrudeGeometry(bent(0), { depth: 0.05, bevelEnabled: false }), INK, [0, 0, 0], flat),
    part(new THREE.ShapeGeometry(bent(0.009)), CREAM, [0, 0.056, 0], flat),
  ];
}

/** The arrow over such a place, pointing down at it: dark with a pale middle. */
function placeArrow(): Part[] {
  return [
    rod(0.13, 0, 0.17, 4, INK, [0, 0.085, 0]),
    rod(0.05, 0.05, 0.16, 4, INK, [0, 0.25, 0]),
    rod(0.062, 0.062, 0.05, 4, CREAM, [0, 0.25, 0]),
    rod(0.136, 0.136, 0.025, 4, CREAM, [0, 0.18, 0]),
  ];
}

const BUILD: Record<Exclude<MadeModel, SeasonModel | CushionModel>, () => Part[]> = {
  [MADE_MODELS.teddy]: teddy, [MADE_MODELS.plaque]: plaque, [MADE_MODELS.goldenSign]: goldenSign, [MADE_MODELS.statue]: statue, [MADE_MODELS.meetingTable]: meetingTable,
  [MARKER_MODELS.corner]: placeCorner, [MARKER_MODELS.arrow]: placeArrow,
};

/** The geometry of a piece drawn by code: position, normal, color and an index, like a file's. The caller owns it. */
export function madeGeometry(model: MadeModel): THREE.BufferGeometry {
  const g = mergeParts(isSeasonModel(model) ? seasonFurnitureParts(model) : isCushionModel(model) ? cushionParts(model) : BUILD[model]());
  if (!g.index) g.setIndex([...Array(g.getAttribute('position').count).keys()]);
  return g;
}

/** The same as a scene with one mesh, the way a loaded file looks (modelCache.ts). */
export function madeScene(model: MadeModel): THREE.Group {
  const mesh = new THREE.Mesh(madeGeometry(model), litMaterial());
  mesh.name = model;
  return new THREE.Group().add(mesh);
}
