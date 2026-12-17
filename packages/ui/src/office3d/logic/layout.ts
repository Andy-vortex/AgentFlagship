// Room layout: desks for 1..N members, where each person stands or sits, and the walking path between
// two spots. World units are the native units of the Kenney models (a person is about 0.75 tall).
import type { Activity } from './members.ts';

export interface Vec2 { x: number; z: number }

/** Floor of the room: x in [-HALF_W, HALF_W], z in [-HALF_D, HALF_D]. The back wall is at -HALF_D, the left wall at -HALF_W. */
export const ROOM = { halfW: 3.4, halfD: 2.6 } as const;

/** At most this many people are drawn; three rows of four desks. Everyone beyond is listed but not drawn. */
export const MAX_ON_SCREEN = 12;
const COLS = 4;
const DESK_DX = 1.15;
const ROW_DZ = 1.45;
const DESK_CENTER = { x: 0.9, z: -0.1 };
/** The person sits this far behind the desk centre, facing +z (towards the camera). */
const SEAT_BEHIND = 0.5;
/** Walking lane between the lounge on the left and the desks. */
export const CORRIDOR_X = -1.55;

export type SpotKind = 'desk' | 'waiting' | 'lounge' | 'coffee';
export type Pose = 'sit' | 'stand';

export interface Spot extends Vec2 {
  kind: SpotKind;
  /** Rotation around y; 0 faces +z (towards the default camera). */
  rotationY: number;
  pose: Pose;
  /** Where a walk into or out of this spot starts, so people do not cut through furniture. */
  access: Vec2;
}

/** In front of the board next to the door: people who wait for the user face the camera. */
export const WAITING_SPOTS: readonly Spot[] = [
  { x: -1.95, z: -1.95 }, { x: -1.4, z: -1.95 }, { x: -1.95, z: -1.45 }, { x: -1.4, z: -1.45 },
].map(p => ({ ...p, kind: 'waiting' as const, rotationY: 0, pose: 'stand' as const, access: { x: p.x, z: p.z } }));

/** Lounge in the front-left corner: two seats on the bench along the left wall, two places at the coffee bar. */
export const LOUNGE_SPOTS: readonly Spot[] = [
  { x: -2.98, z: 0.95, kind: 'lounge', rotationY: Math.PI / 2, pose: 'sit', access: { x: -2.55, z: 0.95 } },
  { x: -2.98, z: 1.6, kind: 'lounge', rotationY: Math.PI / 2, pose: 'sit', access: { x: -2.55, z: 1.6 } },
  { x: -2.75, z: -0.95, kind: 'coffee', rotationY: 0, pose: 'stand', access: { x: -2.75, z: -0.95 } },
  { x: -2.75, z: -0.3, kind: 'coffee', rotationY: Math.PI, pose: 'stand', access: { x: -2.75, z: -0.3 } },
];

export interface DeskPlace extends Vec2 { memberId: string; row: number; col: number }

/** Desk positions for `count` desks: rows of four, each row centred, rows centred on the desk area. */
export function deskGrid(count: number): Array<Vec2 & { row: number; col: number }> {
  const n = Math.max(0, Math.min(MAX_ON_SCREEN, Math.floor(count)));
  const rows = Math.ceil(n / COLS);
  const out: Array<Vec2 & { row: number; col: number }> = [];
  for (let r = 0; r < rows; r++) {
    const inRow = Math.min(COLS, n - r * COLS);
    const z = DESK_CENTER.z + (r - (rows - 1) / 2) * ROW_DZ;
    for (let c = 0; c < inRow; c++) {
      out.push({ x: round(DESK_CENTER.x + (c - (inRow - 1) / 2) * DESK_DX), z: round(z), row: r, col: c });
    }
  }
  return out;
}

export function deskSeat(desk: Vec2): Spot {
  const z = round(desk.z - SEAT_BEHIND);
  return { x: desk.x, z, kind: 'desk', rotationY: 0, pose: 'sit', access: { x: desk.x, z: round(z - 0.42) } };
}

export interface LayoutMember { id: string; activity: Activity }

export interface OfficeLayout {
  desks: DeskPlace[];
  /** Where each drawn person should be. */
  spots: Map<string, Spot>;
  /** Present members that are not drawn because the room is full (shown in the list only). */
  offscreen: string[];
}

const SCREEN_PRIORITY: Record<Activity, number> = {
  waitingUser: 0, working: 1, waitingColleague: 2, offline: 3, resting: 4, absent: 9,
};

/**
 * Places members: everyone drawn gets a desk; working, waiting-for-a-colleague and offline people sit at
 * it; people waiting for the user stand by the board; resting people go to the lounge. When a special
 * place is full the person stays at their own desk. Absent members get nothing.
 */
export function layoutOffice(members: readonly LayoutMember[]): OfficeLayout {
  const present = members.filter(m => m.activity !== 'absent');
  const ranked = present
    .map((m, i) => ({ m, i }))
    .sort((a, b) => SCREEN_PRIORITY[a.m.activity] - SCREEN_PRIORITY[b.m.activity] || a.i - b.i);
  const shownIds = new Set(ranked.slice(0, MAX_ON_SCREEN).map(r => r.m.id));
  const shown = present.filter(m => shownIds.has(m.id));
  const offscreen = present.filter(m => !shownIds.has(m.id)).map(m => m.id);

  const grid = deskGrid(shown.length);
  const desks: DeskPlace[] = shown.map((m, i) => ({ memberId: m.id, ...grid[i] }));
  const spots = new Map<string, Spot>();
  let waiting = 0;
  let lounge = 0;
  shown.forEach((m, i) => {
    let spot = deskSeat(grid[i]);
    if (m.activity === 'waitingUser' && waiting < WAITING_SPOTS.length) spot = WAITING_SPOTS[waiting++];
    else if (m.activity === 'resting' && lounge < LOUNGE_SPOTS.length) spot = LOUNGE_SPOTS[lounge++];
    spots.set(m.id, spot);
  });
  return { desks, spots, offscreen };
}

/**
 * Walking route from one spot to another: out through the start's access point, along the corridor
 * when the two are on different sides, and in through the target's access point.
 */
export function walkPath(from: Vec2 & { access?: Vec2 }, to: Spot): Vec2[] {
  const a = from.access ?? from;
  const b = to.access;
  const points: Vec2[] = [{ x: from.x, z: from.z }, a];
  const sameDesk = Math.abs(a.x - b.x) < 1e-6 && Math.abs(a.z - b.z) < 1e-6;
  if (!sameDesk) {
    const aLeft = a.x < CORRIDOR_X;
    const bLeft = b.x < CORRIDOR_X;
    // Desks on the right are entered from the lane behind their row; the left side is open floor.
    if (!aLeft || !bLeft) {
      points.push({ x: CORRIDOR_X, z: a.z }, { x: CORRIDOR_X, z: b.z });
    }
  }
  points.push(b, { x: to.x, z: to.z });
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

function round(v: number): number {
  return Math.round(v * 1000) / 1000;
}
