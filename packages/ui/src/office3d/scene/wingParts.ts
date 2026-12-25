// Three.js geometry builders for the multi-level office wings (WU2): turns the pure RoomDressing
// list into vertex-coloured Part arrays merged by material (body, trim, board, glass, glow).
// No lights, no React, no new external assets.
import * as THREE from 'three';
import { mergeVertices } from 'three/examples/jsm/utils/BufferGeometryUtils.js';
import { mixHex } from '../logic/lighting.ts';
import { DESK_TOP, SEAT_TOP, type DressItem, type RoomDressing } from '../logic/roomDressing.ts';
import { C, T, WALL_H, box, placeMatrix, shape, times, type Part } from './instancing.ts';

/** Albedo colours added for the new rooms (sRGB); existing colours stay in instancing.ts `C`. */
export const WING = {
  collabRug: '#cfe3d0',
  loungeRug: '#f5c6d0',
  meetingCarpet: '#c3d3e6',
  terraceDeck: '#c99f74',
  deckSeam: '#b88f66',
  lobbyTileA: '#e9edf0',
  lobbyTileB: '#dde3e8',
  execCarpet: '#d9cfe8',
  mat: '#c9a27e',
  woodDark: '#c9a27e',
  sofaBlue: '#b9cfe4',
  sofaBlueDark: '#a3bdd6',
  leaf: '#8cc084',
  leafDark: '#6fae75',
  pot: '#e09a74',
  soil: '#8a6a50',
  umbrella: '#f7b267',
  cream: '#fff6ea',
  counter: '#f3e6d3',
  gold: '#e8c15a',
  glass: '#dfeef7',
} as const;

export const WING_FLOORS = [
  WING.collabRug,
  WING.loungeRug,
  WING.meetingCarpet,
  WING.terraceDeck,
  WING.lobbyTileA,
  WING.lobbyTileB,
  WING.execCarpet,
  WING.mat,
] as const;

/** Big rugs and carpets: a darker edge band RUG_EDGE wide and a lighter core, both from the rug's own colour. */
export const RUG_EDGE = 0.12;
export const RUG_EDGE_DARKEN = 0.14;
export const RUG_CORE_LIGHTEN = 0.4;
export const RUG_EDGE_TOP = 0.004;
export const RUG_CORE_Y = 0.006;
export const rugEdgeColor = (base: string): string => mixHex(base, C.machine, RUG_EDGE_DARKEN);
export const rugCoreColor = (base: string): string => mixHex(base, C.wallCap, RUG_CORE_LIGHTEN);

export const WING_DARK_EXEMPT = [WING.soil, WING.deckSeam, C.machine] as const;

/**
 * A box with bevelled edges and corners, 44 triangles. Every corner has the normals of the three sides it joins, so
 * the light runs round the bevel as if it were round: at these sizes (radius 0.002 to 0.02) it cannot be told from
 * three's RoundedBoxGeometry, which has 108 triangles for the same outline.
 */
export function roundedBox(w: number, h: number, d: number, radius: number): THREE.BufferGeometry {
  const r = Math.max(0.001, Math.min(radius, w / 2 - 0.001, h / 2 - 0.001, d / 2 - 0.001));
  const half = [w / 2, h / 2, d / 2];
  const position: number[] = [];
  const normal: number[] = [];
  /** The corner with these signs (-1 or 1 along x, y, z) as it lies on the side across `axis`. */
  const at = (signs: readonly number[], axis: number) => (((signs[0] + 1) * 2 + (signs[1] + 1) + (signs[2] + 1) / 2) * 3) + axis;
  const all: number[][] = [];
  for (const x of [-1, 1]) for (const y of [-1, 1]) for (const z of [-1, 1]) all.push([x, y, z]);
  for (const signs of all) {
    for (let axis = 0; axis < 3; axis++) {
      for (let k = 0; k < 3; k++) {
        position.push(signs[k] * (half[k] - (k === axis ? 0 : r)));
        normal.push(k === axis ? signs[k] : 0);
      }
    }
  }
  const index: number[] = [];
  /** A flat piece, turned so that it faces away from the middle of the box. */
  const add = (...corners: number[]) => {
    const p = corners.slice(0, 3).map(i => new THREE.Vector3().fromArray(position, i * 3));
    const out = p[1].clone().sub(p[0]).cross(p[2].clone().sub(p[0])).dot(p[0].clone().add(p[1]).add(p[2])) > 0;
    const c = out ? corners : [...corners].reverse();
    for (let i = 2; i < c.length; i++) index.push(c[0], c[i - 1], c[i]);
  };
  const signsWith = (values: Array<[number, number]>) => {
    const s = [0, 0, 0];
    for (const [axis, v] of values) s[axis] = v;
    return s;
  };
  for (let axis = 0; axis < 3; axis++) {
    const [u, v] = [(axis + 1) % 3, (axis + 2) % 3];
    for (const s of [-1, 1]) add(...[[-1, -1], [1, -1], [1, 1], [-1, 1]].map(([a, b]) => at(signsWith([[axis, s], [u, a], [v, b]]), axis)));
    // The edges along `axis`, between the sides across u and across v.
    for (const a of [-1, 1]) for (const b of [-1, 1]) {
      const [low, high] = [-1, 1].map(s => signsWith([[axis, s], [u, a], [v, b]]));
      add(at(low, u), at(high, u), at(high, v), at(low, v));
    }
  }
  for (const signs of all) add(at(signs, 0), at(signs, 1), at(signs, 2));
  const g = new THREE.BufferGeometry();
  g.setAttribute('position', new THREE.Float32BufferAttribute(position, 3));
  g.setAttribute('normal', new THREE.Float32BufferAttribute(normal, 3));
  // Never textured; merged with parts that have it.
  g.setAttribute('uv', new THREE.Float32BufferAttribute(new Float32Array(position.length / 3 * 2), 2));
  g.setIndex(index);
  return g;
}

function indexed(raw: THREE.BufferGeometry): THREE.BufferGeometry {
  const out = mergeVertices(raw);
  raw.dispose();
  return out;
}
const ico = (radius: number, detail = 0) => indexed(new THREE.IcosahedronGeometry(radius, detail));
/** A blossom or a string light: a few pixels, eight triangles. */
const octa = (radius: number) => indexed(new THREE.OctahedronGeometry(radius));

const bodyBox = (size: [number, number, number], at: THREE.Matrix4, color: string): Part =>
  box(size, at, color, { cast: true });

const bodyShape = (g: THREE.BufferGeometry, at: THREE.Matrix4, color: string): Part =>
  shape(g, at, color, { rough: 0.9, cast: true, receive: true });

const bodyRound = (size: [number, number, number], radius: number, at: THREE.Matrix4, color: string): Part =>
  bodyShape(roundedBox(size[0], size[1], size[2], radius), at, color);

const trimBox = (size: [number, number, number], at: THREE.Matrix4, color: string): Part =>
  box(size, at, color);

const trimShape = (g: THREE.BufferGeometry, at: THREE.Matrix4, color: string): Part =>
  shape(g, at, color, { rough: 0.9, receive: true });

const boardShape = (g: THREE.BufferGeometry, at: THREE.Matrix4, color: string): Part =>
  shape(g, at, color, { rough: 0.9 });

function floorColor(item: DressItem): string {
  if (item.area === 'collab') return WING.collabRug;
  if (item.area === 'loungeWing') return WING.loungeRug;
  if (item.area === 'meetingRoom') return WING.meetingCarpet;
  if (item.area === 'executive') return WING.execCarpet;
  if (item.area === 'hall') {
    if (item.variant === 1) return WING.execCarpet;
    if (item.variant === 2) return WING.meetingCarpet;
    return WING.loungeRug;
  }
  return WING.collabRug;
}

function partitionParts(W: number, D: number, toWorld: THREE.Matrix4, solid: Part[], glass: Part[]): void {
  const M = (local: THREE.Matrix4) => times(toWorld, local);
  solid.push(
    bodyBox([W, 0.3, D], M(T(0, 0.15, 0)), C.wall),
    trimBox([W, 0.03, D], M(T(0, 0.865, 0)), C.wallCap),
  );
  if (W >= D) {
    const gw = Math.max(0.01, W - 0.06);
    const gd = Math.min(0.02, D);
    glass.push(shape(new THREE.BoxGeometry(gw, 0.55, gd), M(T(0, 0.575, 0)), WING.glass, { rough: 0.3 }));
    const pw = Math.min(0.06, W);
    const off = Math.max(0, W / 2 - 0.03);
    solid.push(
      trimBox([pw, 0.88, D], M(T(-off, 0.44, 0)), C.frame),
      trimBox([pw, 0.88, D], M(T(off, 0.44, 0)), C.frame),
    );
  } else {
    const gw = Math.min(0.02, W);
    const gd = Math.max(0.01, D - 0.06);
    glass.push(shape(new THREE.BoxGeometry(gw, 0.55, gd), M(T(0, 0.575, 0)), WING.glass, { rough: 0.3 }));
    const pd = Math.min(0.06, D);
    const off = Math.max(0, D / 2 - 0.03);
    solid.push(
      trimBox([W, 0.88, pd], M(T(0, 0.44, -off)), C.frame),
      trimBox([W, 0.88, pd], M(T(0, 0.44, off)), C.frame),
    );
  }
}

/** Builds the solid and glass Parts for one DressItem in room space. */
export function itemParts(item: DressItem): { solid: Part[]; glass: Part[] } {
  const solid: Part[] = [];
  const glass: Part[] = [];
  if (item.kind === 'chair') return { solid, glass };

  const W = item.width;
  const D = item.depth;
  const H = item.height;
  const toWorld = placeMatrix(item.x, item.y, item.z, item.rotationY);
  const M = (local: THREE.Matrix4) => times(toWorld, local);

  switch (item.kind) {
    case 'floor': {
      if (item.surface === 'deck') {
        solid.push(bodyBox([W, 0.004, D], M(T(0, 0.004, 0)), WING.terraceDeck));
        for (let sx = -W / 2 + 0.4; sx < W / 2 - 0.05; sx += 0.4) {
          solid.push(bodyBox([0.02, 0.0045, D], M(T(sx, 0.0042, 0)), WING.deckSeam));
        }
      } else if (item.surface === 'tiles') {
        const step = 0.8;
        const flat = new THREE.Matrix4().makeRotationX(-Math.PI / 2);
        let ix = 0;
        for (let x0 = -W / 2; x0 < W / 2 - 1e-5; x0 += step, ix++) {
          const x1 = Math.min(W / 2, x0 + step);
          let iz = 0;
          for (let z0 = -D / 2; z0 < D / 2 - 1e-5; z0 += step, iz++) {
            const z1 = Math.min(D / 2, z0 + step);
            const col = (ix + iz) % 2 === 0 ? WING.lobbyTileA : WING.lobbyTileB;
            solid.push(bodyShape(
              new THREE.PlaneGeometry(x1 - x0, z1 - z0),
              M(times(T((x0 + x1) / 2, 0.004, (z0 + z1) / 2), flat)),
              col,
            ));
          }
        }
      } else {
        const base = floorColor(item);
        solid.push(bodyBox([W, 0.003, D], M(T(0, RUG_EDGE_TOP - 0.0015, 0)), rugEdgeColor(base)));
        if (W > 2 * RUG_EDGE + 0.1 && D > 2 * RUG_EDGE + 0.1) {
          const up = new THREE.Matrix4().makeRotationX(-Math.PI / 2);
          solid.push(bodyShape(new THREE.PlaneGeometry(W - 2 * RUG_EDGE, D - 2 * RUG_EDGE), M(times(T(0, RUG_CORE_Y, 0), up)), rugCoreColor(base)));
        }
      }
      break;
    }

    case 'doormat': {
      solid.push(bodyRound([W, 0.006, D], 0.002, M(T(0, 0.005, 0)), WING.mat));
      break;
    }

    case 'partition': {
      partitionParts(W, D, toWorld, solid, glass);
      break;
    }

    case 'notchWall': {
      if (item.variant === 0) {
        partitionParts(W, D, toWorld, solid, glass);
      } else {
        solid.push(
          bodyBox([W, WALL_H, D], M(T(0, WALL_H / 2, 0)), C.wall),
          trimBox([W, 0.03, D], M(T(0, WALL_H + 0.015, 0)), C.wallCap),
          trimBox([W, 0.05, 0.012], M(T(0, 0.025, D / 2 - 0.006)), C.skirting),
        );
      }
      break;
    }

    case 'wallArt': {
      solid.push(
        trimBox([W, H, 0.02], M(T(0, H / 2, -0.005)), C.frame),
        boardShape(new THREE.PlaneGeometry(0.3, 0.22), M(T(0, H / 2, 0.009)), item.variant === 0 ? C.note[1] : C.note[3]),
      );
      if (item.variant === 0) {
        solid.push(boardShape(new THREE.CircleGeometry(0.05, 8), M(T(0.05, H / 2 + 0.03, 0.012)), C.note[0]));
      } else {
        const tri = new THREE.CircleGeometry(0.07, 3);
        const rot = new THREE.Matrix4().makeRotationZ(Math.PI / 6);
        solid.push(boardShape(tri, M(times(T(-0.01, H / 2 - 0.02, 0.012), rot)), C.note[2]));
      }
      break;
    }

    case 'doorPlate': {
      const star = ico(0.03, 0);
      star.scale(1, 1, 0.35);
      solid.push(
        boardShape(new THREE.BoxGeometry(W, H, 0.016), M(T(0, H / 2, -0.007)), C.board),
        bodyShape(star, M(T(0, H / 2, 0.004)), WING.gold),
      );
      break;
    }

    case 'collabTable': {
      const legH = DESK_TOP - 0.04;
      solid.push(bodyRound([W, 0.04, D], 0.015, M(T(0, DESK_TOP - 0.02, 0)), C.wood));
      for (const sx of [-1, 1]) {
        for (const sz of [-1, 1]) {
          solid.push(bodyShape(
            new THREE.CylinderGeometry(0.02, 0.02, legH, 6),
            M(T(sx * (W / 2 - 0.06), legH / 2, sz * (D / 2 - 0.06))),
            C.wood,
          ));
        }
      }
      break;
    }

    case 'meetingTable': {
      const legH = DESK_TOP - 0.04;
      solid.push(bodyRound([W, 0.04, D], 0.015, M(T(0, DESK_TOP - 0.02, 0)), C.wood));
      for (const sz of [-1, 1]) {
        const pz = sz * (D / 3);
        solid.push(
          bodyBox([0.08, legH, 0.08], M(T(0, legH / 2, pz)), WING.woodDark),
          bodyBox([0.3, 0.02, 0.1], M(T(0, 0.01, pz)), WING.woodDark),
        );
      }
      break;
    }

    case 'tableProps': {
      const count = Math.max(1, Math.floor(item.variant / 2));
      if (W >= D) {
        const span = Math.max(0.1, W - 0.24);
        for (let i = 0; i < count; i++) {
          const t = count === 1 ? 0 : (i / (count - 1) - 0.5) * span;
          const z = (i % 2 === 0 ? 1 : -1) * Math.max(0, D / 2 - 0.13);
          solid.push(bodyBox([0.12, 0.006, 0.16], M(T(t, 0.003, z)), C.note[i % C.note.length]));
        }
      } else {
        const span = Math.max(0.1, D - 0.28);
        for (let i = 0; i < count; i++) {
          const t = count === 1 ? 0 : (i / (count - 1) - 0.5) * span;
          const x = (i % 2 === 0 ? 1 : -1) * Math.max(0, W / 2 - 0.13);
          solid.push(bodyBox([0.12, 0.006, 0.16], M(T(x, 0.003, t)), C.note[i % C.note.length]));
        }
      }
      const mx = Math.min(0.16, Math.max(0.06, W / 2 - 0.09));
      const mz = Math.min(0.12, Math.max(0.06, D / 2 - 0.09));
      solid.push(
        bodyShape(new THREE.CylinderGeometry(0.022, 0.022, 0.06, 6), M(T(-mx, 0.03, mz)), C.mug),
        bodyShape(new THREE.CylinderGeometry(0.022, 0.022, 0.06, 6), M(T(mx, 0.03, -mz)), C.mug),
        bodyShape(new THREE.CylinderGeometry(0.03, 0.025, 0.08, 6), M(T(0, 0.04, 0)), WING.pot),
        bodyShape(ico(0.018, 0), M(T(-0.02, 0.095, 0.005)), C.note[2]),
        bodyShape(ico(0.018, 0), M(T(0.02, 0.1, -0.005)), C.note[0]),
        bodyShape(ico(0.018, 0), M(T(0, 0.09, 0.02)), C.note[2]),
      );
      break;
    }

    case 'longSofa':
    case 'armchair':
    case 'waitingSofa': {
      const light = item.kind === 'longSofa' ? C.fabric : item.kind === 'armchair' ? C.note[2] : WING.sofaBlue;
      const dark = item.kind === 'waitingSofa' ? WING.sofaBlueDark : C.fabricDark;
      const seatTop = SEAT_TOP.sofa;
      const n = Math.max(1, Math.round(W / 0.52));
      const innerW = W - 0.16;
      const cw = innerW / n - 0.02;
      const cd = D - 0.14;
      solid.push(bodyBox([W, 0.12, D], M(T(0, 0.06, 0)), dark));
      for (let i = 0; i < n; i++) {
        const cx = -innerW / 2 + (i + 0.5) * (innerW / n);
        solid.push(bodyRound([cw, 0.06, cd], 0.015, M(T(cx, seatTop - 0.03, D / 2 - cd / 2)), light));
      }
      solid.push(bodyRound([W - 0.04, 0.26, 0.12], 0.02, M(T(0, seatTop - 0.03 + 0.13, -D / 2 + 0.06)), light));
      const armH = seatTop + 0.06;
      solid.push(
        bodyRound([0.08, armH, D], 0.015, M(T(-W / 2 + 0.04, armH / 2, 0)), dark),
        bodyRound([0.08, armH, D], 0.015, M(T(W / 2 - 0.04, armH / 2, 0)), dark),
      );
      if (W >= 1.0) {
        const px = W / 2 - 0.16;
        const pz = -D / 2 + 0.15;
        solid.push(
          bodyRound([0.16, 0.14, 0.06], 0.015, M(T(-px, seatTop + 0.07, pz)), C.note[2]),
          bodyRound([0.16, 0.14, 0.06], 0.015, M(T(px, seatTop + 0.07, pz)), C.note[1]),
        );
      }
      break;
    }

    case 'tv': {
      const sw = Math.min(0.76, W);
      const bz = -D / 2 + 0.05; // Its front stands clear of the wall's face, or the two flicker.
      solid.push(
        bodyBox([sw, 0.44, 0.04], M(T(0, 0.77, bz)), C.machine),
        boardShape(new THREE.PlaneGeometry(0.64, 0.32), M(T(0, 0.77, bz + 0.024)), C.note[1]),
        boardShape(new THREE.PlaneGeometry(0.4, 0.04), M(T(-0.04, 0.85, bz + 0.027)), C.note[0]),
        boardShape(new THREE.PlaneGeometry(0.4, 0.04), M(T(-0.04, 0.77, bz + 0.027)), C.note[3]),
        boardShape(new THREE.PlaneGeometry(0.4, 0.04), M(T(-0.04, 0.69, bz + 0.027)), C.boardWait),
      );
      break;
    }

    case 'roomBoard': {
      const footD = Math.min(0.12, D);
      solid.push(
        boardShape(new THREE.BoxGeometry(1.2, 0.6, 0.03), M(T(0, 0.8, 0.01)), C.board),
        trimBox([1.26, 0.66, 0.02], M(T(0, 0.8, -0.015)), C.boardEdge),
        trimBox([0.03, 0.5, 0.03], M(T(-0.55, 0.25, 0)), C.frame),
        trimBox([0.03, 0.5, 0.03], M(T(0.55, 0.25, 0)), C.frame),
        trimBox([0.03, 0.02, footD], M(T(-0.55, 0.01, 0)), C.frame),
        trimBox([0.03, 0.02, footD], M(T(0.55, 0.01, 0)), C.frame),
      );
      const notes: Array<[number, number, number]> = [[-0.4, 0.92, 0], [-0.15, 0.94, 1], [0.12, 0.9, 2], [-0.25, 0.72, 3], [0.28, 0.73, 0]];
      notes.forEach(([nx, ny, c], i) => {
        const tilt = new THREE.Matrix4().makeRotationZ((i % 2 ? 1 : -1) * 0.05);
        solid.push(boardShape(new THREE.PlaneGeometry(0.12, 0.12), M(times(T(nx, ny, 0.028), tilt)), C.note[c]));
      });
      // The back is a whiteboard too (the camera sees this side): a white face, three marker strokes, two notes.
      const back = new THREE.Matrix4().makeRotationY(Math.PI);
      solid.push(boardShape(new THREE.PlaneGeometry(1.2, 0.6), M(times(T(0, 0.8, -0.027), back)), C.board));
      const strokes: Array<[number, number, number, string]> = [[0.2, 0.95, 0.42, C.boardWait], [0.12, 0.87, 0.3, C.note[1]], [0.24, 0.79, 0.36, C.note[3]]];
      for (const [sx, sy, sw, col] of strokes) {
        solid.push(boardShape(new THREE.PlaneGeometry(sw, 0.025), M(times(T(sx, sy, -0.029), back)), col));
      }
      for (const [nx, ny, c] of [[-0.32, 0.9, 0], [-0.4, 0.7, 2]] as const) {
        solid.push(boardShape(new THREE.PlaneGeometry(0.12, 0.12), M(times(T(nx, ny, -0.029), back)), C.note[c]));
      }
      break;
    }

    case 'railing': {
      const count = Math.max(2, Math.ceil(W / 0.6) + 1);
      const span = Math.max(0, W - 0.04);
      for (let i = 0; i < count; i++) {
        const px = -span / 2 + (span * i) / (count - 1);
        solid.push(trimBox([0.04, 0.56, 0.04], M(T(px, 0.28, 0)), C.frame));
      }
      solid.push(
        bodyBox([W, 0.04, Math.min(0.06, D)], M(T(0, 0.58, 0)), C.wood),
        trimBox([W, 0.02, 0.02], M(T(0, 0.3, 0)), C.frame),
        trimBox([W, 0.006, 0.006], M(T(0, 0.66, 0)), C.machine),
      );
      break;
    }

    case 'planter': {
      solid.push(
        bodyBox([W, 0.28, D], M(T(0, 0.14, 0)), WING.woodDark),
        bodyBox([W - 0.06, 0.01, D - 0.06], M(T(0, 0.28, 0)), WING.soil),
      );
      const k = Math.max(1, Math.round(W / 0.4));
      const r = Math.min(0.15, D / 2 - 0.02, W / (2 * k));
      for (let i = 0; i < k; i++) {
        const bx = -W / 2 + (W * (i + 0.5)) / k;
        solid.push(
          bodyShape(ico(r, 1), M(T(bx, 0.38, 0)), i % 2 === 0 ? WING.leaf : WING.leafDark),
          bodyShape(octa(0.032), M(T(bx - 0.05, 0.5, 0.04)), C.note[2]),
          bodyShape(octa(0.032), M(T(bx + 0.05, 0.5, -0.04)), C.note[0]),
        );
      }
      break;
    }

    case 'umbrellaTable': {
      solid.push(
        bodyShape(new THREE.CylinderGeometry(0.24, 0.24, 0.03, 10), M(T(0, 0.385, 0)), C.wood),
        bodyShape(new THREE.CylinderGeometry(0.16, 0.16, 0.03, 10), M(T(0, 0.015, 0)), WING.woodDark),
        trimShape(new THREE.CylinderGeometry(0.02, 0.02, 1.22, 6), M(T(0, 0.61, 0)), C.frame),
        bodyShape(new THREE.ConeGeometry(0.55, 0.22, 8, 1, true), M(T(0, 1.11, 0)), WING.umbrella),
        bodyShape(ico(0.03, 0), M(T(0, 1.22, 0)), WING.cream),
      );
      break;
    }

    case 'bench': {
      const seatTop = SEAT_TOP.bench;
      const seatD = D - 0.08;
      const legH = seatTop - 0.04;
      solid.push(
        bodyRound([W, 0.04, seatD], 0.012, M(T(0, seatTop - 0.02, D / 2 - seatD / 2)), C.wood),
        bodyBox([W, 0.16, 0.04], M(T(0, 0.34, -D / 2 + 0.02)), C.wood),
      );
      for (const sx of [-1, 1]) {
        for (const sz of [-1, 1]) {
          solid.push(bodyBox([0.04, legH, 0.04], M(T(sx * (W / 2 - 0.06), legH / 2, sz * (D / 2 - 0.06))), WING.woodDark));
        }
      }
      const n = Math.max(1, Math.round(W / 0.52));
      for (let i = 0; i < n; i++) {
        const cx = -W / 2 + (W * (i + 0.5)) / n;
        solid.push(bodyRound([0.36, 0.12, 0.04], 0.012, M(T(cx, seatTop + 0.06, -D / 2 + 0.08)), C.note[i % C.note.length]));
      }
      break;
    }

    case 'reception': {
      solid.push(
        bodyRound([W, 0.42, D - 0.008], 0.02, M(T(0, 0.21, -0.004)), WING.counter),
        bodyBox([W, 0.03, D], M(T(0, 0.435, 0)), C.wood),
        // Stands 8 mm out of the counter: in one plane with it the two would flicker in stripes.
        bodyBox([W - 0.1, 0.06, 0.016], M(T(0, 0.3, D / 2 - 0.008)), WING.umbrella),
        bodyShape(ico(0.03, 0), M(T(W / 2 - 0.15, 0.47, D / 2 - 0.1)), WING.gold),
        bodyShape(new THREE.CylinderGeometry(0.015, 0.015, 0.14, 6), M(T(W / 2 - 0.12, 0.52, -D / 2 + 0.1)), WING.gold),
      );
      break;
    }

    case 'nameplate': {
      solid.push(
        bodyBox([W, 0.06, D], M(T(0, 0.03, 0)), WING.woodDark),
        bodyBox([W - 0.04, 0.9, 0.05], M(T(0, 0.53, 0)), C.wall),
        bodyShape(ico(0.05, 0), M(T(0, 0.9, 0)), WING.gold),
      );
      break;
    }

    case 'shopCounter': {
      solid.push(
        bodyRound([W, 0.4, D], 0.02, M(T(0, 0.2, 0)), C.wood),
        bodyBox([W, 0.03, D], M(T(0, 0.415, 0)), WING.counter),
        trimBox([0.03, 0.55, 0.03], M(T(-W / 2 + 0.025, 0.705, -D / 2 + 0.025)), C.frame),
        trimBox([0.03, 0.55, 0.03], M(T(W / 2 - 0.025, 0.705, -D / 2 + 0.025)), C.frame),
      );
      const sw = W / 4;
      for (let i = 0; i < 4; i++) {
        const ax = -W / 2 + sw * (i + 0.5);
        solid.push(bodyBox([sw, 0.03, D], M(T(ax, 0.965, 0)), i % 2 === 0 ? WING.umbrella : WING.cream));
      }
      for (const [gx, col] of [[-0.12, C.note[2]], [0.12, C.note[1]]] as const) {
        solid.push(
          bodyBox([0.08, 0.08, 0.08], M(T(gx, 0.47, 0.04)), col),
          bodyBox([0.084, 0.01, 0.084], M(T(gx, 0.47, 0.04)), WING.gold),
        );
      }
      break;
    }

    case 'execDesk': {
      const legH = DESK_TOP - 0.04;
      solid.push(
        bodyRound([W, 0.04, D], 0.015, M(T(0, DESK_TOP - 0.02, 0)), C.wood),
        bodyBox([0.04, legH, D - 0.04], M(T(-W / 2 + 0.02, legH / 2, 0)), WING.woodDark),
        bodyBox([0.04, legH, D - 0.04], M(T(W / 2 - 0.02, legH / 2, 0)), WING.woodDark),
        bodyBox([W - 0.08, 0.2, 0.02], M(T(0, DESK_TOP - 0.14, -D / 2 + 0.02)), WING.woodDark),
        bodyShape(new THREE.CylinderGeometry(0.015, 0.015, 0.16, 6), M(T(-W / 2 + 0.1, DESK_TOP + 0.08, -D / 2 + 0.1)), WING.gold),
        bodyBox([0.16, 0.05, 0.03], M(T(0.18, DESK_TOP + 0.025, D / 2 - 0.06)), C.note[0]),
      );
      break;
    }

    case 'bookcase': {
      solid.push(
        bodyBox([0.02, 0.9, D], M(T(-W / 2 + 0.01, 0.45, 0)), WING.woodDark),
        bodyBox([0.02, 0.9, D], M(T(W / 2 - 0.01, 0.45, 0)), WING.woodDark),
        bodyBox([W, 0.02, D], M(T(0, 0.01, 0)), WING.woodDark),
        bodyBox([W, 0.02, D], M(T(0, 0.3, 0)), WING.woodDark),
        bodyBox([W, 0.02, D], M(T(0, 0.6, 0)), WING.woodDark),
        bodyBox([W, 0.02, D], M(T(0, 0.91, 0)), WING.woodDark),
        bodyBox([W, 0.9, 0.01], M(T(0, 0.45, -D / 2 + 0.005)), C.wood),
      );
      const bookCols = [C.note[0], C.note[1], C.note[2], C.note[3], WING.umbrella];
      const heights = [0.18, 0.21, 0.24];
      const bw = 0.035;
      const bd = D * 0.7;
      const inner = W - 0.06;
      const perShelf = Math.max(1, Math.floor(inner / (bw + 0.025)));
      const step = inner / perShelf;
      let idx = 0;
      for (const y0 of [0.02, 0.31, 0.61]) {
        for (let i = 0; i < perShelf; i++) {
          const bh = heights[idx % heights.length];
          const col = bookCols[idx % bookCols.length];
          const bx = -inner / 2 + (i + 0.5) * step;
          solid.push(bodyBox([bw, bh, bd], M(T(bx, y0 + bh / 2, 0.01)), col));
          idx++;
        }
      }
      break;
    }

    case 'plant': {
      solid.push(bodyShape(new THREE.CylinderGeometry(0.13, 0.13, 0.01, 10), M(T(0, 0.005, 0)), WING.pot));
      break;
    }
  }

  return { solid, glass };
}

/** All opaque wing parts for a room (merged into at most 3 draw calls: body, trim, board). */
export function wingSolidParts(dressing: RoomDressing): Part[] {
  const out: Part[] = [];
  for (const item of dressing.items) {
    const { solid, glass } = itemParts(item);
    out.push(...solid);
    for (const g of glass) g.geometry.dispose();
  }
  return out;
}

/** All translucent partition glass panes for a room. */
export function wingGlassParts(dressing: RoomDressing): Part[] {
  const out: Part[] = [];
  for (const item of dressing.items) {
    const { solid, glass } = itemParts(item);
    out.push(...glass);
    for (const s of solid) s.geometry.dispose();
  }
  return out;
}

/** All emissive string-light and desk-lamp bulbs for the new wings. */
export function wingGlowParts(dressing: RoomDressing): Part[] {
  return dressing.glows.map(g =>
    shape(octa(g.radius), T(g.x, g.y, g.z), C.bulb, {
      rough: 0.4,
      emissive: C.bulb,
      emissiveIntensity: 0.15,
    }),
  );
}
