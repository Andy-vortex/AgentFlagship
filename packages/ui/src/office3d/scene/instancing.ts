// Rendering base of the office: the room is drawn with few draw calls. Every static piece of furniture
// is an InstancedMesh per model and primitive (all desks share one draw call per primitive of the desk
// model, and so on); the simple shapes drawn here (walls, chairs, mugs, the sofa...) are merged into a
// few vertex-coloured geometries, one per material; the screens are one instanced plane with a colour
// and a glow strength per desk. No React here: scene/InstancedFurniture.tsx mounts these batches, and
// test/office3d/instancing.test.ts covers the pure parts and the freeing of everything built here.
import * as THREE from 'three';
import { mergeGeometries } from 'three/examples/jsm/utils/BufferGeometryUtils.js';
import { FURNITURE_MODELS, type Placement } from '../logic/furniture.ts';
import type { DeskGear, GearShape } from '../logic/gear.ts';
import { deskProps, SEAT_Y, type DeskPlace, type DeskSlot, type RoomPlan, type Vec2 } from '../logic/layout.ts';
import { mixHex } from '../logic/lighting.ts';
import { approach } from '../logic/motion.ts';
import type { ScreenTone } from '../logic/members.ts';
import type { Bounds } from '../logic/officePlan.ts';
import { isPlant } from '../logic/plants.ts';
import { arrangeFacing, drawFacing } from './facing.ts';
import { screenFaces } from './gearScreens.ts';
import { leanGeometry } from './leanMesh.ts';
import { GLOW_ATTRIBUTE, litMaterial, screenMaterial } from './materials.ts';
import { hideDownFaces, wholeShadow } from './unseen.ts';

export const WALL_H = 1.25;
export const WALL_T = 0.08;
export const SLAB_T = 0.14;
export const DESK_TOP = 0.384;

/** Albedo colours (sRGB). Measured against the rendered pixels in the screenshot report. */
export const C = {
  floor: '#ead8bd',
  floorSeam: '#dcc6a6',
  slabEdge: '#f4efe8',
  wall: '#f5f2ed',
  skirting: '#e9e2d8',
  wallCap: '#ffffff',
  frame: '#ffffff',
  door: '#d9c4a6',
  doorKnob: '#b9a58e',
  /** The opening behind the door leaf (block WU6b), seen while the leaf swings open. */
  doorway: '#4a4038',
  fabric: '#cdd6cf',
  fabricDark: '#b9c4bc',
  wood: '#d8c3a5',
  chair: '#5b6472',
  chairSeat: '#eceef1',
  board: '#fffdf8',
  boardEdge: '#e4d6c0',
  boardWait: '#f0a94a',
  note: ['#fde68a', '#bfdbfe', '#fecdd3', '#bbf7d0'],
  mug: '#f8fafc',
  bulb: '#ffe2b0',
  machine: '#3f4652',
  spout: '#2b3038',
} as const;

// ---------------------------------------------------------------------------------------------------
// Screens

/** The screen states are the member screen tones of logic/members.ts (`screenToneFor`). */
export type ScreenState = ScreenTone;

/** What one desk's screen shows: its colour (sRGB) and how strongly it glows. */
export interface ScreenLook {
  color: string;
  intensity: number;
}

/**
 * Every state is a colour and a glow of the one instanced screen face, so a new state costs no draw
 * call. `brand` mixes the member's colour into white; the others ignore it. Colour only supports the
 * icon and word on the name tag, it never carries the state alone.
 */
const SCREEN_LOOK: Record<ScreenState, { tint: number; intensity: number; base: string }> = {
  brand: { tint: 0.32, intensity: 1.6, base: '#ffffff' },
  blue: { tint: 0, intensity: 1.2, base: '#3b82f6' },
  amber: { tint: 0, intensity: 1.2, base: '#f59e0b' },
  red: { tint: 0, intensity: 1.3, base: '#ef4444' },
  dim: { tint: 0, intensity: 0.28, base: '#9aa9ba' },
  off: { tint: 0, intensity: 0, base: '#2b313b' },
};

/** The screen of a desk: lit and tinted with the member's colour, lit in a state colour, dimmed, or dark. */
export function screenLook(screen: ScreenState, brandColor: string): ScreenLook {
  const look = SCREEN_LOOK[screen];
  return { color: look.tint > 0 ? mixHex(look.base, brandColor, look.tint) : look.base, intensity: look.intensity };
}

// ---------------------------------------------------------------------------------------------------
// Placements

const Y_AXIS = new THREE.Vector3(0, 1, 0);

/** Translation, then a turn around y, then a uniform scale (the order of a three.js group). */
export function placeMatrix(x: number, y: number, z: number, rotationY = 0, scale = 1): THREE.Matrix4 {
  return new THREE.Matrix4().compose(
    new THREE.Vector3(x, y, z),
    new THREE.Quaternion().setFromAxisAngle(Y_AXIS, rotationY),
    new THREE.Vector3(scale, scale, scale),
  );
}

export function times(a: THREE.Matrix4, b: THREE.Matrix4): THREE.Matrix4 {
  return new THREE.Matrix4().multiplyMatrices(a, b);
}

export interface PieceView {
  id: string;
  model: string;
  at: Placement;
  scale: number;
}

/** All instances of one model that share the same shadow setting. */
export interface ModelBatchSpec {
  key: string;
  model: string;
  /** Casts a shadow (only people, desks, screens and floor-standing furniture do). */
  cast: boolean;
  /** A small thing on a desk, hidden when the camera is far away. */
  small: boolean;
  matrices: THREE.Matrix4[];
}

export interface RoomInstances {
  models: ModelBatchSpec[];
  /** One chair per desk. */
  chairs: THREE.Matrix4[];
  /** Whose desk each of `chairs` is at; null: nobody's. */
  chairOf: (DeskPlace | null)[];
  /** Mugs on desks (hidden from far away) and elsewhere in the room. */
  deskMugs: THREE.Matrix4[];
  roomMugs: THREE.Matrix4[];
  /** Lamp bulbs, scaled to their radius. */
  bulbs: THREE.Matrix4[];
  /** The screen faces: one per desk, in the order of `desks`, or as many as the member's own screens have. */
  screens: THREE.Matrix4[];
  /** Which desk each of `screens` belongs to (the empty desks count on after `desks`, then the offices). */
  screenOf: number[];
  /** The members' own chairs, screens and desks (block U12c), which stand in place of the usual ones. */
  gear: GearPlace[];
}

/** What a member with an office of their own (L6) has in it: chair, screens and desk. */
export interface OfficeGear { chair: THREE.Matrix4; desk: THREE.Matrix4; gear: DeskGear }

/** One piece of a member's own desk equipment. */
export interface GearPlace { shape: GearShape; matrix: THREE.Matrix4; /** A chair at a desk of the hall: it rolls. */ chairOf?: DeskPlace }
/** How far in front of the desk's middle its chair stands: pushed in, somebody on it, rolled back. */
export const CHAIR_AT = { in: 0.34, seat: 0.5, back: 0.76 } as const;
export type ChairPlace = keyof typeof CHAIR_AT;

/** Where a chair that is drawn at `chair` stands at `desk`; null: on the way from one place to another. */
export function chairPlace(chair: THREE.Matrix4, desk: Vec2): ChairPlace | null {
  const away = Math.hypot(chair.elements[12] - desk.x, chair.elements[14] - desk.z);
  return (Object.keys(CHAIR_AT) as ChairPlace[]).find(k => Math.abs(CHAIR_AT[k] - away) < 1e-3) ?? null;
}

/** A chair that moves no further than this rolls; anything else is another chair in its place. */
const ROLL_MAX = 0.6;

/** Whether somebody at `at` stands, or passes, where the chair of `desk` is or rolls: in front of the desk, no further aside than half a chair and themselves. */
export function inChairsWay(at: Vec2, desk: Vec2): boolean {
  const away = Math.abs(at.z - desk.z);
  return Math.abs(at.x - desk.x) < 0.3 && away > 0.2 && away < 1.1;
}

/** Moves the chairs drawn (`shown`, changed in place) a step of `dt` seconds towards `wanted`. True while one still rolls, or waits for `blocked` to let it. */
export function rollChairs(shown: THREE.Matrix4[], wanted: readonly THREE.Matrix4[], dt: number, blocked: (i: number) => boolean = () => false): boolean {
  let rolling = false;
  if (shown.length !== wanted.length) shown.splice(0, shown.length, ...wanted.map(m => m.clone()));
  for (let i = 0; i < wanted.length; i++) {
    const a = shown[i].elements;
    const b = wanted[i].elements;
    const left = Math.hypot(b[12] - a[12], b[14] - a[14]);
    const sameTurn = Math.abs(b[0] - a[0]) < 1e-6 && Math.abs(b[2] - a[2]) < 1e-6;
    if (left < 0.004 || left > ROLL_MAX || !sameTurn) {
      shown[i].copy(wanted[i]);
      continue;
    }
    rolling = true;
    if (blocked(i)) continue;
    a[12] = approach(a[12], b[12], 0.9995, dt);
    a[14] = approach(a[14], b[14], 0.9995, dt);
  }
  return rolling;
}

/** Desk-top things that do not cast shadows; keyboard, mouse and mugs also disappear from far away. */
const DESK_SMALL = new Set<string>([FURNITURE_MODELS.computerKeyboard, FURNITURE_MODELS.computerMouse]);
/** Optional pieces too small to cast a shadow worth a draw call. */
const FLAT_PIECES = new Set<string>([FURNITURE_MODELS.books]);

/**
 * Built-in models placed directly by `roomInstances` (desk set, desk props and the room's own pieces).
 * Exported so tests derive scene-used models from this table rather than maintaining a hand-copied list.
 */
export const ROOM_BUILTIN_MODELS = {
  desk: FURNITURE_MODELS.desk,
  computerScreen: FURNITURE_MODELS.computerScreen,
  computerKeyboard: FURNITURE_MODELS.computerKeyboard,
  computerMouse: FURNITURE_MODELS.computerMouse,
  laptop: FURNITURE_MODELS.laptop,
  books: FURNITURE_MODELS.books,
  plantSmall2: FURNITURE_MODELS.plantSmall2,
  lampRoundTable: FURNITURE_MODELS.lampRoundTable,
  kitchenBar: FURNITURE_MODELS.kitchenBar,
  rugRounded: FURNITURE_MODELS.rugRounded,
  lampRoundFloor: FURNITURE_MODELS.lampRoundFloor,
} as const;

/**
 * Where every instance goes, for the room `plan` with these desks and optional pieces. Transforms are
 * the ones the room used when every piece was its own mesh (each desk is turned so the person sits on
 * its +z side; the screen group is turned back towards the person).
 */
export function roomInstances(
  plan: RoomPlan,
  desks: readonly DeskPlace[],
  pieces: readonly PieceView[],
  extra: { emptyDesks?: readonly DeskSlot[]; chairs?: readonly THREE.Matrix4[]; gear?: ReadonlyMap<string, DeskGear>; offices?: readonly OfficeGear[] } = {},
): RoomInstances {
  const byKey = new Map<string, ModelBatchSpec>();
  const add = (model: string, matrix: THREE.Matrix4, cast: boolean) => {
    const small = DESK_SMALL.has(model) && !cast;
    const key = `${model}|${cast ? 'cast' : 'flat'}${small ? '|small' : ''}`;
    let spec = byKey.get(key);
    if (!spec) {
      spec = { key, model, cast, small, matrices: [] };
      byKey.set(key, spec);
    }
    spec.matrices.push(matrix);
  };
  const out: RoomInstances = { models: [], chairs: [], chairOf: [], deskMugs: [], roomMugs: [], bulbs: [], screens: [], screenOf: [], gear: [] };
  const M = ROOM_BUILTIN_MODELS;

  const ownScreens = (shape: GearShape, desk: THREE.Matrix4, look: number) => {
    out.gear.push({ shape, matrix: desk });
    for (const f of screenFaces(shape)) {
      out.screens.push(times(times(desk, placeMatrix(...f.at, f.yaw)), new THREE.Matrix4().makeScale(f.w / SCREEN_FACE.w, f.h / SCREEN_FACE.h, 1)));
      out.screenOf.push(look);
    }
  };
  desks.forEach((desk, i) => {
    const d = placeMatrix(desk.x, 0, desk.z, Math.PI);
    const own = extra.gear?.get(desk.memberId);
    if (own?.deskset) out.gear.push({ shape: own.deskset, matrix: d });
    else add(M.desk, d, true);
    if (own?.monitor) ownScreens(own.monitor, d, i);
    else {
      const screen = times(d, placeMatrix(0, DESK_TOP, 0.07, Math.PI));
      add(M.computerScreen, screen, true);
      // Just in front of the display face of the model (its +z side), facing the person and the viewer.
      out.screens.push(times(screen, placeMatrix(0, 0.185, 0.054)));
      out.screenOf.push(i);
    }
    add(M.computerKeyboard, times(d, placeMatrix(0, DESK_TOP, -0.12, Math.PI)), false);
    add(M.computerMouse, times(d, placeMatrix(0.22, DESK_TOP, -0.12, Math.PI)), false);
    // Wide screens need the back of the desk for themselves: only the mug stays in front of them.
    const props = own?.monitor ? deskProps(desk.memberId).filter(p => p === 'mug') : deskProps(desk.memberId);
    if (props.includes('laptop')) add(M.laptop, times(d, placeMatrix(-0.25, DESK_TOP, 0, Math.PI + 0.35)), false);
    if (props.includes('books')) add(M.books, times(d, placeMatrix(0.27, DESK_TOP, 0.12, 0.3)), false);
    if (props.includes('plant')) add(M.plantSmall2, times(d, placeMatrix(-0.28, DESK_TOP, 0.13, 0, 1.1)), false);
    if (props.includes('mug')) out.deskMugs.push(times(d, placeMatrix(-0.24, DESK_TOP, -0.08)));
    if (props.includes('tableLamp')) {
      add(M.lampRoundTable, times(d, placeMatrix(0.28, DESK_TOP, 0.13, 0, 0.8)), false);
      out.bulbs.push(times(d, placeMatrix(0.28, DESK_TOP + 0.2, 0.13, 0, 0.03)));
    }
    // Whoever comes in a wheelchair needs neither the office's chair nor one they bought.
    if (!desk.ownSeat) {
      // The chair of an empty desk is pushed in; rolled back, there is room to stand between it and the desk.
      const seat = times(d, placeMatrix(0, 0, -(desk.chairBack ? CHAIR_AT.back : desk.occupied ? CHAIR_AT.seat : CHAIR_AT.in)));
      if (own?.chair) out.gear.push({ shape: own.chair, matrix: seat, chairOf: desk });
      else {
        out.chairs.push(seat);
        out.chairOf.push(desk);
      }
    }
  });

  (extra.emptyDesks ?? []).forEach((desk, i) => {
    const d = placeMatrix(desk.x, 0, desk.z, Math.PI);
    add(M.desk, d, true);
    const screen = times(d, placeMatrix(0, DESK_TOP, 0.07, Math.PI));
    add(M.computerScreen, screen, true);
    out.screens.push(times(screen, placeMatrix(0, 0.185, 0.054)));
    out.screenOf.push(desks.length + i);
    out.chairs.push(times(d, placeMatrix(0, 0, -CHAIR_AT.in)));
  });
  (extra.offices ?? []).forEach((o, i) => {
    if (o.gear.chair) out.gear.push({ shape: o.gear.chair, matrix: o.chair });
    if (o.gear.deskset) out.gear.push({ shape: o.gear.deskset, matrix: o.desk });
    if (o.gear.monitor) ownScreens(o.gear.monitor, o.desk, desks.length + (extra.emptyDesks?.length ?? 0) + i);
  });
  if (extra.chairs && extra.chairs.length > 0) out.chairs.push(...extra.chairs);

  const bar = placeMatrix(plan.bar.x, 0, plan.bar.z, Math.PI / 2);
  add(M.kitchenBar, bar, true);
  out.roomMugs.push(times(bar, placeMatrix(0.06, 0.42, 0.03)), times(bar, placeMatrix(0.13, 0.42, -0.02)));
  // The rug lies on the floor: its shadow would fall under itself.
  add(M.rugRounded, placeMatrix(plan.rug.x, 0.002, plan.rug.z), false);
  out.roomMugs.push(placeMatrix(plan.table.x + 0.14, 0.17, plan.table.z + 0.04));
  add(M.lampRoundFloor, placeMatrix(plan.floorLamp.x, 0, plan.floorLamp.z), true);
  out.bulbs.push(placeMatrix(plan.floorLamp.x, 0.79, plan.floorLamp.z, 0, 0.045));
  plan.plants.forEach((p, i) => add(M.plantSmall2, placeMatrix(p.x, 0, p.z, i * 1.3, 3.2), true));
  for (const p of pieces) {
    add(p.model, placeMatrix(p.at.x, p.at.y, p.at.z, (p.at.rotationY * Math.PI) / 180, p.scale), !FLAT_PIECES.has(p.model));
  }
  out.models = [...byKey.values()];
  return out;
}

/** From farther than this many default distances, keyboards, mice and desk mugs are not drawn. */
export const FAR_FACTOR = 1.3;

export function smallPropsVisible(cameraDistance: number, defaultDistance: number): boolean {
  return !(defaultDistance > 0 && cameraDistance > FAR_FACTOR * defaultDistance);
}

// ---------------------------------------------------------------------------------------------------
// Simple shapes, merged by material

/** One simple shape, already placed in the space of its batch. */
export interface Part {
  geometry: THREE.BufferGeometry;
  color: string;
  roughness: number;
  cast: boolean;
  receive: boolean;
  emissive?: string;
  emissiveIntensity?: number;
}

/** Parts with the same material and shadow settings, merged into one vertex-coloured geometry. */
export interface MergedGroup {
  key: string;
  geometry: THREE.BufferGeometry;
  roughness: number;
  cast: boolean;
  receive: boolean;
  emissive: string;
  emissiveIntensity: number;
}

function placed(geometry: THREE.BufferGeometry, matrix: THREE.Matrix4): THREE.BufferGeometry {
  return geometry.applyMatrix4(matrix);
}

/** A box as the room drew it: rough 0.9, receives shadows unless told otherwise. */
export function box(size: [number, number, number], at: THREE.Matrix4, color: string, o: { rough?: number; cast?: boolean; receive?: boolean } = {}): Part {
  return {
    geometry: placed(new THREE.BoxGeometry(...size), at), color,
    roughness: o.rough ?? 0.9, cast: o.cast ?? false, receive: o.receive ?? true,
  };
}

/** A flat face; planes, spheres and cylinders as meshes default to no shadows and roughness 1. */
export function shape(geometry: THREE.BufferGeometry, at: THREE.Matrix4, color: string, o: { rough?: number; cast?: boolean; receive?: boolean; emissive?: string; emissiveIntensity?: number } = {}): Part {
  return {
    geometry: placed(geometry, at), color, roughness: o.rough ?? 1, cast: o.cast ?? false, receive: o.receive ?? false,
    emissive: o.emissive, emissiveIntensity: o.emissiveIntensity,
  };
}

/** Whether a wheelchair stands where this chair or stool would (logic/wheelRoom.ts). */
export const isTaken = (seat: Vec2, taken: readonly Vec2[]): boolean => taken.some(t => Math.hypot(t.x - seat.x, t.z - seat.z) < 0.12);

export const T = (x: number, y: number, z: number) => placeMatrix(x, y, z);

/**
 * Merges parts by material (roughness, emissive) and shadow settings. Colours go into a vertex
 * attribute, so one group is one draw call whatever its colours. The source geometries are freed.
 */
export function mergeParts(parts: readonly Part[]): MergedGroup[] {
  const groups = new Map<string, { parts: Part[]; first: Part }>();
  for (const p of parts) {
    const key = [p.roughness, p.cast ? 'c' : '-', p.receive ? 'r' : '-', p.emissive ?? '', p.emissiveIntensity ?? 0].join('|');
    const g = groups.get(key);
    if (g) g.parts.push(p);
    else groups.set(key, { parts: [p], first: p });
  }
  const color = new THREE.Color();
  const out: MergedGroup[] = [];
  for (const [key, { parts: list, first }] of groups) {
    const sources = list.map(p => {
      const g = p.geometry;
      const n = g.getAttribute('position').count;
      const colors = new Float32Array(n * 3);
      color.set(p.color);
      for (let i = 0; i < n; i++) color.toArray(colors, i * 3);
      g.setAttribute('color', new THREE.BufferAttribute(colors, 3));
      return g;
    });
    const merged = mergeGeometries(sources, false);
    for (const s of sources) s.dispose();
    if (!merged) throw new Error('office3d: parts could not be merged');
    out.push({
      key, geometry: merged, roughness: first.roughness, cast: first.cast, receive: first.receive,
      emissive: first.emissive ?? '#000000', emissiveIntensity: first.emissiveIntensity ?? 0,
    });
  }
  return out;
}

/** Walls, slab, window frames, door, board, sofa, low table, stools (but those `taken` by a wheelchair) and the coffee machine. */
export function shellParts(plan: RoomPlan, footprint?: readonly Bounds[], taken: readonly Vec2[] = []): Part[] {
  const d = plan.halfD * 2;
  const backZ = -plan.halfD;
  const leftX = -plan.halfW;
  const face = backZ + WALL_T / 2 + 0.006;
  const rects: readonly Bounds[] = footprint && footprint.length > 0
    ? footprint
    : [{ minX: -plan.halfW, maxX: plan.halfW, minZ: -plan.halfD, maxZ: plan.halfD }];
  const slabs: Part[] = rects.map((r, i) => {
    const touches = (edge: 'minX' | 'maxX' | 'minZ' | 'maxZ') => rects.some((o, j) => {
      if (i === j) return false;
      if (edge === 'minX') return Math.abs(o.maxX - r.minX) < 1e-6 && o.maxZ > r.minZ + 1e-6 && o.minZ < r.maxZ - 1e-6;
      if (edge === 'maxX') return Math.abs(o.minX - r.maxX) < 1e-6 && o.maxZ > r.minZ + 1e-6 && o.minZ < r.maxZ - 1e-6;
      if (edge === 'minZ') return Math.abs(o.maxZ - r.minZ) < 1e-6 && o.maxX > r.minX + 1e-6 && o.minX < r.maxX - 1e-6;
      return Math.abs(o.minZ - r.maxZ) < 1e-6 && o.maxX > r.minX + 1e-6 && o.minX < r.maxX - 1e-6;
    });
    const padL = touches('minX') ? 0 : 0.06;
    const padR = touches('maxX') ? 0 : 0.06;
    const padB = touches('minZ') ? 0 : 0.06;
    const padF = touches('maxZ') ? 0 : 0.06;
    const sx = (r.maxX - r.minX) + padL + padR;
    const sz = (r.maxZ - r.minZ) + padB + padF;
    const cx = (r.minX + r.maxX + padR - padL) / 2;
    const cz = (r.minZ + r.maxZ + padF - padB) / 2;
    return box([sx, SLAB_T, sz], T(cx, -SLAB_T / 2 - 0.001, cz), C.slabEdge);
  });
  const backSpans: Array<[number, number]> = [];
  for (const r of rects.filter(x => Math.abs(x.minZ - backZ) < 1e-6).sort((a, b) => a.minX - b.minX)) {
    const last = backSpans[backSpans.length - 1];
    if (last && r.minX <= last[1] + 1e-6) last[1] = Math.max(last[1], r.maxX);
    else backSpans.push([r.minX, r.maxX]);
  }
  const parts: Part[] = [
    // Floor slab, the back and the left wall with a skirting board and a white cap.
    ...slabs,
    ...backSpans.map(([x0, x1]) => box([(x1 - x0) + WALL_T, WALL_H, WALL_T], T((x0 + x1) / 2, WALL_H / 2, backZ), C.wall, { cast: true })),
    box([WALL_T, WALL_H, d], T(leftX, WALL_H / 2, 0), C.wall, { cast: true }),
    ...backSpans.map(([x0, x1]) => box([x1 - x0, 0.05, 0.012], T((x0 + x1) / 2, 0.025, face), C.skirting)),
    box([0.012, 0.05, d], T(leftX + WALL_T / 2 + 0.006, 0.025, 0), C.skirting),
    ...backSpans.map(([x0, x1]) => box([(x1 - x0) + WALL_T + 0.02, 0.03, WALL_T + 0.02], T((x0 + x1) / 2, WALL_H, backZ), C.wallCap)),
    box([WALL_T + 0.02, 0.03, d], T(leftX, WALL_H, 0), C.wallCap),
  ];
  for (const x of plan.windows) {
    const g = T(x, 0.9, face);
    parts.push(
      shape(new THREE.PlaneGeometry(0.66, 0.46), g, C.frame, { rough: 0.8 }),
      shape(new THREE.PlaneGeometry(0.018, 0.38), times(g, T(0, 0, 0.004)), C.frame),
      box([0.7, 0.02, 0.05], times(g, T(0, -0.235, 0.02)), C.frame),
    );
  }
  // The door frame and the dark opening behind the leaf; the leaf itself swings (doorLeafParts, block WU6b).
  const door = T(plan.door.x, 0, plan.door.z + WALL_T / 2 + 0.006);
  parts.push(
    shape(new THREE.PlaneGeometry(0.54, 1.0), times(door, T(0, 0.5, 0)), C.frame, { rough: 0.8 }),
    shape(new THREE.PlaneGeometry(0.46, 0.94), times(door, T(0, 0.47, 0.003)), C.doorway, { rough: 0.8 }),
  );
  const bw = plan.board.width;
  const board = T(plan.board.x, 0.74, plan.board.z + WALL_T / 2 + 0.006);
  parts.push(shape(new THREE.PlaneGeometry(bw, 0.5), times(board, T(0, 0, 0.003)), C.board, { rough: 0.9 }));
  const notes: Array<[number, number, number]> = [[-0.28, 0.06, 0], [-0.1, 0.09, 1], [0.08, 0.04, 2], [-0.2, -0.1, 3], [0.0, -0.11, 0]];
  notes.forEach(([x, y, c], i) => {
    const tilt = new THREE.Matrix4().makeRotationZ((i % 2 ? 1 : -1) * 0.06);
    parts.push(shape(new THREE.PlaneGeometry(0.13, 0.13), times(times(board, T(x, y, 0.006)), tilt), C.note[c], { rough: 0.9 }));
  });
  parts.push(box([bw * 0.8, 0.02, 0.05], times(board, T(0, -0.27, 0.02)), C.boardEdge));

  // Sofa facing the viewer: base, seat cushion, back and two arms in soft fabric; it runs along x.
  const len = plan.sofa.length;
  const seatTop = SEAT_Y + 0.08;
  const sofa = T(plan.sofa.x, 0, plan.sofa.z);
  parts.push(
    box([len, seatTop - 0.04, 0.36], times(sofa, T(0, (seatTop - 0.04) / 2, -0.02)), C.fabricDark, { cast: true }),
    box([len - 0.12, 0.06, 0.32], times(sofa, T(0, seatTop - 0.01, -0.01)), C.fabric, { cast: true }),
    box([len, 0.24, 0.1], times(sofa, T(0, seatTop + 0.08, -0.16)), C.fabric, { cast: true }),
    ...[-1, 1].map(s => box([0.07, 0.12, 0.36], times(sofa, T(s * (len / 2 - 0.035), seatTop + 0.02, -0.02)), C.fabricDark, { cast: true })),
  );
  const table = T(plan.table.x, 0, plan.table.z);
  parts.push(box([0.62, 0.03, 0.34], times(table, T(0, 0.155, 0)), C.wood, { cast: true }));
  for (const [lx, lz] of [[-0.27, -0.13], [0.27, -0.13], [-0.27, 0.13], [0.27, 0.13]]) {
    parts.push(box([0.03, 0.14, 0.03], times(table, T(lx, 0.07, lz)), C.wood, { cast: true }));
  }
  const top = SEAT_Y + 0.07;
  for (const s of plan.stools) {
    if (isTaken(s, taken)) continue;
    parts.push(
      shape(new THREE.CylinderGeometry(0.11, 0.1, 0.05, 20), T(s.x, top, s.z), C.fabric, { rough: 0.9, cast: true, receive: true }),
      shape(new THREE.CylinderGeometry(0.025, 0.03, top, 8), T(s.x, top / 2, s.z), C.wood, { rough: 0.8, cast: true }),
    );
  }
  // Coffee machine on the bar counter.
  const machine = times(placeMatrix(plan.bar.x, 0, plan.bar.z, Math.PI / 2), T(-0.1, 0.42, 0));
  parts.push(
    box([0.1, 0.13, 0.1], times(machine, T(0, 0.065, 0)), C.machine, { rough: 0.5, cast: true }),
    box([0.07, 0.015, 0.03], times(machine, T(0, 0.1, 0.06)), C.spout, { rough: 0.5 }),
  );
  return parts;
}

/** Window panes, white: the light of the hour is set on their material. */
export function glassParts(plan: RoomPlan): Part[] {
  const face = -plan.halfD + WALL_T / 2 + 0.006;
  return plan.windows.map(x => shape(new THREE.PlaneGeometry(0.58, 0.38), T(x, 0.9, face + 0.002), '#ffffff', { rough: 0.3 }));
}

/** The frame of the board, white: amber when someone waits for the user (set on its material). */
export function boardFrameParts(plan: RoomPlan): Part[] {
  const board = T(plan.board.x, 0.74, plan.board.z + WALL_T / 2 + 0.006);
  return [shape(new THREE.PlaneGeometry(plan.board.width + 0.06, 0.56), board, '#ffffff', { rough: 0.7 })];
}

/** At most this many amber pins on the board, one per person waiting for the user. */
export const MAX_PINS = 4;

export function pinParts(): Part[] {
  return [shape(new THREE.CircleGeometry(0.026, 18), new THREE.Matrix4(), C.boardWait, { emissive: C.boardWait, emissiveIntensity: 0.6 })];
}

export function pinMatrices(plan: RoomPlan, waitingCount: number): THREE.Matrix4[] {
  const board = T(plan.board.x, 0.74, plan.board.z + WALL_T / 2 + 0.006);
  return Array.from({ length: Math.max(0, Math.min(MAX_PINS, waitingCount)) }, (_, i) => times(board, T(plan.board.width / 2 - 0.1 - i * 0.075, 0.17, 0.012)));
}

const SEAT = SEAT_Y + 0.09;

/** A standing cylinder without its underside. */
function openBottom(top: number, bottom: number, height: number, sides: number): THREE.BufferGeometry {
  const wall = new THREE.CylinderGeometry(top, bottom, height, sides, 1, true);
  const lid = new THREE.CircleGeometry(top, sides, Math.PI / 2).rotateX(-Math.PI / 2).translate(0, height / 2, 0);
  const merged = mergeGeometries([wall, lid], false);
  wall.dispose();
  lid.dispose();
  return merged;
}

/**
 * How far behind the person on it the middle of a chair's back is. The hair and the jackets of the widest characters
 * reach 0.215 behind their middle; the back is behind that, so nothing comes out through it.
 */
export const CHAIR_BACK = { at: 0.22, thick: 0.035 } as const;

/** A desk chair, the person sitting on it at the origin: seat and back, the pole, the round foot. */
export function chairParts(): Part[] {
  return [
    box([0.32, 0.04, 0.15 + CHAIR_BACK.at], T(0, SEAT, (0.15 - CHAIR_BACK.at) / 2), C.chairSeat, { cast: true }),
    box([0.32, 0.28, CHAIR_BACK.thick], T(0, SEAT + 0.16, -CHAIR_BACK.at), C.chairSeat, { cast: true }),
    // No faces where nobody can see any (up to 36 chairs stand in the largest office): the ends of the pole are in
    // the seat and the foot, the foot stands on the floor.
    shape(new THREE.CylinderGeometry(0.022, 0.022, SEAT, 6, 1, true), T(0, SEAT / 2, 0), C.chair, { rough: 0.6, cast: true }),
    shape(openBottom(0.14, 0.14, 0.024, 12), T(0, 0.012, 0), C.chair, { rough: 0.6, receive: true }),
  ];
}

/** A mug with its handle (some 12 pixels from the usual view, and one on many desks); too small to cast a shadow. */
export function mugParts(): Part[] {
  return [
    shape(openBottom(0.022, 0.02, 0.06, 12), T(0, 0.03, 0), C.mug, { rough: 0.5 }),
    shape(new THREE.TorusGeometry(0.012, 0.004, 3, 6), times(T(0.026, 0.032, 0), new THREE.Matrix4().makeRotationX(Math.PI / 2)), C.mug, { rough: 0.5 }),
  ];
}

/** A lamp bulb of radius 1 (instances are scaled to their radius); its glow follows the lamp level. */
export function bulbParts(): Part[] {
  return [shape(new THREE.SphereGeometry(1, 8, 4), new THREE.Matrix4(), C.bulb, { rough: 0.4, emissive: C.bulb, emissiveIntensity: 0.15 })];
}

export function bulbIntensity(lampLevel: number): number {
  return 0.15 + 2.2 * lampLevel;
}

// ---------------------------------------------------------------------------------------------------
// Batches: the objects added to the scene, and what each one frees

export interface InstanceBatch {
  /** Added to the scene; holds one InstancedMesh per primitive or merged group. */
  readonly object: THREE.Group;
  readonly meshes: readonly THREE.InstancedMesh[];
  /** Geometries and materials this batch made and frees (shared model resources are not listed). */
  readonly owned: { readonly geometries: readonly THREE.BufferGeometry[]; readonly materials: readonly THREE.Material[] };
  readonly capacity: number;
  /** Places the instances; draws as many as given, up to the capacity. */
  setMatrices(matrices: readonly THREE.Matrix4[]): void;
  /** Shown or hidden as a whole (far view); hidden batches cost no draw call. */
  setShown(shown: boolean): void;
  dispose(): void;
}

interface Piece {
  geometry: THREE.BufferGeometry;
  material: THREE.Material | THREE.Material[];
  /** Transform of this primitive inside one instance. */
  local: THREE.Matrix4 | null;
  cast: boolean;
  receive: boolean;
}

class Batch implements InstanceBatch {
  readonly object = new THREE.Group();
  readonly meshes: THREE.InstancedMesh[];
  private count = 0;
  private shown = true;
  private disposed = false;
  private readonly scratch = new THREE.Matrix4();
  private readonly pieces: readonly Piece[];
  readonly capacity: number;
  readonly owned: { geometries: THREE.BufferGeometry[]; materials: THREE.Material[] };

  // No parameter properties: the unit tests load this file with Node's type stripping.
  // `living`: owned as well, but their corners move, so no face is ever sorted out as looking down.
  // `sways`: leans this way and that all the time (a plant), so it is drawn whole: what looks at the camera would change with every picture.
  constructor(pieces: readonly Piece[], capacity: number, owned: { geometries: THREE.BufferGeometry[]; materials: THREE.Material[] }, living: THREE.BufferGeometry[] = [], sways = false) {
    this.pieces = pieces;
    this.capacity = capacity;
    this.owned = { geometries: [...owned.geometries, ...living], materials: owned.materials };
    this.object.name = 'office3d-instances';
    // Everything here stands upright (instances only turn round the y axis).
    for (const g of owned.geometries) hideDownFaces(g);
    this.meshes = pieces.map(p => {
      const mesh = new THREE.InstancedMesh(p.geometry, p.material, Math.max(1, capacity));
      mesh.count = 0;
      mesh.castShadow = p.cast;
      mesh.receiveShadow = p.receive;
      wholeShadow(mesh);
      mesh.matrixAutoUpdate = false;
      this.object.add(mesh);
      return mesh;
    });
    for (const m of this.meshes) if (!sways && !living.includes(m.geometry)) drawFacing(m);
    this.object.matrixAutoUpdate = false;
    this.object.visible = false;
  }

  setMatrices(matrices: readonly THREE.Matrix4[]): void {
    this.count = Math.min(this.capacity, matrices.length);
    this.pieces.forEach((p, k) => {
      const mesh = this.meshes[k];
      for (let i = 0; i < this.count; i++) {
        mesh.setMatrixAt(i, p.local ? this.scratch.multiplyMatrices(matrices[i], p.local) : matrices[i]);
      }
      mesh.count = this.count;
      mesh.instanceMatrix.needsUpdate = true;
      // Culling uses the bounds of all instances; recomputed when next needed.
      mesh.boundingSphere = null;
      mesh.boundingBox = null;
      arrangeFacing(mesh);
    });
    this.object.visible = this.shown && this.count > 0;
  }

  setShown(shown: boolean): void {
    this.shown = shown;
    this.object.visible = shown && this.count > 0;
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    for (const mesh of this.meshes) mesh.dispose();
    for (const g of this.owned.geometries) g.dispose();
    for (const m of this.owned.materials) m.dispose();
    this.object.clear();
  }
}

/**
 * Instances of a loaded model: the model baked into one geometry (bakeModel), so one InstancedMesh and one
 * draw call per pass whatever the number of its materials, without the triangles nobody can see (leanMesh.ts). The batch owns the baked geometry and its material
 * and frees them; the cached model is left to the model cache. Each instance matrix is the placement itself.
 */
export function modelBatch(scene: THREE.Object3D, offset: THREE.Vector3, capacity: number, cast: boolean, model?: string): InstanceBatch {
  return bakedBatch(leanGeometry(bakeModel(scene, offset), model), capacity, cast, model !== undefined && isPlant(model));
}

/** Instances of a baked geometry, which the batch then owns, with the furniture's material. */
export function bakedBatch(geometry: THREE.BufferGeometry, capacity: number, cast: boolean, sways = false): InstanceBatch {
  const material = litMaterial();
  return new Batch(
    [{ geometry, material, local: null, cast, receive: true }],
    capacity,
    { geometries: [geometry], materials: [material] },
    [],
    sways,
  );
}

/**
 * The members' own desk equipment as one geometry in the room's frame, so any mix of the twelve kinds is one draw call
 * per pass (a batch of its own for each kind would take twelve, and the caps leave ten). Built anew when somebody
 * changes something or a chair is pushed in, which takes a few milliseconds. null: nobody has any.
 */
export function gearRoomGeometry(places: readonly GearPlace[], shapeOf: (shape: GearShape) => THREE.BufferGeometry): THREE.BufferGeometry | null {
  if (places.length === 0) return null;
  const parts = places.map(p => shapeOf(p.shape).clone().applyMatrix4(p.matrix));
  const merged = mergeGeometries(parts, false);
  for (const g of parts) g.dispose();
  if (!merged) throw new Error('office3d: gear could not be merged');
  merged.name = 'gear';
  merged.computeBoundingSphere();
  return merged;
}

/** The chairs in such a geometry, made with these `places`: which corners are whose, and where they were put. */
export class GearChairs {
  private readonly position: THREE.BufferAttribute;
  /** `made`: the corners as the geometry was made, `x`, `z`: where the chair was then; every step is worked out from there. */
  private readonly chairs: Array<{ from: number; made: Float32Array; x: number; z: number }> = [];

  constructor(geometry: THREE.BufferGeometry, places: readonly GearPlace[], shapeOf: (shape: GearShape) => THREE.BufferGeometry) {
    this.position = geometry.getAttribute('position') as THREE.BufferAttribute;
    let from = 0;
    for (const p of places) {
      const to = from + shapeOf(p.shape).getAttribute('position').count;
      if (p.chairOf) this.chairs.push({ from, made: (this.position.array as Float32Array).slice(from * 3, to * 3), x: p.matrix.elements[12], z: p.matrix.elements[14] });
      from = to;
    }
  }

  /** Chairs roll, they do not turn: one matrix for each, in the order of the places. */
  moveTo(shown: readonly THREE.Matrix4[]): void {
    this.chairs.forEach(({ from, made, x, z }, i) => {
      const [dx, dz] = [shown[i].elements[12] - x, shown[i].elements[14] - z];
      if (this.position.getX(from) === Math.fround(made[0] + dx) && this.position.getZ(from) === Math.fround(made[2] + dz)) return;
      for (let v = 0; v < made.length / 3; v++) this.position.setXYZ(from + v, made[v * 3] + dx, made[v * 3 + 1], made[v * 3 + 2] + dz);
      this.position.needsUpdate = true;
    });
  }
}

/**
 * A mesh whose corners are written anew while it is drawn (the pets): the same material as the furniture and one
 * instance, so it shares the furniture's shader programs. The batch owns the geometry.
 */
export function livingBatch(geometry: THREE.BufferGeometry): InstanceBatch {
  const material = litMaterial();
  return new Batch([{ geometry, material, local: null, cast: true, receive: true }], 1, { geometries: [], materials: [material] }, [geometry]);
}

/**
 * A whole model as one geometry (block WU4): every mesh moved into the model's frame (with `offset`), its
 * material's colour written into each of its vertices, then merged, so all instances of the model are one
 * draw call per pass. The furniture models have plain-coloured materials (roughness 1, no textures); only the
 * fridge and microwave windows were see-through, and are now opaque. Keeps position and normal.
 */
export function bakeModel(scene: THREE.Object3D, offset: THREE.Vector3): THREE.BufferGeometry {
  scene.updateMatrixWorld(true);
  const toScene = scene.matrixWorld.clone().invert();
  const shift = new THREE.Matrix4().makeTranslation(offset.x, offset.y, offset.z);
  const parts: THREE.BufferGeometry[] = [];
  scene.traverse(o => {
    const mesh = o as THREE.Mesh;
    if (!mesh.isMesh) return;
    const source = mesh.geometry;
    const g = new THREE.BufferGeometry();
    g.setAttribute('position', source.getAttribute('position').clone());
    g.setAttribute('normal', source.getAttribute('normal').clone());
    if (source.index) g.setIndex(source.index.clone());
    g.applyMatrix4(times(shift, times(toScene, mesh.matrixWorld)));
    const material = (Array.isArray(mesh.material) ? mesh.material[0] : mesh.material) as THREE.MeshStandardMaterial;
    const color = material?.color ?? new THREE.Color(1, 1, 1);
    const n = g.getAttribute('position').count;
    const colors = new Float32Array(n * 3);
    // What is drawn by code (madeFurniture.ts) already has its colours in the corners.
    const own = material?.vertexColors ? source.getAttribute('color') : null;
    for (let i = 0; i < n; i++) colors.set(own ? [own.getX(i), own.getY(i), own.getZ(i)] : [color.r, color.g, color.b], i * 3);
    g.setAttribute('color', new THREE.BufferAttribute(colors, 3));
    parts.push(g);
  });
  const merged = parts.length === 1 ? parts[0] : mergeGeometries(parts, false);
  if (merged !== parts[0]) for (const g of parts) g.dispose();
  if (!merged) throw new Error('model parts could not be merged');
  merged.computeBoundingSphere();
  return merged;
}

export interface LookBatch extends InstanceBatch {
  /** Sets colour (sRGB) and glow of the materials; parts made white take the colour as is. */
  setLook(look: { color?: string; emissive?: string; emissiveIntensity?: number }): void;
}

/** Instances of merged simple parts, with materials made here (freed with the batch). */
export function partsBatch(parts: readonly Part[], capacity: number): LookBatch {
  const groups = mergeParts(parts);
  const materials = groups.map(g => litMaterial(g));
  const batch = new Batch(
    groups.map((g, i) => ({ geometry: g.geometry, material: materials[i], local: null, cast: g.cast, receive: g.receive })),
    capacity,
    { geometries: groups.map(g => g.geometry), materials },
  );
  return Object.assign(batch, {
    setLook(look: { color?: string; emissive?: string; emissiveIntensity?: number }) {
      for (const m of materials) {
        if (look.color !== undefined) m.color.set(look.color);
        if (look.emissive !== undefined) m.emissive.set(look.emissive);
        if (look.emissiveIntensity !== undefined) m.emissiveIntensity = look.emissiveIntensity;
      }
    },
  });
}

/** Width and height of the door leaf; it hangs on its left edge (towards the left wall, away from the board). */
export const DOOR_LEAF = { width: 0.46, height: 0.94, thick: 0.02 } as const;
/** Open: a quarter turn into the room, so the leaf stands along the left side of the doorway. */
export const DOOR_OPEN_ANGLE = -Math.PI / 2;
/** Radians per second the leaf turns (a full swing takes about half a second). */
export const DOOR_SPEED = Math.PI;

/**
 * The door leaf in its own frame: the hinge line is the y axis, the leaf reaches along +x and its front face is
 * at +z. One rough-0.8 group (leaf and knob), so one draw call and the trim tint of the old door plane.
 */
export function doorLeafParts(): Part[] {
  const { width, height, thick } = DOOR_LEAF;
  return [
    box([width, height, thick], T(width / 2, height / 2 + 0.005, thick / 2), C.door, { rough: 0.8, receive: false }),
    shape(new THREE.SphereGeometry(0.018, 12, 8), T(width - 0.08, 0.46, thick + 0.012), C.doorKnob, { rough: 0.8 }),
  ];
}

/** Where the leaf hangs: its hinge at the left edge of the doorway, just in front of the wall. */
export function doorLeafMatrix(plan: Pick<RoomPlan, 'door'>, angle: number): THREE.Matrix4 {
  const hinge = T(plan.door.x - DOOR_LEAF.width / 2, 0, plan.door.z + WALL_T / 2 + 0.008);
  return times(hinge, new THREE.Matrix4().makeRotationY(angle));
}

/** One step of the leaf towards `target` (radians) after `dt` seconds: at DOOR_SPEED, never past it. */
export function stepDoorAngle(angle: number, target: number, dt: number): number {
  const step = DOOR_SPEED * Math.min(Math.max(dt, 0), 0.1);
  if (Math.abs(target - angle) <= step) return target;
  return angle + Math.sign(target - angle) * step;
}

/** The single instance of a batch drawn where its parts were placed. */
export const IDENTITY: readonly THREE.Matrix4[] = [new THREE.Matrix4()];

export interface ScreenBatch extends InstanceBatch {
  setLooks(looks: readonly ScreenLook[]): void;
}

export { GLOW_ATTRIBUTE, screenMaterial };

/** Size of a screen face; the members' own screens stretch it. */
const SCREEN_FACE = { w: 0.34, h: 0.19 } as const;

/** One face per desk screen; colour and glow are set per desk. */
export function screenBatch(capacity: number): ScreenBatch {
  const n = Math.max(1, capacity);
  const geometry = new THREE.PlaneGeometry(SCREEN_FACE.w, SCREEN_FACE.h);
  const glow = new THREE.InstancedBufferAttribute(new Float32Array(n), 1);
  geometry.setAttribute(GLOW_ATTRIBUTE, glow);
  const material = screenMaterial();
  const batch = new Batch([{ geometry, material, local: null, cast: false, receive: false }], capacity, { geometries: [geometry], materials: [material] });
  const mesh = batch.meshes[0];
  mesh.instanceColor = new THREE.InstancedBufferAttribute(new Float32Array(n * 3), 3);
  const color = new THREE.Color();
  return Object.assign(batch, {
    setLooks(looks: readonly ScreenLook[]) {
      for (let i = 0; i < Math.min(n, looks.length); i++) {
        mesh.setColorAt(i, color.set(looks[i].color));
        glow.setX(i, looks[i].intensity);
      }
      if (mesh.instanceColor) mesh.instanceColor.needsUpdate = true;
      glow.needsUpdate = true;
    },
  });
}

/** Turns the small desk things on and off together (far view). */
export class SmallThings {
  private readonly batches = new Set<InstanceBatch>();
  private shown = true;

  track(batch: InstanceBatch): () => void {
    this.batches.add(batch);
    batch.setShown(this.shown);
    return () => {
      this.batches.delete(batch);
    };
  }

  /** Returns true when this changed what is drawn. */
  set(shown: boolean): boolean {
    if (shown === this.shown) return false;
    this.shown = shown;
    for (const b of this.batches) b.setShown(shown);
    return true;
  }
}
