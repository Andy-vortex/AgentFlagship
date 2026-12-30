// The big office (stage 4): fixed zones on a 0.4 grid instead of a room that grows with the team.
// Pure (no three, no React); covered by test/office3d/officePlan.test.ts. Units and seat measures are
// those of logic/layout.ts (Kenney native units), so the scene draws the result unchanged.
//
//  x → (local, from the back-left wall corner; the result is centred on the room)
//  ┌──────┬───────────┬──────────────────────────────────────┐ z = 0 (back wall, windows)
//  │ shop │  board    │ desks: 5 columns × 4 rows = 20       │
//  │ door │ 6 standing│ ▢ ▢ ▢ ▢ ▢   ← each row has an aisle  │
//  ├──────┴───────────┤ ▢ ▢ ▢ ▢ ▢     behind its chairs     │
//  │ coffee corner    │ ▢ ▢ ▢ ▢ ▢                           │
//  │ lounge: sofa 3,  │ ▢ ▢ ▢ ▢ ▢                           │
//  │ stools 3, bar 2  ├─────── main aisle ──────────────────┤
//  │                  │ meeting (6)      │ decor            │ (only with the hall unlocked)
//  └──────────────────┴──────────────────┴──────────────────┘
//  The corridor runs down along the left edge of the desks and turns along the main aisle (an L).
//  Every way out of a place ends on the corridor's long leg, so a walk never cuts across the desks.
import type { OrgSeatHint } from '@agent-office/shared';
import { facilityPlaces, type FacilityPlace } from './facilities.ts';
import type { Activity } from './members.ts';
import {
  MAX_ON_SCREEN, PLAN, deskSeat,
  type AnchorName, type DeskPlace, type DeskSlot, type OfficeLayout, type Placement, type RoomPlan, type Spot, type Vec2,
} from './layout.ts';

/** Side of one grid cell, in room units. Zones, furniture places and the occupancy grid use it. */
export const CELL = 0.4;
export const DESK_COLS = 5;
export const DESK_ROWS = MAX_ON_SCREEN / DESK_COLS;

/** The eight zones. The order is the order of the zone keys 1–8 of the camera. */
export const ZONE_IDS = ['desks', 'board', 'meeting', 'lounge', 'shop', 'terrace', 'lobby', 'executive'] as const;
export type ZoneId = (typeof ZONE_IDS)[number];

/** Office level: how many room expansions the treasury has bought, in order (0 = none, 6 = all). */
export type OfficeLevel = 0 | 1 | 2 | 3 | 4 | 5 | 6;
export const MAX_LEVEL = 6;

/** What of the world the plan needs: the level, and the facilities the treasury owns (used from block U10). */
export interface OfficeWorld {
  level: OfficeLevel;
  facilities?: ReadonlySet<string>;
}
export const DEFAULT_OFFICE_WORLD: OfficeWorld = Object.freeze({ level: 0 });

/** Seat hint from the member's position (logic/positions.ts). A member without an entry is 'staff'. */
export type SeatHint = OrgSeatHint;
export interface SeatInfo { hint: SeatHint; rank: number | null }

/** A rectangle of whole grid cells; col and row count from the back-left corner of the room. */
export interface CellRect { col: number; row: number; cols: number; rows: number }
export interface Bounds { minX: number; maxX: number; minZ: number; maxZ: number }

export interface Zone {
  id: ZoneId;
  cells: CellRect;
  /** The same rectangle in room coordinates. */
  bounds: Bounds;
  center: Vec2;
}

/** Things nobody walks through. Seats (sofa, stools, chairs) are not obstacles: people sit on them. */
export interface Obstacle extends Bounds {
  what:
    | 'desk' | 'meetingTable' | 'lowTable' | 'coffeeBar' | 'shopCounter'
    | 'wall' | 'railing' | 'planter' | 'meetingRoomTable' | 'terraceTable'
    | 'reception' | 'execDesk' | 'bookcase'
    /** Part of a facility (logic/facilities.ts), drawn by scene/facilityParts.ts. */
    | 'facility';
}

export type FixtureKind = 'longSofa' | 'armchair' | 'tv' | 'roomBoard' | 'bench' | 'waitingSofa' | 'nameplate' | 'plant' | 'chair';
export interface Fixture extends Bounds { what: FixtureKind; rotationY: number }

export interface OfficePlan extends RoomPlan {
  world: OfficeWorld;
  /** The level this room was planned for (also in `world`). */
  level: OfficeLevel;
  /** The main hall (desks, board, lounge) in room units; the same width at every level. */
  hall: { width: number; depth: number };
  cell: number;
  /** Room coordinates of the back-left corner of cell (0, 0). */
  origin: Vec2;
  gridCols: number;
  gridRows: number;
  /** Zones of this room; a locked zone is missing. */
  zones: Partial<Record<ZoneId, Zone>>;
  /** Desk places laid out but not taken by anyone (drawn as empty desks with off screens and pushed-in chairs). */
  emptyDesks: DeskSlot[];
  /** Meeting table and its six seats; null while the hall is locked. */
  meeting: { table: Vec2 & { width: number; depth: number }; seats: Spot[] } | null;
  /** Shop counter and coat rack by the door. The coat rack stands on the `doorSide` anchor. */
  shop: { counter: Placement; coatRack: Placement };
  /** Corner for plants and ornaments next to the meeting table; null while the hall is locked. */
  decor: CellRect | null;
  /** Things people sit on or that hang on walls: not obstacles for walking, but no furniture may go there. */
  fixtures: Fixture[];
  /** Cells inside the grid that are not part of the building at this level (L5 only); treated as walls. */
  outside: CellRect[];
  /** The collaboration table's cells from L3 on (before L3 it is the `meeting` zone); null otherwise. */
  collab: CellRect | null;
  /** L3+: the meeting room. */
  meetingRoom: { table: Vec2 & { width: number; depth: number }; seats: Spot[]; door: Vec2 } | null;
  /** L4+: benches on the terrace. */
  terrace: { seats: Spot[] } | null;
  /** L5+: the lobby. */
  lobby: { seats: Spot[]; entrance: Spot; reception: Placement; nameplate: Placement } | null;
  /** L6: two private offices; members with the 'exec' hint sit here (they count within the 20 desks). */
  executive: { offices: Array<{ desk: Vec2 & { width: number; depth: number }; seat: Spot; bounds: Bounds }> } | null;
  /**
   * The L-shaped corridor: the long leg runs along x = `corridorX` from `fromZ` to `toZ`; the short leg
   * is the main aisle at z = `aisleZ` from the corridor to `aisleEndX`.
   */
  corridor: { x: number; fromZ: number; toZ: number; aisleZ: number; aisleEndX: number };
  obstacles: Obstacle[];
  /** The facilities the company bought that this room has the floor for (block U10); empty without any. */
  facilities: FacilityPlace[];
}

/** What planOffice needs of a member. OfficeMember (logic/members.ts) fits. */
export interface PlanMember {
  id: string;
  activity: Activity;
  isSupervisor?: boolean;
}

/** Which zone a member should be in. B4's member phases plug in here. */
export type ZoneOf<M extends PlanMember = PlanMember> = (member: M) => ZoneId;

/**
 * Default zone from the six activities: waiting for the user → board, resting → lounge, everything
 * else at the desk. `absent` members are never placed at all.
 */
export function defaultZoneOf(member: PlanMember): ZoneId {
  if (member.activity === 'waitingUser') return 'board';
  if (member.activity === 'resting') return 'lounge';
  return 'desks';
}

/** Where a member was placed: the desk always (0–19 hall, 20–21 executive office), plus the slot in a zone when not sitting at it. */
export interface SeatRef {
  desk: number;
  zone: ZoneId;
  /** Index into the zone's places; null at the desk. */
  slot: number | null;
  hint?: SeatHint;
}
export type OfficeSeating = ReadonlyMap<string, SeatRef>;

export interface OfficePlanLayout extends OfficeLayout {
  plan: OfficePlan;
  /** Member id -> executive office index (0 or 1) at L6. */
  offices: ReadonlyMap<string, number>;
  /** Pass back as `previous` next time, so people keep their desks and places while others come and go. */
  seating: OfficeSeating;
  /** Zone each drawn person is in now (after overflow: a person whose zone is full is at `desks`). */
  zoneOf: ReadonlyMap<string, ZoneId>;
}

export interface PlanOfficeOptions<M extends PlanMember> {
  zoneOf?: ZoneOf<M>;
  previous?: OfficeSeating;
  seats?: ReadonlyMap<string, SeatInfo>;
}

// ---- Measures (local coordinates: x from the left wall, z from the back wall) ----

const HALL_W = 7.2;
const LEFT_W = 2.4;
/** x of the corridor's long leg: the border between the left strip and the desks. */
const CORRIDOR = LEFT_W;
const DESK_X0 = LEFT_W + 0.2;
const MIN_DEPTH = 4.4;
/** Half the footprint of a desk with its monitor. */
const DESK_HALF = { x: 0.37, z: 0.28 };
const FACE_WINDOWS = Math.PI;
const FACE_RIGHT = Math.PI / 2;
const FACE_VIEWER = 0.45;

const deskX = (c: number) => DESK_X0 + PLAN.deskPitch * (c + 0.5);
const deskZ = (r: number) => PLAN.deskBack + r * PLAN.rowPitch;
const aisleZ = (r: number) => deskZ(r) + PLAN.seat + PLAN.aisle;
const round = (v: number) => Math.round(v * 1000) / 1000;
const ceilCell = (v: number) => Math.ceil(v / CELL - 1e-9) * CELL;

const BOARD = { x: 1.6, width: 1.0, spotsX: [1.15, 1.6, 2.05], spotsZ: [0.62, 1.1] };
const SHOP = { counterZ: 1.1, coatRack: { x: 0.2, z: 0.26 } };
const BAR_Z = 1.95;
const SOFA = { z: 2.9, x0: 0.45, seats: 3 };
const TABLE_Z = SOFA.z + 0.64;
const MEETING = { x: 3.6, z: 6.05, width: 1.0, depth: 0.5 };
const MEETING_FRONT_PATH = 6.85;

/** Width of the main hall (desks, board, lounge): the same at every level; wings are added to the right and the front. */
const LEVEL_SIZE = {
  1: { width: 7.2, depth: 7.2, hallD: 7.2, aisleEndX: 6.96, toZ: 6.85 },
  2: { width: 7.2, depth: 8.8, hallD: 8.8, aisleEndX: 6.96, toZ: 8.6 },
  3: { width: 9.6, depth: 8.8, hallD: 8.8, aisleEndX: 9.36, toZ: 8.6 },
  4: { width: 9.6, depth: 11.2, hallD: 8.8, aisleEndX: 9.36, toZ: 10.45 },
  5: { width: 12.0, depth: 11.2, hallD: 8.8, aisleEndX: 11.76, toZ: 10.45 },
  6: { width: 12.0, depth: 11.2, hallD: 8.8, aisleEndX: 11.76, toZ: 10.45 },
} as const;

/** Desk rows a room needs: two for a small office, more as desks further back are taken, four from level 1 on. */
export function deskRowsFor(world: OfficeWorld, highestDesk: number): number {
  const used = highestDesk < 0 ? 0 : Math.floor(highestDesk / DESK_COLS) + 1;
  return Math.min(DESK_ROWS, Math.max(world.level >= 1 ? DESK_ROWS : 2, used));
}

/** The room for `rows` desk rows (1–4) in this world, without anyone in it. */
export function planOfficeRoom(world: OfficeWorld | null | undefined, rows: number): OfficePlan {
  const w = world ?? DEFAULT_OFFICE_WORLD;
  const level = w.level;
  const expanded = level >= 1;
  const deskRows = expanded ? DESK_ROWS : Math.max(1, Math.min(DESK_ROWS, Math.floor(rows)));
  const mainAisle = aisleZ(deskRows - 1);
  const spec = level === 0 ? null : LEVEL_SIZE[level];
  const width = spec ? spec.width : HALL_W;
  const depth = spec ? spec.depth : ceilCell(Math.max(MIN_DEPTH, mainAisle + PLAN.frontAir));
  const hallD = spec ? spec.hallD : depth;
  const aisleEndX = spec ? spec.aisleEndX : deskX(DESK_COLS - 1);
  const lastWayZ = spec ? spec.toZ : Math.max(mainAisle, TABLE_Z + 0.44);
  const ox = -width / 2;
  const oz = -depth / 2;
  const at = (x: number, z: number): Vec2 => ({ x: round(ox + x), z: round(oz + z) });
  const place = (x: number, z: number, y = 0, rotationY = 0): Placement => ({ ...at(x, z), y, rotationY });
  const way = (...points: Array<[number, number]>): Vec2[] => points.map(([x, z]) => at(x, z));
  const bounds = (minX: number, maxX: number, minZ: number, maxZ: number): Bounds => ({
    minX: round(ox + minX), maxX: round(ox + maxX), minZ: round(oz + minZ), maxZ: round(oz + maxZ),
  });

  const desks: DeskSlot[] = [];
  for (let r = 0; r < deskRows; r++) {
    for (let c = 0; c < DESK_COLS; c++) desks.push({ ...at(deskX(c), deskZ(r)), row: r, col: c });
  }

  // Board on the back wall next to the door: three across, two deep.
  const waiting: Spot[] = [];
  for (const z of BOARD.spotsZ) {
    for (const x of BOARD.spotsX) {
      waiting.push({ ...at(x, z), kind: 'waiting', rotationY: FACE_VIEWER, pose: 'stand', way: way([CORRIDOR, z]) });
    }
  }

  const fixtures: Fixture[] = [];

  // Lounge: sofa first, L2+ long sofa and armchair next, then the stools, then standing at the coffee bar.
  const frontPath = SOFA.z + 0.33;
  const lounge: Spot[] = [];
  for (let i = 0; i < SOFA.seats; i++) {
    const x = SOFA.x0 + PLAN.seatPitch * i;
    lounge.push({ ...at(x, SOFA.z), kind: 'lounge', rotationY: 0, pose: 'sit', way: way([x, frontPath], [CORRIDOR, frontPath]) });
  }
  if (level >= 2) {
    fixtures.push({ what: 'longSofa', ...bounds(0.04, 2.24, 7.25, 7.75), rotationY: 0 });
    for (const x of [0.36, 0.88, 1.4, 1.92]) {
      lounge.push({ ...at(x, 7.55), kind: 'lounge', rotationY: 0, pose: 'sit', way: way([x, 8.15], [CORRIDOR, 8.15]) });
    }
    fixtures.push({ what: 'armchair', ...bounds(0.2, 0.7, 8.3, 8.8), rotationY: FACE_RIGHT });
    lounge.push({ ...at(0.45, 8.55), kind: 'lounge', rotationY: FACE_RIGHT, pose: 'sit', way: way([CORRIDOR, 8.55]) });
  }
  const stools: Vec2[] = [];
  const stoolSpots: Array<[number, number, number]> = [
    [1.66, TABLE_Z, -FACE_RIGHT], [0.72, TABLE_Z + 0.44, FACE_WINDOWS], [1.24, TABLE_Z + 0.44, FACE_WINDOWS],
  ];
  for (const [x, z, r] of stoolSpots) {
    stools.push(at(x, z));
    lounge.push({ ...at(x, z), kind: 'lounge', rotationY: r, pose: 'sit', way: way([CORRIDOR - 0.1, z], [CORRIDOR, z]) });
  }
  for (const [z, r] of [[BAR_Z - 0.24, FACE_VIEWER + 0.5], [BAR_Z + 0.28, FACE_VIEWER + 0.9]] as const) {
    lounge.push({ ...at(0.64, z), kind: 'coffee', rotationY: r, pose: 'stand', way: way([CORRIDOR, z]) });
  }

  // Collaboration / meeting table (L1+): two seats on each long side, one at each end.
  let meeting: OfficePlan['meeting'] = null;
  if (expanded) {
    const { x: tx, z: tz, width: tw, depth: td } = MEETING;
    const back = tz - td / 2 - 0.25;
    const front = tz + td / 2 + 0.25;
    const seat = (x: number, z: number, rotationY: number, wPath: Vec2[]): Spot => ({ ...at(x, z), kind: 'meeting', rotationY, pose: 'sit', way: wPath });
    meeting = {
      table: { ...at(tx, tz), width: tw, depth: td },
      seats: [
        seat(tx - 0.3, back, 0, way([tx - 0.3, mainAisle], [CORRIDOR, mainAisle])),
        seat(tx + 0.3, back, 0, way([tx + 0.3, mainAisle], [CORRIDOR, mainAisle])),
        seat(tx - tw / 2 - 0.25, tz, FACE_RIGHT, way([CORRIDOR, tz])),
        seat(tx + tw / 2 + 0.25, tz, -FACE_RIGHT, way([tx + tw / 2 + 0.25, mainAisle], [CORRIDOR, mainAisle])),
        seat(tx - 0.3, front, FACE_WINDOWS, way([tx - 0.3, MEETING_FRONT_PATH], [CORRIDOR, MEETING_FRONT_PATH])),
        seat(tx + 0.3, front, FACE_WINDOWS, way([tx + 0.3, MEETING_FRONT_PATH], [CORRIDOR, MEETING_FRONT_PATH])),
      ],
    };
  }

  const obstacles: Obstacle[] = desks.map(d => ({
    what: 'desk' as const,
    minX: round(d.x - DESK_HALF.x), maxX: round(d.x + DESK_HALF.x), minZ: round(d.z - DESK_HALF.z), maxZ: round(d.z + DESK_HALF.z),
  }));
  const tableX = SOFA.x0 + PLAN.seatPitch;
  obstacles.push({ what: 'lowTable', ...bounds(tableX - 0.31, tableX + 0.31, TABLE_Z - 0.17, TABLE_Z + 0.17) });
  obstacles.push({ what: 'coffeeBar', ...bounds(0, 0.42, BAR_Z - 0.3, BAR_Z + 0.3) });
  if (level < 5) {
    obstacles.push({ what: 'shopCounter', ...bounds(0, 0.42, SHOP.counterZ - 0.3, SHOP.counterZ + 0.3) });
  }
  if (expanded) {
    obstacles.push({ what: 'meetingTable', ...bounds(MEETING.x - MEETING.width / 2, MEETING.x + MEETING.width / 2, MEETING.z - MEETING.depth / 2, MEETING.z + MEETING.depth / 2) });
  }

  // L3+: enclosed meeting room (x 7.2–9.6, z 0–4.8).
  let meetingRoom: OfficePlan['meetingRoom'] = null;
  if (level >= 3) {
    obstacles.push({ what: 'wall', ...bounds(7.2, 7.28, 0, 4.8) });
    obstacles.push({ what: 'wall', ...bounds(7.28, 8.0, 4.72, 4.8) });
    obstacles.push({ what: 'wall', ...bounds(8.8, 9.6, 4.72, 4.8) });
    obstacles.push({ what: 'meetingRoomTable', ...bounds(8.1, 8.7, 1.4, 3.2) });
    fixtures.push({ what: 'tv', ...bounds(8.0, 8.8, 0, 0.12), rotationY: 0 });
    fixtures.push({ what: 'roomBoard', ...bounds(9.48, 9.6, 1.6, 3.0), rotationY: -FACE_RIGHT });
    const mrSeat = (x: number, z: number, rotationY: number, ...pts: Array<[number, number]>): Spot => ({
      ...at(x, z), kind: 'meeting', rotationY, pose: 'sit', way: way(...pts),
    });
    meetingRoom = {
      table: { ...at(8.4, 2.3), width: 0.6, depth: 1.8 },
      door: at(8.4, 4.76),
      seats: [
        mrSeat(8.4, 1.15, 0, [7.55, 1.15], [7.55, 4.3], [8.4, 4.3], [8.4, mainAisle], [CORRIDOR, mainAisle]),
        mrSeat(7.85, 1.7, FACE_RIGHT, [7.55, 1.7], [7.55, 4.3], [8.4, 4.3], [8.4, mainAisle], [CORRIDOR, mainAisle]),
        mrSeat(7.85, 2.3, FACE_RIGHT, [7.55, 2.3], [7.55, 4.3], [8.4, 4.3], [8.4, mainAisle], [CORRIDOR, mainAisle]),
        mrSeat(7.85, 2.9, FACE_RIGHT, [7.55, 2.9], [7.55, 4.3], [8.4, 4.3], [8.4, mainAisle], [CORRIDOR, mainAisle]),
        mrSeat(8.95, 1.7, -FACE_RIGHT, [9.25, 1.7], [9.25, 4.3], [8.4, 4.3], [8.4, mainAisle], [CORRIDOR, mainAisle]),
        mrSeat(8.95, 2.3, -FACE_RIGHT, [9.25, 2.3], [9.25, 4.3], [8.4, 4.3], [8.4, mainAisle], [CORRIDOR, mainAisle]),
        mrSeat(8.95, 2.9, -FACE_RIGHT, [9.25, 2.9], [9.25, 4.3], [8.4, 4.3], [8.4, mainAisle], [CORRIDOR, mainAisle]),
        mrSeat(8.4, 3.45, FACE_WINDOWS, [8.4, 4.3], [8.4, mainAisle], [CORRIDOR, mainAisle]),
      ],
    };
  }

  // L4+: rooftop terrace (x 0–9.6, z 8.8–11.2).
  let terrace: OfficePlan['terrace'] = null;
  if (level >= 4) {
    obstacles.push({ what: 'wall', ...bounds(0, 2.2, 8.8, 8.88) });
    obstacles.push({ what: 'wall', ...bounds(3.0, 9.6, 8.8, 8.88) });
    obstacles.push({ what: 'railing', ...bounds(0, 9.6, 11.12, 11.2) });
    obstacles.push({ what: 'planter', ...bounds(0, 1.6, 10.6, 11.12) });
    obstacles.push({ what: 'planter', ...bounds(8.0, 9.6, 10.6, 11.12) });
    obstacles.push({ what: 'terraceTable', ...bounds(5.37, 5.87, 9.75, 10.25) });
    fixtures.push({ what: 'bench', ...bounds(3.5, 5.14, 9.8, 10.2), rotationY: 0 });
    fixtures.push({ what: 'bench', ...bounds(6.1, 7.74, 9.8, 10.2), rotationY: 0 });
    terrace = {
      seats: [3.8, 4.32, 4.84, 6.4, 6.92, 7.44].map(x => ({
        ...at(x, 10.0), kind: 'lounge' as const, rotationY: 0, pose: 'sit' as const, way: way([x, 10.45], [CORRIDOR, 10.45]),
      })),
    };
  }

  // L5+: lobby (x 9.6–12.0, z 4.8–11.2) and moved shop counter.
  let lobby: OfficePlan['lobby'] = null;
  if (level >= 5) {
    obstacles.push({ what: 'wall', ...bounds(9.6, 9.68, 8.8, 11.2) });
    obstacles.push({ what: 'reception', ...bounds(10.0, 11.0, 6.3, 6.8) });
    obstacles.push({ what: 'shopCounter', ...bounds(9.68, 10.1, 9.8, 10.4) });
    fixtures.push({ what: 'waitingSofa', ...bounds(11.4, 12.0, 7.4, 9.56), rotationY: -FACE_RIGHT });
    fixtures.push({ what: 'nameplate', ...bounds(11.88, 12.0, 5.5, 6.3), rotationY: -FACE_RIGHT });
    lobby = {
      reception: place(10.5, 6.55, 0, 0),
      nameplate: place(11.94, 5.9, 0, -90),
      entrance: { ...at(11.3, 10.9), kind: 'waiting', rotationY: FACE_WINDOWS, pose: 'stand', way: way([11.3, mainAisle], [CORRIDOR, mainAisle]) },
      seats: [7.7, 8.22, 8.74, 9.26].map(z => ({
        ...at(11.65, z), kind: 'lounge' as const, rotationY: -FACE_RIGHT, pose: 'sit' as const,
        way: way([11.3, z], [11.3, mainAisle], [CORRIDOR, mainAisle]),
      })),
    };
  }

  // L6: two private executive offices (x 9.6–12.0, z 0–4.8).
  let executive: OfficePlan['executive'] = null;
  if (level === 6) {
    obstacles.push({ what: 'wall', ...bounds(9.6, 9.68, 0, 4.8) });
    obstacles.push({ what: 'wall', ...bounds(10.32, 10.4, 0, 1.0) });
    obstacles.push({ what: 'wall', ...bounds(10.32, 10.4, 1.4, 3.4) });
    obstacles.push({ what: 'wall', ...bounds(10.32, 10.4, 3.8, 4.72) });
    obstacles.push({ what: 'wall', ...bounds(10.4, 12.0, 2.36, 2.44) });
    obstacles.push({ what: 'wall', ...bounds(10.32, 12.0, 4.72, 4.8) });
    obstacles.push({ what: 'execDesk', ...bounds(10.8, 11.7, 0.85, 1.35) });
    obstacles.push({ what: 'bookcase', ...bounds(11.7, 12.0, 1.6, 2.3) });
    obstacles.push({ what: 'execDesk', ...bounds(10.8, 11.7, 3.25, 3.75) });
    obstacles.push({ what: 'bookcase', ...bounds(11.7, 12.0, 3.95, 4.6) });
    fixtures.push({ what: 'plant', ...bounds(11.7, 12.0, 0.05, 0.35), rotationY: 0 });
    executive = {
      offices: [
        {
          desk: { ...at(11.25, 1.1), width: 0.9, depth: 0.5 },
          seat: {
            ...at(11.25, 0.55), kind: 'desk', rotationY: 0, pose: 'sit',
            way: way([10.6, 0.55], [10.6, 1.2], [10.0, 1.2], [10.0, mainAisle], [CORRIDOR, mainAisle]),
          },
          bounds: bounds(10.4, 12.0, 0, 2.36),
        },
        {
          desk: { ...at(11.25, 3.5), width: 0.9, depth: 0.5 },
          seat: {
            ...at(11.25, 2.95), kind: 'desk', rotationY: 0, pose: 'sit',
            way: way([10.6, 2.95], [10.6, 3.6], [10.0, 3.6], [10.0, mainAisle], [CORRIDOR, mainAisle]),
          },
          bounds: bounds(10.4, 12.0, 2.44, 4.72),
        },
      ],
    };
  }

  // Chairs at the collaboration table, the meeting room table and the executive desks: no furniture under them.
  const CHAIR_HALF = 0.16;
  for (const s of [...(meeting?.seats ?? []), ...(meetingRoom?.seats ?? []), ...(executive?.offices.map(o => o.seat) ?? [])]) {
    fixtures.push({ what: 'chair', minX: round(s.x - CHAIR_HALF), maxX: round(s.x + CHAIR_HALF), minZ: round(s.z - CHAIR_HALF), maxZ: round(s.z + CHAIR_HALF), rotationY: s.rotationY });
  }

  // Facilities (block U10): what is in the way of walking stands with the obstacles, the rest is in occupancy().
  const facilities = facilityPlaces(level, w.facilities, { at, corridor: CORRIDOR, aisleZ: mainAisle });
  for (const f of facilities) {
    for (const { name: _name, solid, ...b } of f.things) if (solid) obstacles.push({ what: 'facility', ...b });
  }

  // Zones in cells.
  const gridCols = Math.round(width / CELL);
  const gridRows = Math.round(depth / CELL);
  const hallCols = Math.round(HALL_W / CELL);
  const hallRows = Math.round(hallD / CELL);
  const meetingRow = Math.round(ceilCell(mainAisle) / CELL);
  const leftCols = Math.round(LEFT_W / CELL);
  const rects: Partial<Record<ZoneId, CellRect>> = {
    desks: { col: leftCols, row: 0, cols: hallCols - leftCols, rows: expanded ? meetingRow : hallRows },
    board: { col: 2, row: 0, cols: leftCols - 2, rows: 4 },
    lounge: { col: 0, row: 4, cols: leftCols, rows: hallRows - 4 },
    shop: level >= 5 ? { col: 24, row: 24, cols: 3, rows: 4 } : { col: 0, row: 0, cols: 2, rows: 4 },
  };
  if (level >= 3) rects.meeting = { col: 18, row: 0, cols: 6, rows: 12 };
  else if (expanded) rects.meeting = { col: leftCols, row: meetingRow, cols: 6, rows: hallRows - meetingRow };
  if (level >= 4) rects.terrace = { col: 0, row: 22, cols: 24, rows: 6 };
  if (level >= 5) rects.lobby = { col: 24, row: 12, cols: 6, rows: 12 };
  if (level >= 6) rects.executive = { col: 26, row: 0, cols: 4, rows: 12 };

  const decor: CellRect | null = expanded ? { col: leftCols + 6, row: meetingRow, cols: hallCols - leftCols - 6, rows: hallRows - meetingRow } : null;
  const collab: CellRect | null = level >= 3 ? { col: leftCols, row: meetingRow, cols: 6, rows: hallRows - meetingRow } : null;
  const outside: CellRect[] = level === 5 ? [{ col: 24, row: 0, cols: 6, rows: 12 }] : [];

  const zones: Partial<Record<ZoneId, Zone>> = {};
  for (const id of ZONE_IDS) {
    const c = rects[id];
    if (!c) continue;
    const b = bounds(c.col * CELL, (c.col + c.cols) * CELL, c.row * CELL, (c.row + c.rows) * CELL);
    zones[id] = { id, cells: c, bounds: b, center: { x: round((b.minX + b.maxX) / 2), z: round((b.minZ + b.maxZ) / 2) } };
  }

  const right = HALL_W - 0.24;
  const anchors: Record<AnchorName, Placement> = {
    doorSide: place(SHOP.coatRack.x, SHOP.coatRack.z),
    frontRight: place(HALL_W - 0.3, hallD - 0.3),
    rightMid: place(right, Math.max(1.8, hallD / 2), 0, -90),
    frontMid: expanded ? place(5.2, hallD - 0.3) : place(DESK_X0 + 0.5, hallD - 0.25),
    frontMid2: expanded ? place(6.0, hallD - 0.3) : place(DESK_X0 + 1.3, hallD - 0.25),
    sofaEnd: level >= 2 ? place(0.24, 6.96, 0, 30) : place(0.24, hallD - 0.24, 0, 30),
    tableTop: place(SOFA.x0 + 0.2, TABLE_Z, 0.17, 20),
    barTop: place(0.16, BAR_Z + 0.1, 0.42, 90),
    corridorFront: place(DESK_X0 + 0.15, Math.min(hallD - 0.3, mainAisle + 0.35)),
    rightAisle: place(right, aisleZ(0) + 0.05),
    rightFront2: place(right, hallD - 0.75),
    aisleEnd: place(right, 0.85),
    loungeFront: level >= 2 ? place(1.95, 7.0) : place(1.95, hallD - 0.2),
  };

  return {
    halfW: round(width / 2),
    halfD: round(depth / 2),
    cols: DESK_COLS,
    rows: deskRows,
    desks,
    windows: Array.from({ length: DESK_COLS }, (_, c) => round(ox + deskX(c))),
    door: at(0.5, 0),
    board: { ...at(BOARD.x, 0), width: BOARD.width },
    bar: at(0.16, BAR_Z),
    sofa: { ...at(SOFA.x0 + (PLAN.seatPitch * (SOFA.seats - 1)) / 2, SOFA.z), length: round(SOFA.seats * PLAN.seatPitch + 0.12) },
    rug: at(tableX, SOFA.z + 0.5),
    table: at(tableX, TABLE_Z),
    stools,
    plants: [at(right, 0.32), at(LEFT_W - 0.2, 0.22)],
    floorLamp: at(0.2, SOFA.z - 0.3),
    lamps: [
      { ...at(DESK_X0 + (DESK_COLS * PLAN.deskPitch) / 2, deskZ(0) + ((deskRows - 1) * PLAN.rowPitch) / 2 + 0.3), y: 1.5 },
      { ...at(tableX, TABLE_Z - 0.2), y: 1.2 },
      { ...at(BOARD.x, 0.95), y: 1.3 },
    ],
    waiting,
    lounge,
    anchors,
    corridorX: round(ox + CORRIDOR),
    world: w,
    level,
    hall: { width: round(HALL_W), depth: round(hallD) },
    cell: CELL,
    origin: { x: round(ox), z: round(oz) },
    gridCols,
    gridRows,
    zones,
    emptyDesks: desks,
    meeting,
    shop: {
      counter: level >= 5 ? place(9.89, 10.1, 0, 90) : place(0.2, SHOP.counterZ, 0, 90),
      coatRack: place(SHOP.coatRack.x, SHOP.coatRack.z),
    },
    decor,
    fixtures,
    outside,
    collab,
    meetingRoom,
    terrace,
    lobby,
    executive,
    corridor: {
      x: round(ox + CORRIDOR), fromZ: round(oz + BOARD.spotsZ[0]), toZ: round(oz + lastWayZ),
      aisleZ: round(oz + mainAisle), aisleEndX: round(ox + aisleEndX),
    },
    obstacles,
    facilities,
  };
}

/** Same order everywhere: supervisor first, then by id (plain code-unit order, not locale order). */
function byKey(a: PlanMember, b: PlanMember): number {
  if (Boolean(a.isSupervisor) !== Boolean(b.isSupervisor)) return a.isSupervisor ? -1 : 1;
  return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
}

/** Who gets into the room first when more than 20 are present (same order as the older layout). */
const SCREEN_PRIORITY: Record<Activity, number> = {
  waitingUser: 0, working: 1, paused: 1, partly: 1, waitingColleague: 2, offline: 3, resting: 4, absent: 9,
};

/**
 * Places members in the office. Pure: the same world, members (in any order), `seats` and `previous`
 * always give the same result.
 *
 * - Absent members are not placed. Of the others at most 20 come in, by urgency (waiting for the user,
 *   working, waiting for a colleague, offline, resting); ties go to people already in the room
 *   (`previous`), then supervisor first, then by id. The rest are `offscreen`.
 * - Everyone in the room has a desk (0–19 in the hall, or 20–21 in the L6 executive offices). With no
 *   seat hints (or all `'staff'`), seating is unchanged: the supervisor sits at desk 0, people in
 *   `previous` keep their desk, and newcomers take the lowest free desk in id order. With hints:
 *   - `'exec'` takes the L6 executive offices (supervisor first, then rank asc, then id); before L6 or
 *     once full, they take the first row (0–4), then the lowest free desk.
 *   - `'lead'` takes the leftmost column of each row (0, 5, 10, 15), by rank asc then id, then the
 *     lowest free desk. At level 0, where the room is only as deep as its people need, only the rows
 *     it has anyway count: a title never makes the small office deeper.
 *   - People in `previous` keep their desk only when their hint did not change and the desk is still
 *     valid (an `'exec'` moves into an executive office when the room reaches L6).
 * - `zoneOf` says where each person should be. Board, lounge, meeting, terrace and lobby have fixed
 *   places; people keep their place from `previous`, newcomers take the lowest free one, and when a
 *   zone is full (or locked, or has no places, like the shop) the person stays at their own desk.
 */
export function planOffice<M extends PlanMember>(
  world: OfficeWorld | null | undefined,
  members: readonly M[],
  options: PlanOfficeOptions<M> = {},
): OfficePlanLayout {
  const w = world ?? DEFAULT_OFFICE_WORLD;
  const zoneOf: ZoneOf<M> = options.zoneOf ?? defaultZoneOf;
  const previous = options.previous;
  const seats = options.seats;

  const seen = new Set<string>();
  const present = members.filter(m => m.activity !== 'absent').slice().sort(byKey)
    .filter(m => (seen.has(m.id) ? false : (seen.add(m.id), true)));
  const wasIn = (m: PlanMember) => (previous?.has(m.id) ? 0 : 1);
  const ranked = present.slice().sort((a, b) =>
    SCREEN_PRIORITY[a.activity] - SCREEN_PRIORITY[b.activity] || wasIn(a) - wasIn(b) || byKey(a, b));
  const shownIds = new Set(ranked.slice(0, MAX_ON_SCREEN).map(m => m.id));
  const shown = present.filter(m => shownIds.has(m.id));
  const offscreen = present.filter(m => !shownIds.has(m.id)).map(m => m.id);

  // Desks (0–19 hall, 20–21 L6 executive offices).
  const hintOf = (m: PlanMember): SeatHint => seats?.get(m.id)?.hint ?? 'staff';
  const cmpId = (a: PlanMember, b: PlanMember) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);
  const cmpRank = (a: PlanMember, b: PlanMember) => {
    const ra = seats?.get(a.id)?.rank ?? null;
    const rb = seats?.get(b.id)?.rank ?? null;
    if (ra === rb) return 0;
    if (ra === null) return 1;
    if (rb === null) return -1;
    return ra - rb;
  };
  const byExec = (a: PlanMember, b: PlanMember) =>
    (Boolean(a.isSupervisor) !== Boolean(b.isSupervisor) ? (a.isSupervisor ? -1 : 1) : 0)
    || cmpRank(a, b)
    || cmpId(a, b);
  const byLead = (a: PlanMember, b: PlanMember) => cmpRank(a, b) || cmpId(a, b);
  const execOffices = w.level === 6 ? 2 : 0;

  const deskOf = new Map<string, number>();
  const taken = new Set<number>();
  const take = (id: string, desk: number) => { deskOf.set(id, desk); taken.add(desk); };
  const pickFrom = (candidates: readonly number[]): number | null => {
    for (const d of candidates) if (!taken.has(d)) return d;
    return null;
  };
  const firstFreeHall = (): number => {
    let d = 0;
    while (taken.has(d)) d++;
    return d;
  };

  // (a) Supervisor sits at desk 0 unless entering an executive office at L6.
  const supervisor = shown.find(m => m.isSupervisor);
  if (supervisor && !(hintOf(supervisor) === 'exec' && execOffices > 0)) take(supervisor.id, 0);

  // (b) Previous desks, kept when hint is unchanged and desk is still valid.
  for (const m of shown) {
    if (deskOf.has(m.id)) continue;
    const p = previous?.get(m.id);
    if (!p) continue;
    const hint = hintOf(m);
    if ((p.hint ?? 'staff') !== hint) continue;
    const d = p.desk;
    if (typeof d !== 'number' || !Number.isInteger(d) || taken.has(d)) continue;
    if (hint === 'exec' && execOffices > 0 && d < MAX_ON_SCREEN) continue;
    const valid = (d >= 0 && d < MAX_ON_SCREEN)
      || (d >= MAX_ON_SCREEN && d < MAX_ON_SCREEN + execOffices && hint === 'exec');
    if (valid) take(m.id, d);
  }

  // (c) Remaining execs into L6 executive offices.
  const remainingExec = shown.filter(m => !deskOf.has(m.id) && hintOf(m) === 'exec').sort(byExec);
  if (execOffices > 0) {
    const officeSlots = Array.from({ length: execOffices }, (_, i) => MAX_ON_SCREEN + i);
    for (const m of remainingExec) {
      const d = pickFrom(officeSlots);
      if (d === null) break;
      take(m.id, d);
    }
  }

  // (d) Remaining execs into first row (0–4), else lowest free desk.
  const firstRow = Array.from({ length: DESK_COLS }, (_, c) => c);
  for (const m of remainingExec) {
    if (deskOf.has(m.id)) continue;
    take(m.id, pickFrom(firstRow) ?? firstFreeHall());
  }

  // (e) Leads into leftmost column (0, 5, 10, 15), else lowest free desk.
  const leadRows = w.level >= 1 ? DESK_ROWS : deskRowsFor(w, shown.length - 1);
  const leftCol = Array.from({ length: leadRows }, (_, r) => r * DESK_COLS);
  const remainingLead = shown.filter(m => !deskOf.has(m.id) && hintOf(m) === 'lead').sort(byLead);
  for (const m of remainingLead) {
    take(m.id, pickFrom(leftCol) ?? firstFreeHall());
  }

  // (f) Everyone else into lowest free desk in shown order.
  let free = 0;
  for (const m of shown) {
    if (deskOf.has(m.id)) continue;
    while (taken.has(free)) free++;
    take(m.id, free);
  }

  let highest = -1;
  for (const d of deskOf.values()) if (d < MAX_ON_SCREEN && d > highest) highest = d;
  const room = planOfficeRoom(w, deskRowsFor(w, highest));

  // Places in zones.
  const places: Partial<Record<ZoneId, readonly Spot[]>> = {
    board: room.waiting,
    lounge: room.lounge,
    meeting: [...(room.meetingRoom?.seats ?? []), ...(room.meeting?.seats ?? [])],
    terrace: room.terrace?.seats ?? [],
    lobby: room.lobby?.seats ?? [],
  };
  const want = new Map(shown.map(m => [m.id, zoneOf(m)]));
  const slotOf = new Map<string, { zone: ZoneId; slot: number }>();
  for (const zone of ZONE_IDS) {
    const list = places[zone];
    if (!list || list.length === 0) continue;
    const candidates = shown.filter(m => want.get(m.id) === zone);
    const used = new Set<number>();
    for (const m of candidates) {
      const p = previous?.get(m.id);
      if (p && p.zone === zone && p.slot !== null && Number.isInteger(p.slot) && p.slot >= 0 && p.slot < list.length && !used.has(p.slot)) {
        used.add(p.slot);
        slotOf.set(m.id, { zone, slot: p.slot });
      }
    }
    let next = 0;
    for (const m of candidates) {
      if (slotOf.has(m.id)) continue;
      while (used.has(next)) next++;
      if (next >= list.length) break;
      used.add(next);
      slotOf.set(m.id, { zone, slot: next });
    }
  }

  const spots = new Map<string, Spot>();
  const desks: DeskPlace[] = [];
  const offices = new Map<string, number>();
  const seating = new Map<string, SeatRef>();
  const zoneNow = new Map<string, ZoneId>();
  const byDesk = shown.slice().sort((a, b) => deskOf.get(a.id)! - deskOf.get(b.id)!);
  for (const m of byDesk) {
    const desk = deskOf.get(m.id)!;
    const s = slotOf.get(m.id);
    if (desk >= MAX_ON_SCREEN) {
      const officeIndex = desk - MAX_ON_SCREEN;
      const spot = s ? places[s.zone]![s.slot] : room.executive!.offices[officeIndex].seat;
      spots.set(m.id, spot);
      offices.set(m.id, officeIndex);
    } else {
      const slot = room.desks[desk];
      const spot = s ? places[s.zone]![s.slot] : deskSeat(slot, room);
      spots.set(m.id, spot);
      desks.push({ ...slot, memberId: m.id, occupied: spot.kind === 'desk' });
    }
    seating.set(m.id, { desk, zone: s ? s.zone : 'desks', slot: s ? s.slot : null, hint: hintOf(m) });
    zoneNow.set(m.id, s ? s.zone : 'desks');
  }
  const plan: OfficePlan = { ...room, emptyDesks: room.desks.filter((_, i) => !taken.has(i)) };
  return { plan, desks, offices, spots, offscreen, seating, zoneOf: zoneNow };
}

/**
 * planOffice with a memory of the last seating, for the view: people keep their desks and places while
 * others come and go. The memory only ever holds the last result, so a repeated call with the same
 * members gives the same result.
 */
export function createOfficePlanner<M extends PlanMember>(zoneOf?: ZoneOf<M>) {
  let last: OfficeSeating | undefined;
  return (world: OfficeWorld | null | undefined, members: readonly M[], seats?: ReadonlyMap<string, SeatInfo>): OfficePlanLayout => {
    const layout = planOffice(world, members, { zoneOf, previous: last, seats });
    last = layout.seating;
    return layout;
  };
}

// ---- Occupancy grid ----

export const OCCUPANCY = { free: 0, furniture: 1, place: 2, lane: 3, fixture: 4 } as const;

export interface Occupancy {
  cell: number;
  cols: number;
  rows: number;
  origin: Vec2;
  /** One value of OCCUPANCY per cell, row by row from the back-left corner. */
  data: Uint8Array;
  /** Value at a room point; points outside the room are `furniture` (walls). */
  at(x: number, z: number): number;
}

/**
 * The room as a grid: furniture footprints, the places people stand or sit, the lanes they walk
 * (every way out of a place and the corridor), and non-walk-blocking fixtures. Furniture wins over
 * places and lanes, so a lane that ran through a table would show up as a lane point on a furniture
 * cell. `cell` defaults to the 0.4 grid; tests use a finer one.
 */
export function occupancy(plan: OfficePlan, cell: number = plan.cell): Occupancy {
  const cols = Math.round((plan.halfW * 2) / cell);
  const rows = Math.round((plan.halfD * 2) / cell);
  const data = new Uint8Array(cols * rows);
  const { origin } = plan;
  const index = (x: number, z: number) => {
    const c = Math.floor((x - origin.x) / cell + 1e-9);
    const r = Math.floor((z - origin.z) / cell + 1e-9);
    return c < 0 || r < 0 || c >= cols || r >= rows ? -1 : r * cols + c;
  };
  const fillBounds = (b: Bounds, v: number, onlyFree: boolean) => {
    const c0 = Math.max(0, Math.floor((b.minX - origin.x) / cell + 1e-9));
    const c1 = Math.min(cols - 1, Math.ceil((b.maxX - origin.x) / cell - 1e-9) - 1);
    const r0 = Math.max(0, Math.floor((b.minZ - origin.z) / cell + 1e-9));
    const r1 = Math.min(rows - 1, Math.ceil((b.maxZ - origin.z) / cell - 1e-9) - 1);
    for (let r = r0; r <= r1; r++) {
      for (let c = c0; c <= c1; c++) {
        const i = r * cols + c;
        if (!onlyFree || data[i] === OCCUPANCY.free) data[i] = v;
      }
    }
  };
  for (const o of plan.obstacles) fillBounds(o, OCCUPANCY.furniture, false);
  for (const rect of plan.outside) {
    fillBounds({
      minX: origin.x + rect.col * plan.cell,
      maxX: origin.x + (rect.col + rect.cols) * plan.cell,
      minZ: origin.z + rect.row * plan.cell,
      maxZ: origin.z + (rect.row + rect.rows) * plan.cell,
    }, OCCUPANCY.furniture, false);
  }
  const mark = (x: number, z: number, v: number) => {
    const i = index(x, z);
    if (i >= 0 && data[i] === OCCUPANCY.free) data[i] = v;
  };
  const line = (a: Vec2, b: Vec2) => {
    const steps = Math.max(1, Math.ceil(Math.hypot(b.x - a.x, b.z - a.z) / (cell / 4)));
    for (let k = 0; k <= steps; k++) mark(a.x + ((b.x - a.x) * k) / steps, a.z + ((b.z - a.z) * k) / steps, OCCUPANCY.lane);
  };
  const all = [
    ...plan.desks.map(d => deskSeat(d, plan)),
    ...plan.waiting,
    ...plan.lounge,
    ...(plan.meeting?.seats ?? []),
    ...(plan.meetingRoom?.seats ?? []),
    ...(plan.terrace?.seats ?? []),
    ...(plan.lobby?.seats ?? []),
    ...(plan.lobby ? [plan.lobby.entrance] : []),
    ...(plan.executive?.offices.map(o => o.seat) ?? []),
    ...plan.facilities.flatMap(f => f.spots.map(s => s.spot)),
  ];
  for (const s of all) mark(s.x, s.z, OCCUPANCY.place);
  for (const s of all) {
    let prev: Vec2 = s;
    for (const p of s.way) { line(prev, p); prev = p; }
  }
  const k = plan.corridor;
  line({ x: k.x, z: k.fromZ }, { x: k.x, z: k.toZ });
  line({ x: k.x, z: k.aisleZ }, { x: k.aisleEndX, z: k.aisleZ });
  for (const f of plan.fixtures) fillBounds(f, OCCUPANCY.fixture, true);
  for (const f of plan.facilities) for (const t of f.things) if (!t.solid) fillBounds(t, OCCUPANCY.fixture, true);
  return {
    cell, cols, rows, origin, data,
    at: (x, z) => {
      const i = index(x, z);
      return i < 0 ? OCCUPANCY.furniture : data[i];
    },
  };
}

/**
 * What the camera frames for a zone key, or null when the zone is locked. The zone's own cells, except: the
 * terrace frames its furnished middle (benches and the table, 0.8 around them), the lobby reaches the front door.
 */
export function zoneBounds(plan: OfficePlan, id: ZoneId): Bounds | null {
  const zone = plan.zones[id];
  if (!zone) return null;
  const b = zone.bounds;
  if (id === 'lobby') return { ...b, maxZ: round(plan.origin.z + plan.halfD * 2) };
  if (id === 'terrace') {
    const things = [...plan.fixtures.filter(f => f.what === 'bench'), ...plan.obstacles.filter(o => o.what === 'terraceTable')];
    if (things.length > 0) {
      return {
        ...b,
        minX: round(Math.max(b.minX, Math.min(...things.map(t => t.minX)) - 0.8)),
        maxX: round(Math.min(b.maxX, Math.max(...things.map(t => t.maxX)) + 0.8)),
      };
    }
  }
  return b;
}
