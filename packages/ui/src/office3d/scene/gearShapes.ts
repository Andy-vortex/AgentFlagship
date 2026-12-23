// The shapes of a member's own desk equipment (logic/gear.ts): four chairs, four sets of screens, four desks, drawn by
// code in the colours of the office. All in the frame of the desk they belong to: the desk stands at the origin, the
// person sits on its -z side and looks along +z (scene/instancing.ts turns the desk half way round); a chair is in its
// own frame, the person on it at the origin, its back at -z. Every desk top is as high as the usual one (DESK_TOP), so
// everything that stands on it stays where it is, and nothing is wider than the 0.8 a desk has to itself.
// Triangle limits: test/office3d/gear.test.ts.
import * as THREE from 'three';
import { mergeGeometries } from 'three/examples/jsm/utils/BufferGeometryUtils.js';
import type { GearShape } from '../logic/gear.ts';
import { SEAT_Y } from '../logic/layout.ts';
import { lighten, part, shade, type Part, type Vec3 } from './accessoryShapes.ts';
import { DUAL, DUAL_ARM, TOP, TRIPLE, ULTRAWIDE, type Panel } from './gearScreens.ts';
import { roundedBox } from './wingParts.ts';

const SEAT = SEAT_Y + 0.09;
const METAL = '#c3ccd4';
const DARK = '#363c47';
const CREAM = '#fff3df';

const box = (w: number, h: number, d: number, color: string, at: Vec3, rotation: Vec3 = [0, 0, 0]): Part => part(new THREE.BoxGeometry(w, h, d), color, at, rotation);
const soft = (w: number, h: number, d: number, r: number, color: string, at: Vec3, rotation: Vec3 = [0, 0, 0]): Part => part(roundedBox(w, h, d, r), color, at, rotation);
const rod = (top: number, bottom: number, h: number, sides: number, color: string, at: Vec3, rotation: Vec3 = [0, 0, 0]): Part =>
  part(new THREE.CylinderGeometry(top, bottom, h, sides, 1, true), color, at, rotation);
const pair = (make: (side: -1 | 1) => Part[]): Part[] => [...make(-1), ...make(1)];

/** A pole on five feet with little wheels. */
function starFoot(color: string, wheel: string): Part[] {
  return [
    rod(0.02, 0.024, SEAT - 0.05, 6, color, [0, (SEAT + 0.03) / 2, 0]),
    ...Array.from({ length: 5 }, (_, i): Part[] => {
      const a = (i / 5) * Math.PI * 2 + 0.3;
      return [
        box(0.026, 0.02, 0.145, color, [Math.sin(a) * 0.075, 0.042, Math.cos(a) * 0.075], [0.09, a, 0]),
        box(0.024, 0.03, 0.03, wheel, [Math.sin(a) * 0.142, 0.015, Math.cos(a) * 0.142], [0, a, 0]),
      ];
    }).flat(),
  ];
}

/** 软垫椅: a light wooden chair with fat coral cushions, two buttons and a bow behind. */
function cushionChair(): Part[] {
  const wood = '#e2b887';
  const coral = '#f09a8a';
  return [
    soft(0.35, 0.03, 0.36, 0.012, wood, [0, SEAT - 0.022, -0.035]),
    soft(0.32, 0.055, 0.32, 0.026, coral, [0, SEAT + 0.012, -0.025]),
    ...pair(s => [
      rod(0.017, 0.013, SEAT - 0.03, 6, wood, [s * 0.14, (SEAT - 0.03) / 2, 0.11], [0.06, 0, s * 0.07]),
      rod(0.017, 0.013, SEAT - 0.03, 6, wood, [s * 0.14, (SEAT - 0.03) / 2, -0.17], [-0.06, 0, s * 0.07]),
      rod(0.016, 0.016, 0.3, 6, wood, [s * 0.15, SEAT + 0.135, -0.232], [-0.06, 0, 0]),
      part(new THREE.SphereGeometry(0.022, 6, 4), wood, [s * 0.15, SEAT + 0.295, -0.242]),
    ]),
    soft(0.33, 0.035, 0.028, 0.012, wood, [0, SEAT + 0.262, -0.24]),
    soft(0.27, 0.19, 0.055, 0.025, coral, [0, SEAT + 0.15, -0.225], [-0.06, 0, 0]),
    // Seen from behind: a cream bow that ties the cushion on.
    ...pair(s => [part(new THREE.ConeGeometry(0.03, 0.06, 4), CREAM, [s * 0.034, SEAT + 0.165, -0.262], [0, 0, s * Math.PI / 2], [1, 1, 0.5])]),
    part(new THREE.OctahedronGeometry(0.016), CREAM, [0, SEAT + 0.165, -0.265]),
  ];
}

/** 蛋壳椅: a round blue shell on slim white legs. */
function modernChair(): Part[] {
  const shell = '#8fb8e8';
  const inner = lighten(shell, 0.5);
  // A bowl cut open to the front: the lower part of an egg, its back wall high.
  const wall = (r: number, color: string, side: THREE.Side) => {
    const g = new THREE.CylinderGeometry(r, r * 0.86, 0.27, 9, 1, true, Math.PI * 0.53, Math.PI * 0.94);
    if (side === THREE.BackSide) {
      const index = g.index!;
      for (let i = 0; i < index.count; i += 3) { const v = index.getX(i); index.setX(i, index.getX(i + 1)); index.setX(i + 1, v); }
      g.computeVertexNormals();
    }
    return part(g, color, [0, SEAT + 0.13, -0.045], [0, 0, 0], [1, 1, 1.03]);
  };
  return [
    wall(0.196, shell, THREE.FrontSide), wall(0.176, inner, THREE.BackSide),
    // The rim joins the two.
    part(new THREE.TorusGeometry(0.187, 0.012, 4, 9, Math.PI * 0.94).rotateX(Math.PI / 2).rotateY(Math.PI * 0.97), lighten(shell, 0.25), [0, SEAT + 0.265, -0.045], [0, 0, 0], [1, 1, 1.03]),
    part(new THREE.CylinderGeometry(0.185, 0.15, 0.045, 14), shell, [0, SEAT - 0.022, -0.02], [0, 0, 0], [1, 1, 1.04]),
    part(new THREE.CylinderGeometry(0.15, 0.158, 0.026, 12), CREAM, [0, SEAT + 0.012, -0.015]),
    ...pair(s => [
      rod(0.014, 0.011, SEAT, 5, '#fbfbf9', [s * 0.105, SEAT / 2 - 0.02, 0.085], [-0.16, 0, s * 0.18]),
      rod(0.014, 0.011, SEAT, 5, '#fbfbf9', [s * 0.105, SEAT / 2 - 0.02, -0.11], [0.16, 0, s * 0.18]),
    ]),
  ];
}

/**
 * How high the back of a chair may be, above SEAT: the lowest hats (their rims) and the hair that stands out behind
 * begin 0.295 above it when their owner sits, and reach up to 0.3 behind the person. So a back ends below them
 * instead of standing far behind the person and in the way of whoever walks past.
 */
export const BACK_TOP = 0.29;

/** 人体工学椅: a mesh back in a frame, a pad for the small of the back, arm rests and a rest for the neck. */
function ergonomicChair(): Part[] {
  const mesh = '#4aa3a2';
  const pale = lighten(mesh, 0.35);
  return [
    soft(0.34, 0.05, 0.33, 0.022, mesh, [0, SEAT + 0.006, -0.03]),
    box(0.3, 0.022, 0.27, DARK, [0, SEAT - 0.03, -0.03]),
    ...starFoot(DARK, '#20242b'),
    // Back: the frame, the cloth, and the three ribs one sees from behind.
    ...pair(s => [box(0.026, 0.225, 0.03, DARK, [s * 0.15, SEAT + 0.112, -0.232], [-0.08, 0, s * -0.05])]),
    box(0.27, 0.024, 0.03, DARK, [0, SEAT + 0.216, -0.24]),
    box(0.285, 0.2, 0.012, pale, [0, SEAT + 0.118, -0.228], [-0.08, 0, 0]),
    ...[0.065, 0.115, 0.165].map(y => box(0.28, 0.013, 0.012, mesh, [0, SEAT + y, -0.241 - (y - 0.115) * 0.08])),
    box(0.045, 0.23, 0.035, DARK, [0, SEAT + 0.085, -0.262], [-0.05, 0, 0]),
    // The rest for the neck on its stem.
    box(0.03, 0.05, 0.02, DARK, [0, SEAT + 0.238, -0.25]),
    soft(0.19, 0.05, 0.045, 0.02, mesh, [0, SEAT + 0.26, -0.25], [0.1, 0, 0]),
    ...pair(s => [
      box(0.022, 0.12, 0.03, DARK, [s * 0.185, SEAT + 0.055, -0.07]),
      soft(0.05, 0.024, 0.18, 0.01, '#20242b', [s * 0.185, SEAT + 0.122, -0.035]),
    ]),
  ];
}

/** 电竞椅: a racing seat with wings, stripes and two little pillows. */
function gamingChair(): Part[] {
  const red = '#d9434a';
  const black = '#2c3039';
  return [
    box(0.3, 0.055, 0.33, black, [0, SEAT + 0.006, -0.03]),
    ...pair(s => [
      soft(0.055, 0.075, 0.31, 0.024, red, [s * 0.158, SEAT + 0.018, -0.03]),
      // The wings of the back, at the shoulders and at the waist.
      soft(0.06, 0.12, 0.065, 0.025, red, [s * 0.15, SEAT + 0.212, -0.222], [-0.08, s * 0.35, s * 0.12]),
      box(0.05, 0.1, 0.06, red, [s * 0.15, SEAT + 0.1, -0.21], [-0.08, s * 0.35, -s * 0.05]),
      box(0.05, 0.024, 0.17, black, [s * 0.2, SEAT + 0.13, -0.03]),
      box(0.022, 0.12, 0.03, DARK, [s * 0.2, SEAT + 0.06, -0.05]),
      // Two stripes down the back, seen from behind.
      box(0.022, 0.21, 0.008, '#f6f4f0', [s * 0.062, SEAT + 0.14, -0.264], [-0.08, 0, 0]),
    ]),
    soft(0.27, 0.285, 0.06, 0.028, black, [0, SEAT + 0.142, -0.23], [-0.08, 0, 0]),
    box(0.16, 0.05, 0.04, red, [0, SEAT + 0.245, -0.2], [-0.08, 0, 0]),
    part(new THREE.CircleGeometry(0.03, 5), '#f7c948', [0, SEAT + 0.235, -0.2705], [0.08, Math.PI, 0]),
    ...starFoot(black, red),
  ];
}

// ---- Screens -----------------------------------------------------------------------------------

/** Panels stand towards the person (-z); `yaw` > 0 turns it towards the left, as the one on the right does. */
function panel(p: Panel, frame: string, back: string): Part[] {
  const local = (dx: number, dy: number, dz: number): Vec3 => [p.x + Math.cos(p.yaw) * dx + Math.sin(p.yaw) * dz, p.y + dy, p.z - Math.sin(p.yaw) * dx + Math.cos(p.yaw) * dz];
  return [
    soft(p.w + 0.022, p.h + 0.022, 0.018, 0.006, frame, [p.x, p.y, p.z], [0, p.yaw, 0]),
    soft(p.w * 0.6, p.h * 0.6, 0.02, 0.008, back, local(0, 0, 0.014), [0, p.yaw, 0]),
  ];
}

/** A foot of a screen: a plate and a stem. */
const stand = (x: number, color: string, h = 0.09): Part[] => [soft(0.14, 0.012, 0.09, 0.005, color, [x, TOP + 0.006, 0.105]), box(0.026, h, 0.018, color, [x, TOP + h / 2, 0.115])];

function dual(): Part[] {
  const white = '#eef1f4';
  return [...DUAL.flatMap(p => panel(p, white, '#d5dce3')), ...stand(-0.18, METAL), ...stand(0.18, METAL),
    // A webcam with a red dot.
    soft(0.04, 0.018, 0.02, 0.006, white, [-0.18, TOP + 0.293, 0.083], [0, 0.2, 0])];
}

/** One pole that carries both on jointed arms; the desk below stays free. */
function dualArm(): Part[] {
  return [
    ...DUAL_ARM.flatMap(p => panel(p, DARK, '#4b5360')),
    soft(0.09, 0.016, 0.07, 0.006, METAL, [0, TOP + 0.008, 0.15]),
    rod(0.014, 0.014, 0.33, 7, METAL, [0, TOP + 0.165, 0.155]),
    part(new THREE.SphereGeometry(0.02, 6, 4), METAL, [0, TOP + 0.33, 0.155]),
    ...pair(s => [
      box(0.1, 0.02, 0.018, METAL, [s * 0.05, TOP + 0.22, 0.15], [0, s * 0.1, 0]),
      box(0.1, 0.02, 0.018, METAL, [s * 0.14, TOP + 0.22, 0.128], [0, s * 0.35, 0]),
      rod(0.015, 0.015, 0.03, 6, '#8d99a6', [s * 0.095, TOP + 0.22, 0.145]),
    ]),
  ];
}

/** One long curved screen on a wide foot, with a light bar on top. */
function ultrawide(): Part[] {
  const black = '#2c3039';
  return [
    ...ULTRAWIDE.flatMap(p => [soft(p.w + 0.012, p.h + 0.024, 0.02, 0.005, black, [p.x, p.y, p.z], [0, p.yaw, 0])]),
    soft(0.34, 0.1, 0.03, 0.012, '#454c58', [0, TOP + 0.19, 0.118]),
    soft(0.26, 0.012, 0.11, 0.005, '#454c58', [0, TOP + 0.006, 0.115]),
    box(0.034, 0.1, 0.022, '#454c58', [0, TOP + 0.05, 0.13]),
    soft(0.26, 0.016, 0.03, 0.006, '#454c58', [0, TOP + 0.316, 0.088]),
    box(0.24, 0.004, 0.02, '#ffe9a8', [0, TOP + 0.3065, 0.084]),
    ...pair(s => [soft(0.05, 0.09, 0.055, 0.012, '#454c58', [s * 0.32, TOP + 0.045, 0.02]), part(new THREE.CircleGeometry(0.017, 8), '#9fd8e6', [s * 0.32, TOP + 0.05, -0.0085], [0, Math.PI, 0])]),
  ];
}

/** Three screens around the seat, a strip of light below. */
function triple(): Part[] {
  const black = '#2c3039';
  return [
    ...TRIPLE.flatMap(p => panel(p, black, '#3f4754')),
    ...stand(0, '#4b5360', 0.1),
    ...pair(s => [soft(0.09, 0.012, 0.07, 0.005, '#4b5360', [s * 0.27, TOP + 0.006, 0.075]), box(0.022, 0.09, 0.016, '#4b5360', [s * 0.27, TOP + 0.045, 0.078])]),
    ...TRIPLE.map(p => box(p.w * 0.96, 0.008, 0.01, p.x === 0 ? '#8f7af0' : p.x < 0 ? '#59c7e8' : '#f07ab4', [p.x, p.y - p.h / 2 - 0.0145, p.z], [0, p.yaw, 0])),
  ];
}

// ---- Desks -------------------------------------------------------------------------------------

/** What the work is done on: a soft mat under keyboard and mouse. */
const mat = (color: string, w = 0.46): Part => soft(w, 0.005, 0.17, 0.002, color, [0.03, TOP + 0.0015, -0.105]);

/** 抽屉桌: a white desk with a mint chest of three drawers. */
function drawerDesk(): Part[] {
  const mint = '#8fd0b4';
  const wood = '#f0d2a8';
  return [
    soft(0.76, 0.03, 0.4, 0.011, wood, [0, TOP - 0.015, 0]),
    soft(0.21, TOP - 0.045, 0.35, 0.012, mint, [0.245, (TOP - 0.045) / 2 + 0.012, 0.005]),
    ...[0, 1, 2].flatMap(i => [
      soft(0.18, 0.088, 0.014, 0.005, CREAM, [0.245, 0.075 + i * 0.102, -0.172]),
      part(new THREE.OctahedronGeometry(0.0115), '#e0a04a', [0.245, 0.08 + i * 0.102, -0.184]),
    ]),
    // A shelf with folders on the other side, open to the back: what one sees from there.
    ...[0, 1].map(i => rod(0.017, 0.012, TOP - 0.03, 6, '#fbfbf9', [-0.335, (TOP - 0.03) / 2, i ? 0.155 : -0.155], [i ? 0.05 : -0.05, 0, 0.05])),
    box(0.45, 0.07, 0.014, mint, [-0.09, TOP - 0.065, 0.165]),
    mat(lighten(mint, 0.45)),
  ];
}

/** 转角桌: an L; the short leg comes forward beside the seat, with a plant and a paper tray on it. */
function cornerDesk(): Part[] {
  const oak = '#dba96f';
  const leg = '#4b4e57';
  return [
    soft(0.78, 0.034, 0.4, 0.011, oak, [0, TOP - 0.017, 0]),
    soft(0.19, 0.034, 0.36, 0.011, oak, [-0.295, TOP - 0.0172, -0.35]),
    // The rounded inner corner.
    part(new THREE.CylinderGeometry(0.075, 0.075, 0.033, 3, 1, false), oak, [-0.19, TOP - 0.0172, -0.21], [0, Math.PI / 2, 0]),
    ...([[0.36, 0.16], [0.36, -0.16], [-0.36, 0.16], [-0.365, -0.5], [-0.225, -0.5]] as const).map(([x, z]) => box(0.026, TOP - 0.034, 0.026, leg, [x, (TOP - 0.034) / 2, z])),
    box(0.7, 0.024, 0.018, leg, [0, TOP - 0.05, 0.16]),
    // On the short leg: a tray with papers and a little pot.
    soft(0.12, 0.022, 0.1, 0.006, '#fbfbf9', [-0.3, TOP + 0.011, -0.33]),
    box(0.1, 0.012, 0.08, '#bfdbfe', [-0.3, TOP + 0.026, -0.33], [0, 0.12, 0]),
    part(new THREE.CylinderGeometry(0.03, 0.023, 0.045, 7), '#e58f6b', [-0.3, TOP + 0.022, -0.46]),
    ...[0, 1, 2, 3, 4].map(i => part(new THREE.OctahedronGeometry(0.03), i % 2 ? '#6bbf7a' : '#4fa564', [-0.3 + Math.sin(i * 1.257) * 0.02, TOP + 0.068, -0.46 + Math.cos(i * 1.257) * 0.02], [Math.cos(i * 1.257) * 0.6, 0, -Math.sin(i * 1.257) * 0.6], [0.45, 1.3, 0.45])),
    mat('#5b6472'),
  ];
}

/** 实木大桌: a thick walnut top on two chests, brass handles and a green leather pad. */
function solidDesk(): Part[] {
  const walnut = '#8f5c3b';
  const dark = shade(walnut, 0.72);
  const brass = '#e6b95a';
  return [
    soft(0.785, 0.046, 0.43, 0.017, walnut, [0, TOP - 0.023, 0]),
    box(0.76, 0.014, 0.405, dark, [0, TOP - 0.052, 0]),
    ...pair(s => [
      soft(0.2, TOP - 0.075, 0.37, 0.012, walnut, [s * 0.27, (TOP - 0.075) / 2 + 0.018, 0]),
      box(0.21, 0.02, 0.38, dark, [s * 0.27, 0.01, 0]),
      ...[0, 1].flatMap(i => [
        box(0.165, 0.12, 0.008, lighten(walnut, 0.12), [s * 0.27, 0.095 + i * 0.137, -0.187]),
        box(0.05, 0.012, 0.012, brass, [s * 0.27, 0.105 + i * 0.137, -0.196]),
        // Panels on the far side too: the desk is seen from there as well.
      ]),
      box(0.15, 0.24, 0.008, lighten(walnut, 0.12), [s * 0.27, 0.165, 0.187]),
    ]),
    box(0.36, 0.2, 0.014, dark, [0, TOP - 0.15, 0.15]),
    box(0.3, 0.14, 0.008, walnut, [0, TOP - 0.15, 0.16]),
    soft(0.48, 0.006, 0.2, 0.002, '#3f7a5c', [0.02, TOP + 0.002, -0.095]),
    ...pair(s => [box(0.018, 0.0085, 0.2, brass, [0.02 + s * 0.235, TOP + 0.0018, -0.095])]),
  ];
}

/** 升降桌: a white top on two telescopic columns, a panel with a green light, cables tidy in a tray. */
function standingDesk(): Part[] {
  const white = '#f7f8f8';
  const steel = '#9aa6b2';
  return [
    soft(0.78, 0.026, 0.41, 0.011, white, [0, TOP - 0.013, 0]),
    box(0.74, 0.006, 0.37, '#e0b27c', [0, TOP - 0.029, 0]),
    ...pair(s => [
      soft(0.07, 0.026, 0.4, 0.011, '#5b6570', [s * 0.29, 0.013, 0]),
      box(0.062, 0.18, 0.066, steel, [s * 0.29, 0.115, 0.01]),
      box(0.044, 0.17, 0.048, lighten(steel, 0.45), [s * 0.29, TOP - 0.115, 0.01]),
      soft(0.06, 0.02, 0.32, 0.008, '#5b6570', [s * 0.29, TOP - 0.042, 0]),
    ]),
    box(0.55, 0.03, 0.03, steel, [0, TOP - 0.05, 0.01]),
    soft(0.44, 0.035, 0.09, 0.012, '#5b6570', [0, TOP - 0.052, 0.13]),
    // The panel at the front edge.
    soft(0.11, 0.02, 0.02, 0.006, DARK, [0.2, TOP - 0.032, -0.2]),
    box(0.02, 0.008, 0.004, '#6fe08a', [0.225, TOP - 0.031, -0.2115]),
    box(0.03, 0.008, 0.004, '#cfe9ff', [0.18, TOP - 0.031, -0.2115]),
    mat('#9cc3e6', 0.5),
  ];
}

const BUILD: Record<GearShape, () => Part[]> = {
  'chair-cushion': cushionChair, 'chair-modern': modernChair, 'chair-ergonomic': ergonomicChair, 'chair-gaming': gamingChair,
  'monitor-dual': dual, 'monitor-dual-arm': dualArm, 'monitor-ultrawide': ultrawide, 'monitor-triple': triple,
  'desk-drawers': drawerDesk, 'desk-corner': cornerDesk, 'desk-solid-wood': solidDesk, 'desk-standing': standingDesk,
};

/** One piece of gear as one geometry with its colours in the corners (round things keep their round light). The caller owns it. */
export function gearGeometry(shape: GearShape): THREE.BufferGeometry {
  const parts = BUILD[shape]();
  const merged = mergeGeometries(parts, false);
  for (const p of parts) p.dispose();
  if (!merged) throw new Error('office3d: a piece of gear could not be merged');
  merged.computeBoundingSphere();
  return merged;
}
