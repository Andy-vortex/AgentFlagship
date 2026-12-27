// Room plan: a small studio sized for the team. Desks stand in rows that face the windows on the back
// wall, so every screen is seen from the default view; the strip along the left wall holds the door
// with the "waiting for you" board, the coffee bar and the lounge. Pure (no three, no React); covered
// by test/office3d/layout.test.ts. World units are the native units of the Kenney models (a person is
// about 0.75 tall, a desk 0.73 wide).
import type { Activity } from './members.ts';

export interface Vec2 { x: number; z: number }

/**
 * At most this many people are drawn in the office (logic/officePlan.ts: five columns, four rows).
 * Everyone beyond is listed but not drawn.
 */
export const MAX_ON_SCREEN = 20;

/** Cap of the older room that grows with the team (`planRoom`, `layoutOffice`): three rows of four desks. */
export const SMALL_ROOM_MAX = 12;

/** Fixed measures of the plan, in room units from the centre lines of the back and the left wall. */
export const PLAN = {
  /** Width of the left strip (door, board, coffee bar, lounge). */
  leftW: 2.2,
  /** Free floor between the left strip and the first desk. */
  corridor: 0.12,
  /** Free floor to the right of the last desk (plants, optional pieces). */
  rightW: 0.55,
  /** Distance between two desk centres in a row (a desk is 0.734 wide). */
  deskPitch: 0.8,
  /** Distance between two desk rows: desk, chair and an aisle to walk along. */
  rowPitch: 1.3,
  /** Half the depth of a desk (0.556) plus the gap of its back edge to the wall. */
  deskBack: 0.33,
  /** The person sits this far in front of the desk centre, facing the screen and the windows. */
  seat: 0.5,
  /** The aisle behind a row of chairs is this far in front of the seat. */
  aisle: 0.42,
  /** Smallest depth of the room: the left strip needs it for the board, the bar and the lounge. */
  minDepth: 3.6,
  /** Free floor in front of the last desk row. */
  frontAir: 0.9,
  /** Spacing of seats on the sofa and of the stools (a seated person is about 0.45 wide). */
  seatPitch: 0.52,
  /** Where the lounge starts, measured from the back wall. */
  loungeZ: 2.15,
} as const;

/** Rotation around y: 0 faces +z (towards the default camera). */
const FACE_WINDOWS = Math.PI;
const FACE_RIGHT = Math.PI / 2;
/** People standing by the board or the bar turn a little towards the default camera. */
const FACE_VIEWER = 0.45;

/** Height a sitting person's hips are at, on a desk chair, the sofa and the stools alike. */
export const SEAT_Y = 0.12;

export type SpotKind = 'desk' | 'waiting' | 'lounge' | 'coffee' | 'meeting';
export type Pose = 'sit' | 'stand';

export interface Spot extends Vec2 {
  kind: SpotKind;
  rotationY: number;
  pose: Pose;
  /**
   * Way out of this place: points from just outside it to the corridor between the left strip and the
   * desks. A walk leaves along the start's way, follows the corridor and comes in along the target's.
   */
  way: Vec2[];
  /** A place found for a wheelchair (logic/wheelRoom.ts): it stops exactly here. */
  parked?: boolean;
  /** Where a wheelchair stops for this place, when it has no room right there (logic/facilities.ts). */
  wheels?: Vec2 & { rotationY: number };
  /** In the aisle behind the chairs, where a wheelchair has room only along it. */
  aisle?: boolean;
}

export interface DeskSlot extends Vec2 { row: number; col: number }

export interface Placement { x: number; y: number; z: number; rotationY: number }

/** Named free places for the optional pieces of 「布置办公室」, resolved for the current room. */
export const ANCHOR_NAMES = [
  'doorSide', 'frontRight', 'rightMid', 'frontMid', 'frontMid2', 'sofaEnd', 'tableTop', 'barTop',
  'corridorFront', 'rightAisle', 'rightFront2', 'aisleEnd', 'loungeFront',
] as const;
export type AnchorName = (typeof ANCHOR_NAMES)[number];

export interface RoomPlan {
  halfW: number;
  halfD: number;
  cols: number;
  rows: number;
  desks: DeskSlot[];
  /** x of each window on the back wall (one above each desk column). */
  windows: number[];
  /** Door and board sit on the back wall. */
  door: Vec2;
  board: Vec2 & { width: number };
  /** The coffee bar stands against the left wall. */
  bar: Vec2;
  sofa: Vec2 & { length: number };
  rug: Vec2;
  table: Vec2;
  stools: Vec2[];
  plants: Vec2[];
  floorLamp: Vec2;
  /** Pendant lamps that light up in the evening. */
  lamps: Array<Vec2 & { y: number }>;
  waiting: Spot[];
  /** Resting places in the order they are taken: sofa, stools, coffee bar. */
  lounge: Spot[];
  anchors: Record<AnchorName, Placement>;
  /** x of the corridor every walk passes through. */
  corridorX: number;
}

function round(v: number): number {
  return Math.round(v * 1000) / 1000;
}

/** Desk columns and rows for `count` desks: one row of two, then two rows, then three rows of four. */
export function deskShape(count: number): { cols: number; rows: number } {
  const n = Math.max(0, Math.min(SMALL_ROOM_MAX, Math.floor(count)));
  if (n <= 2) return { cols: 2, rows: 1 };
  if (n <= 8) return { cols: Math.ceil(n / 2), rows: 2 };
  return { cols: 4, rows: 3 };
}

/**
 * Plan of the room for `count` desks. The room is as small as the team allows: its width comes from
 * the desk columns, its depth from the desk rows, but never less than the left strip needs.
 */
export function planRoom(count: number): RoomPlan {
  const n = Math.max(0, Math.min(SMALL_ROOM_MAX, Math.floor(count)));
  const { cols, rows } = deskShape(n);
  const P = PLAN;
  const width = P.leftW + P.corridor + cols * P.deskPitch + P.rightW;
  const depth = Math.max(P.minDepth, rows * P.rowPitch + P.frontAir);
  // Local coordinates: origin where the centre lines of the back and the left wall meet.
  const ox = -width / 2;
  const oz = -depth / 2;
  const at = (x: number, z: number): Vec2 => ({ x: round(ox + x), z: round(oz + z) });
  const place = (x: number, z: number, y = 0, rotationY = 0): Placement => ({ ...at(x, z), y, rotationY });
  const corridor = P.leftW - 0.02;
  const way = (...points: Array<[number, number]>): Vec2[] => points.map(([x, z]) => at(x, z));

  const deskX = (c: number) => P.leftW + P.corridor + P.deskPitch * (c + 0.5);
  const deskZ = (r: number) => P.deskBack + r * P.rowPitch;
  const desks: DeskSlot[] = [];
  for (let i = 0; i < n; i++) {
    const r = Math.floor(i / cols);
    const c = i % cols;
    desks.push({ ...at(deskX(c), deskZ(r)), row: r, col: c });
  }

  // Board on the back wall next to the door; up to four people wait in front of it, two by two.
  const waiting: Spot[] = ([[1.28, 0.62], [1.76, 0.62], [1.28, 1.1], [1.76, 1.1]] as const).map(([x, z]) => ({
    ...at(x, z), kind: 'waiting' as const, rotationY: FACE_VIEWER, pose: 'stand' as const, way: way([corridor, z]),
  }));

  // Lounge: a sofa facing the viewer with a low table in front of it, then stools at the end of the
  // table (and, in a deep room, along its front), then two places standing at the coffee bar.
  const sofaZ = P.loungeZ + 0.34;
  const sofaSeats = 3;
  const sofaX0 = 0.45;
  const sofaLen = sofaSeats * P.seatPitch + 0.12;
  const tableZ = sofaZ + 0.64;
  const frontPath = sofaZ + 0.33;
  const barZ = 1.62;
  const lounge: Spot[] = [];
  for (let i = 0; i < sofaSeats; i++) {
    const x = sofaX0 + P.seatPitch * i;
    lounge.push({ ...at(x, sofaZ), kind: 'lounge', rotationY: 0, pose: 'sit', way: way([x, frontPath], [corridor, frontPath]) });
  }
  const stools: Vec2[] = [];
  const stoolSpots: Array<[number, number, number]> = [[1.66, tableZ, -FACE_RIGHT]];
  if (depth >= 4.2) stoolSpots.push([0.72, tableZ + 0.44, FACE_WINDOWS], [1.24, tableZ + 0.44, FACE_WINDOWS]);
  for (const [x, z, r] of stoolSpots) {
    stools.push(at(x, z));
    lounge.push({ ...at(x, z), kind: 'lounge', rotationY: r, pose: 'sit', way: way([corridor - 0.1, z], [corridor, z]) });
  }
  // Standing at the coffee bar comes last: from the usual view it is behind the sofa.
  for (const [z, r] of [[barZ - 0.24, FACE_VIEWER + 0.5], [barZ + 0.28, FACE_VIEWER + 0.9]] as const) {
    lounge.push({ ...at(0.64, z), kind: 'coffee', rotationY: r, pose: 'stand', way: way([corridor, z]) });
  }

  const lastAisle = deskZ(rows - 1) + P.seat + P.aisle;
  const right = width - 0.24;
  const anchors: Record<AnchorName, Placement> = {
    doorSide: place(0.2, 0.26),
    frontRight: place(width - 0.3, depth - 0.3),
    rightMid: place(right, Math.max(1.8, depth / 2), 0, -90),
    frontMid: place(P.leftW + P.corridor + 0.5, depth - 0.25),
    frontMid2: place(P.leftW + P.corridor + 1.3, depth - 0.25),
    sofaEnd: place(0.24, depth - 0.24, 0, 30),
    tableTop: place(sofaX0 + 0.2, tableZ, 0.17, 20),
    barTop: place(0.16, barZ + 0.1, 0.42, 90),
    corridorFront: place(P.leftW + P.corridor + 0.15, Math.min(depth - 0.3, lastAisle + 0.35)),
    rightAisle: place(right, deskZ(0) + P.seat + P.aisle + 0.05),
    rightFront2: place(right, depth - 0.75),
    aisleEnd: place(right, 0.85),
    loungeFront: place(1.95, depth - 0.2),
  };

  return {
    halfW: round(width / 2),
    halfD: round(depth / 2),
    cols,
    rows,
    desks,
    windows: Array.from({ length: cols }, (_, c) => round(ox + deskX(c))),
    door: at(0.5, 0),
    board: { ...at(1.52, 0), width: 0.86 },
    bar: at(0.16, barZ),
    sofa: { ...at(sofaX0 + (P.seatPitch * (sofaSeats - 1)) / 2, sofaZ), length: round(sofaLen) },
    rug: at(sofaX0 + P.seatPitch, sofaZ + 0.5),
    table: at(sofaX0 + P.seatPitch, tableZ),
    stools,
    plants: [at(right, 0.32), at(0.2, 0.86)],
    floorLamp: at(0.2, sofaZ - 0.3),
    lamps: [
      { ...at(P.leftW + P.corridor + (cols * P.deskPitch) / 2, deskZ(0) + ((rows - 1) * P.rowPitch) / 2 + 0.3), y: 1.5 },
      { ...at(sofaX0 + P.seatPitch, tableZ - 0.2), y: 1.2 },
      { ...at(1.5, 0.95), y: 1.3 },
    ],
    waiting,
    lounge,
    anchors,
    corridorX: round(ox + corridor),
  };
}

/** The seat at a desk: in front of it, facing the screen and the windows. */
export function deskSeat(desk: Vec2, plan: Pick<RoomPlan, 'corridorX'>): Spot {
  const z = round(desk.z + PLAN.seat);
  const aisle = round(z + PLAN.aisle);
  return {
    x: desk.x, z, kind: 'desk', rotationY: FACE_WINDOWS, pose: 'sit',
    way: [{ x: desk.x, z: aisle }, { x: plan.corridorX, z: aisle }],
  };
}

export interface LayoutMember { id: string; activity: Activity }

export interface DeskPlace extends DeskSlot {
  memberId: string;
  /** True while the member sits at this desk; otherwise the chair is pushed in. */
  occupied: boolean;
  /** The member has got up from it for a moment and stands in front of the chair, which is rolled back (block SW-F). */
  chairBack?: boolean;
  /** Its member comes in a chair of their own, a wheelchair (logic/aids.ts bringsOwnSeat): no chair is drawn here. */
  ownSeat?: boolean;
}

export interface OfficeLayout {
  plan: RoomPlan;
  desks: DeskPlace[];
  /** Where each drawn person should be. */
  spots: Map<string, Spot>;
  /** Present members that are not drawn because the room is full (shown in the list only). */
  offscreen: string[];
}

const SCREEN_PRIORITY: Record<Activity, number> = {
  waitingUser: 0, working: 1, paused: 1, partly: 1, waitingColleague: 2, offline: 3, resting: 4, absent: 9,
};

/**
 * The older placement in a room that grows with the team, kept for its tests and for the stored
 * anchors of optional pieces; the view now uses `planOffice` in logic/officePlan.ts.
 *
 * Places members: everyone drawn gets a desk; working, waiting-for-a-colleague and offline people sit
 * at it; people waiting for the user stand by the board; resting people go to the lounge (sofa first,
 * then the stools, then the coffee bar). When a special place is full the person stays at their desk.
 * Absent members get nothing.
 */
export function layoutOffice(members: readonly LayoutMember[]): OfficeLayout {
  const present = members.filter(m => m.activity !== 'absent');
  const ranked = present
    .map((m, i) => ({ m, i }))
    .sort((a, b) => SCREEN_PRIORITY[a.m.activity] - SCREEN_PRIORITY[b.m.activity] || a.i - b.i);
  const shownIds = new Set(ranked.slice(0, SMALL_ROOM_MAX).map(r => r.m.id));
  const shown = present.filter(m => shownIds.has(m.id));
  const offscreen = present.filter(m => !shownIds.has(m.id)).map(m => m.id);

  const plan = planRoom(shown.length);
  const spots = new Map<string, Spot>();
  const desks: DeskPlace[] = [];
  let waiting = 0;
  let lounge = 0;
  shown.forEach((m, i) => {
    const slot = plan.desks[i];
    let spot = deskSeat(slot, plan);
    if (m.activity === 'waitingUser' && waiting < plan.waiting.length) spot = plan.waiting[waiting++];
    else if (m.activity === 'resting' && lounge < plan.lounge.length) spot = plan.lounge[lounge++];
    spots.set(m.id, spot);
    desks.push({ ...slot, memberId: m.id, occupied: spot.kind === 'desk' });
  });
  return { plan, desks, spots, offscreen };
}

/**
 * Walking route: out along the start's way to the corridor, along the corridor, and in along the
 * target's way. A walk that starts between two places (a new target while walking) steps straight to
 * the corridor first.
 */
export function walkPath(from: Vec2 & { way?: readonly Vec2[] }, to: Spot): Vec2[] {
  const points: Vec2[] = [{ x: from.x, z: from.z }];
  const atPlace = from.way !== undefined;
  const same = atPlace && Math.hypot(from.x - to.x, from.z - to.z) < 1e-6;
  if (!same) {
    if (atPlace) points.push(...(from.way ?? []));
    else if (to.way.length > 0) points.push({ x: to.way[to.way.length - 1].x, z: from.z });
    points.push(...[...to.way].reverse());
  }
  points.push({ x: to.x, z: to.z });
  const out: Vec2[] = [];
  for (const p of points) {
    const q = { x: round(p.x), z: round(p.z) };
    const last = out[out.length - 1];
    if (!last || Math.hypot(last.x - q.x, last.z - q.z) > 1e-4) out.push(q);
  }
  return out;
}

export function pathLength(path: readonly Vec2[]): number {
  let len = 0;
  for (let i = 1; i < path.length; i++) len += Math.hypot(path[i].x - path[i - 1].x, path[i].z - path[i - 1].z);
  return len;
}

/** Point at distance `d` along the path, and the heading of the segment it is on. */
export function pointAlong(path: readonly Vec2[], d: number): Vec2 & { heading: number } {
  if (path.length === 0) return { x: 0, z: 0, heading: 0 };
  let rest = Math.max(0, d);
  for (let i = 1; i < path.length; i++) {
    const a = path[i - 1];
    const b = path[i];
    const seg = Math.hypot(b.x - a.x, b.z - a.z);
    if (rest <= seg || i === path.length - 1) {
      const t = seg === 0 ? 1 : Math.min(1, rest / seg);
      return { x: a.x + (b.x - a.x) * t, z: a.z + (b.z - a.z) * t, heading: Math.atan2(b.x - a.x, b.z - a.z) };
    }
    rest -= seg;
  }
  const last = path[path.length - 1];
  return { ...last, heading: 0 };
}

/** Small things on a desk besides keyboard, mouse and screen. */
export type DeskProp = 'books' | 'tableLamp' | 'plant' | 'mug' | 'laptop';

const PROP_SETS: readonly DeskProp[][] = [['books', 'mug'], ['tableLamp'], ['plant', 'mug'], ['laptop'], ['books', 'plant'], ['mug', 'tableLamp']];

/** Desk things chosen from the member id (FNV-1a), so desks differ and each stays the same across sessions. */
export function deskProps(memberId: string): DeskProp[] {
  let h = 0x811c9dc5;
  for (let i = 0; i < memberId.length; i++) {
    h ^= memberId.charCodeAt(i);
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  return PROP_SETS[(h >>> 0) % PROP_SETS.length];
}
