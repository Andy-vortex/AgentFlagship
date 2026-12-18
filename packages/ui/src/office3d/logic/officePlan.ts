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
import type { Activity } from './members.ts';
import {
  MAX_ON_SCREEN, PLAN, deskSeat,
  type AnchorName, type DeskPlace, type DeskSlot, type OfficeLayout, type Placement, type RoomPlan, type Spot, type Vec2,
} from './layout.ts';

/** Side of one grid cell, in room units. Zones, furniture places and the occupancy grid use it. */
export const CELL = 0.4;
export const DESK_COLS = 5;
export const DESK_ROWS = MAX_ON_SCREEN / DESK_COLS;

/** The five zones. The order is the order of the zone keys 1–5 of the camera. */
export const ZONE_IDS = ['desks', 'board', 'meeting', 'lounge', 'shop'] as const;
export type ZoneId = (typeof ZONE_IDS)[number];

/**
 * What of the world the plan needs. Rooms and placements come with save format v8 (stage 4); until
 * then the office is drawn with DEFAULT_OFFICE_WORLD.
 */
export interface OfficeWorld {
  /** 「大开间」 unlocked: all four desk rows are laid out even when empty, plus the meeting table and the decor corner. */
  hall: boolean;
}
export const DEFAULT_OFFICE_WORLD: OfficeWorld = Object.freeze({ hall: false });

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
  what: 'desk' | 'meetingTable' | 'lowTable' | 'coffeeBar' | 'shopCounter';
}

export interface OfficePlan extends RoomPlan {
  world: OfficeWorld;
  cell: number;
  /** Room coordinates of the back-left corner of cell (0, 0). */
  origin: Vec2;
  gridCols: number;
  gridRows: number;
  /** Zones of this room; a locked zone (meeting without the hall) is missing. */
  zones: Partial<Record<ZoneId, Zone>>;
  /** Desk places laid out but not taken by anyone (not drawn by the scene yet). */
  emptyDesks: DeskSlot[];
  /** Meeting table and its six seats; null while the hall is locked. */
  meeting: { table: Vec2 & { width: number; depth: number }; seats: Spot[] } | null;
  /** Shop counter and coat rack by the door. The coat rack stands on the `doorSide` anchor. */
  shop: { counter: Placement; coatRack: Placement };
  /** Corner for plants and ornaments next to the meeting table; null while the hall is locked. */
  decor: CellRect | null;
  /**
   * The L-shaped corridor: the long leg runs along x = `corridorX` from `fromZ` to `toZ`; the short leg
   * is the main aisle at z = `aisleZ` from the corridor to `aisleEndX`.
   */
  corridor: { x: number; fromZ: number; toZ: number; aisleZ: number; aisleEndX: number };
  obstacles: Obstacle[];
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

/** Where a member was placed: the desk always, plus the slot in a zone when not sitting at it. */
export interface SeatRef {
  desk: number;
  zone: ZoneId;
  /** Index into the zone's places (board: `waiting`, lounge: `lounge`, meeting: `meeting.seats`); null at the desk. */
  slot: number | null;
}
export type OfficeSeating = ReadonlyMap<string, SeatRef>;

export interface OfficePlanLayout extends OfficeLayout {
  plan: OfficePlan;
  /** Pass back as `previous` next time, so people keep their desks and places while others come and go. */
  seating: OfficeSeating;
  /** Zone each drawn person is in now (after overflow: a person whose zone is full is at `desks`). */
  zoneOf: ReadonlyMap<string, ZoneId>;
}

export interface PlanOfficeOptions<M extends PlanMember> {
  zoneOf?: ZoneOf<M>;
  previous?: OfficeSeating;
}

// ---- Measures (local coordinates: x from the left wall, z from the back wall) ----

const WIDTH = 7.2;
const LEFT_W = 2.4;
/** x of the corridor's long leg: the border between the left strip and the desks. */
const CORRIDOR = LEFT_W;
const DESK_X0 = LEFT_W + 0.2;
const MIN_DEPTH = 4.4;
const HALL_DEPTH = 7.2;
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

/** Desk rows a room needs: two for a small office, more as desks further back are taken, four with the hall. */
export function deskRowsFor(world: OfficeWorld, highestDesk: number): number {
  const used = highestDesk < 0 ? 0 : Math.floor(highestDesk / DESK_COLS) + 1;
  return Math.min(DESK_ROWS, Math.max(world.hall ? DESK_ROWS : 2, used));
}

/** The room for `rows` desk rows (1–4) in this world, without anyone in it. */
export function planOfficeRoom(world: OfficeWorld | null | undefined, rows: number): OfficePlan {
  const w = world ?? DEFAULT_OFFICE_WORLD;
  const hall = w.hall;
  const deskRows = hall ? DESK_ROWS : Math.max(1, Math.min(DESK_ROWS, Math.floor(rows)));
  const mainAisle = aisleZ(deskRows - 1);
  const depth = hall ? HALL_DEPTH : ceilCell(Math.max(MIN_DEPTH, mainAisle + PLAN.frontAir));
  const ox = -WIDTH / 2;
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

  // Lounge: sofa first, then the stools, then standing at the coffee bar (8 places).
  const frontPath = SOFA.z + 0.33;
  const lounge: Spot[] = [];
  for (let i = 0; i < SOFA.seats; i++) {
    const x = SOFA.x0 + PLAN.seatPitch * i;
    lounge.push({ ...at(x, SOFA.z), kind: 'lounge', rotationY: 0, pose: 'sit', way: way([x, frontPath], [CORRIDOR, frontPath]) });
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

  // Meeting table: two seats on each long side, one at each end.
  let meeting: OfficePlan['meeting'] = null;
  if (hall) {
    const { x: tx, z: tz, width, depth: td } = MEETING;
    const back = tz - td / 2 - 0.25;
    const front = tz + td / 2 + 0.25;
    const seat = (x: number, z: number, rotationY: number, w: Vec2[]): Spot => ({ ...at(x, z), kind: 'meeting', rotationY, pose: 'sit', way: w });
    meeting = {
      table: { ...at(tx, tz), width, depth: td },
      seats: [
        seat(tx - 0.3, back, 0, way([tx - 0.3, mainAisle], [CORRIDOR, mainAisle])),
        seat(tx + 0.3, back, 0, way([tx + 0.3, mainAisle], [CORRIDOR, mainAisle])),
        seat(tx - width / 2 - 0.25, tz, FACE_RIGHT, way([CORRIDOR, tz])),
        seat(tx + width / 2 + 0.25, tz, -FACE_RIGHT, way([tx + width / 2 + 0.25, mainAisle], [CORRIDOR, mainAisle])),
        seat(tx - 0.3, front, FACE_WINDOWS, way([tx - 0.3, MEETING_FRONT_PATH], [CORRIDOR, MEETING_FRONT_PATH])),
        seat(tx + 0.3, front, FACE_WINDOWS, way([tx + 0.3, MEETING_FRONT_PATH], [CORRIDOR, MEETING_FRONT_PATH])),
      ],
    };
  }

  // Zones in cells.
  const gridCols = Math.round(WIDTH / CELL);
  const gridRows = Math.round(depth / CELL);
  const meetingRow = Math.round(ceilCell(mainAisle) / CELL);
  const leftCols = Math.round(LEFT_W / CELL);
  const rects: Partial<Record<ZoneId, CellRect>> = {
    desks: { col: leftCols, row: 0, cols: gridCols - leftCols, rows: hall ? meetingRow : gridRows },
    board: { col: 2, row: 0, cols: leftCols - 2, rows: 4 },
    lounge: { col: 0, row: 4, cols: leftCols, rows: gridRows - 4 },
    shop: { col: 0, row: 0, cols: 2, rows: 4 },
  };
  if (hall) rects.meeting = { col: leftCols, row: meetingRow, cols: 6, rows: gridRows - meetingRow };
  const decor: CellRect | null = hall ? { col: leftCols + 6, row: meetingRow, cols: gridCols - leftCols - 6, rows: gridRows - meetingRow } : null;
  const zones: Partial<Record<ZoneId, Zone>> = {};
  for (const id of ZONE_IDS) {
    const c = rects[id];
    if (!c) continue;
    const b = bounds(c.col * CELL, (c.col + c.cols) * CELL, c.row * CELL, (c.row + c.rows) * CELL);
    zones[id] = { id, cells: c, bounds: b, center: { x: round((b.minX + b.maxX) / 2), z: round((b.minZ + b.maxZ) / 2) } };
  }

  const obstacles: Obstacle[] = desks.map(d => ({
    what: 'desk' as const,
    minX: round(d.x - DESK_HALF.x), maxX: round(d.x + DESK_HALF.x), minZ: round(d.z - DESK_HALF.z), maxZ: round(d.z + DESK_HALF.z),
  }));
  const tableX = SOFA.x0 + PLAN.seatPitch;
  obstacles.push({ what: 'lowTable', ...bounds(tableX - 0.31, tableX + 0.31, TABLE_Z - 0.17, TABLE_Z + 0.17) });
  obstacles.push({ what: 'coffeeBar', ...bounds(0, 0.42, BAR_Z - 0.3, BAR_Z + 0.3) });
  obstacles.push({ what: 'shopCounter', ...bounds(0, 0.42, SHOP.counterZ - 0.3, SHOP.counterZ + 0.3) });
  if (hall) {
    obstacles.push({ what: 'meetingTable', ...bounds(MEETING.x - MEETING.width / 2, MEETING.x + MEETING.width / 2, MEETING.z - MEETING.depth / 2, MEETING.z + MEETING.depth / 2) });
  }

  const right = WIDTH - 0.24;
  const anchors: Record<AnchorName, Placement> = {
    doorSide: place(SHOP.coatRack.x, SHOP.coatRack.z),
    frontRight: place(WIDTH - 0.3, depth - 0.3),
    rightMid: place(right, Math.max(1.8, depth / 2), 0, -90),
    frontMid: hall ? place(5.2, depth - 0.3) : place(DESK_X0 + 0.5, depth - 0.25),
    frontMid2: hall ? place(6.0, depth - 0.3) : place(DESK_X0 + 1.3, depth - 0.25),
    sofaEnd: place(0.24, depth - 0.24, 0, 30),
    tableTop: place(SOFA.x0 + 0.2, TABLE_Z, 0.17, 20),
    barTop: place(0.16, BAR_Z + 0.1, 0.42, 90),
    corridorFront: place(DESK_X0 + 0.15, Math.min(depth - 0.3, mainAisle + 0.35)),
    rightAisle: place(right, aisleZ(0) + 0.05),
    rightFront2: place(right, depth - 0.75),
    aisleEnd: place(right, 0.85),
    loungeFront: place(1.95, depth - 0.2),
  };

  const lastWayZ = hall ? MEETING_FRONT_PATH : Math.max(mainAisle, TABLE_Z + 0.44);
  return {
    halfW: round(WIDTH / 2),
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
    cell: CELL,
    origin: { x: round(ox), z: round(oz) },
    gridCols,
    gridRows,
    zones,
    emptyDesks: desks,
    meeting,
    shop: { counter: place(0.2, SHOP.counterZ, 0, 90), coatRack: place(SHOP.coatRack.x, SHOP.coatRack.z) },
    decor,
    corridor: {
      x: round(ox + CORRIDOR), fromZ: round(oz + BOARD.spotsZ[0]), toZ: round(oz + lastWayZ),
      aisleZ: round(oz + mainAisle), aisleEndX: round(ox + deskX(DESK_COLS - 1)),
    },
    obstacles,
  };
}

/** Same order everywhere: supervisor first, then by id (plain code-unit order, not locale order). */
function byKey(a: PlanMember, b: PlanMember): number {
  if (Boolean(a.isSupervisor) !== Boolean(b.isSupervisor)) return a.isSupervisor ? -1 : 1;
  return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
}

/** Who gets into the room first when more than 20 are present (same order as the older layout). */
const SCREEN_PRIORITY: Record<Activity, number> = {
  waitingUser: 0, working: 1, waitingColleague: 2, offline: 3, resting: 4, absent: 9,
};

/**
 * Places members in the office. Pure: the same world, members (in any order) and `previous` always give
 * the same result.
 *
 * - Absent members are not placed. Of the others at most 20 come in, by urgency (waiting for the user,
 *   working, waiting for a colleague, offline, resting); ties go to people already in the room
 *   (`previous`), then supervisor first, then by id. The rest are `offscreen`.
 * - Everyone in the room has a desk. The supervisor sits at desk 0 (first row, nearest the board);
 *   people in `previous` keep their desk; newcomers take the lowest free desk in id order. A change of
 *   activity never changes a desk.
 * - `zoneOf` says where each person should be. Board, lounge and meeting have fixed places; people keep
 *   their place from `previous`, newcomers take the lowest free one, and when a zone is full (or locked,
 *   or has no places, like the shop) the person stays at their own desk.
 */
export function planOffice<M extends PlanMember>(
  world: OfficeWorld | null | undefined,
  members: readonly M[],
  options: PlanOfficeOptions<M> = {},
): OfficePlanLayout {
  const w = world ?? DEFAULT_OFFICE_WORLD;
  const zoneOf: ZoneOf<M> = options.zoneOf ?? defaultZoneOf;
  const previous = options.previous;

  const seen = new Set<string>();
  const present = members.filter(m => m.activity !== 'absent').slice().sort(byKey)
    .filter(m => (seen.has(m.id) ? false : (seen.add(m.id), true)));
  const wasIn = (m: PlanMember) => (previous?.has(m.id) ? 0 : 1);
  const ranked = present.slice().sort((a, b) =>
    SCREEN_PRIORITY[a.activity] - SCREEN_PRIORITY[b.activity] || wasIn(a) - wasIn(b) || byKey(a, b));
  const shownIds = new Set(ranked.slice(0, MAX_ON_SCREEN).map(m => m.id));
  const shown = present.filter(m => shownIds.has(m.id));
  const offscreen = present.filter(m => !shownIds.has(m.id)).map(m => m.id);

  // Desks.
  const deskOf = new Map<string, number>();
  const taken = new Set<number>();
  const take = (id: string, desk: number) => { deskOf.set(id, desk); taken.add(desk); };
  const supervisor = shown.find(m => m.isSupervisor);
  if (supervisor) take(supervisor.id, 0);
  for (const m of shown) {
    if (deskOf.has(m.id)) continue;
    const d = previous?.get(m.id)?.desk;
    if (typeof d === 'number' && Number.isInteger(d) && d >= 0 && d < MAX_ON_SCREEN && !taken.has(d)) take(m.id, d);
  }
  let free = 0;
  for (const m of shown) {
    if (deskOf.has(m.id)) continue;
    while (taken.has(free)) free++;
    take(m.id, free);
  }

  const highest = Math.max(-1, ...deskOf.values());
  const room = planOfficeRoom(w, deskRowsFor(w, highest));

  // Places in zones.
  const places: Partial<Record<ZoneId, readonly Spot[]>> = {
    board: room.waiting,
    lounge: room.lounge,
    meeting: room.meeting?.seats ?? [],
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
  const seating = new Map<string, SeatRef>();
  const zoneNow = new Map<string, ZoneId>();
  const byDesk = shown.slice().sort((a, b) => deskOf.get(a.id)! - deskOf.get(b.id)!);
  for (const m of byDesk) {
    const desk = deskOf.get(m.id)!;
    const slot = room.desks[desk];
    const s = slotOf.get(m.id);
    const spot = s ? places[s.zone]![s.slot] : deskSeat(slot, room);
    spots.set(m.id, spot);
    desks.push({ ...slot, memberId: m.id, occupied: spot.kind === 'desk' });
    seating.set(m.id, { desk, zone: s ? s.zone : 'desks', slot: s ? s.slot : null });
    zoneNow.set(m.id, s ? s.zone : 'desks');
  }
  const plan: OfficePlan = { ...room, emptyDesks: room.desks.filter((_, i) => !taken.has(i)) };
  return { plan, desks, spots, offscreen, seating, zoneOf: zoneNow };
}

/**
 * planOffice with a memory of the last seating, for the view: people keep their desks and places while
 * others come and go. The memory only ever holds the last result, so a repeated call with the same
 * members gives the same result.
 */
export function createOfficePlanner<M extends PlanMember>(zoneOf?: ZoneOf<M>) {
  let last: OfficeSeating | undefined;
  return (world: OfficeWorld | null | undefined, members: readonly M[]): OfficePlanLayout => {
    const layout = planOffice(world, members, { zoneOf, previous: last });
    last = layout.seating;
    return layout;
  };
}

// ---- Occupancy grid ----

export const OCCUPANCY = { free: 0, furniture: 1, place: 2, lane: 3 } as const;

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
 * The room as a grid: furniture footprints, the places people stand or sit, and the lanes they walk
 * (every way out of a place and the corridor). Furniture wins over places and lanes, so a lane that ran
 * through a table would show up as a lane point on a furniture cell. `cell` defaults to the 0.4 grid;
 * tests use a finer one.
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
  for (const o of plan.obstacles) {
    const c0 = Math.max(0, Math.floor((o.minX - origin.x) / cell + 1e-9));
    const c1 = Math.min(cols - 1, Math.ceil((o.maxX - origin.x) / cell - 1e-9) - 1);
    const r0 = Math.max(0, Math.floor((o.minZ - origin.z) / cell + 1e-9));
    const r1 = Math.min(rows - 1, Math.ceil((o.maxZ - origin.z) / cell - 1e-9) - 1);
    for (let r = r0; r <= r1; r++) for (let c = c0; c <= c1; c++) data[r * cols + c] = OCCUPANCY.furniture;
  }
  const mark = (x: number, z: number, v: number) => {
    const i = index(x, z);
    if (i >= 0 && data[i] === OCCUPANCY.free) data[i] = v;
  };
  const line = (a: Vec2, b: Vec2) => {
    const steps = Math.max(1, Math.ceil(Math.hypot(b.x - a.x, b.z - a.z) / (cell / 4)));
    for (let k = 0; k <= steps; k++) mark(a.x + ((b.x - a.x) * k) / steps, a.z + ((b.z - a.z) * k) / steps, OCCUPANCY.lane);
  };
  const all = [...plan.desks.map(d => deskSeat(d, plan)), ...plan.waiting, ...plan.lounge, ...(plan.meeting?.seats ?? [])];
  for (const s of all) mark(s.x, s.z, OCCUPANCY.place);
  for (const s of all) {
    let prev: Vec2 = s;
    for (const p of s.way) { line(prev, p); prev = p; }
  }
  const k = plan.corridor;
  line({ x: k.x, z: k.fromZ }, { x: k.x, z: k.toZ });
  line({ x: k.x, z: k.aisleZ }, { x: k.aisleEndX, z: k.aisleZ });
  return {
    cell, cols, rows, origin, data,
    at: (x, z) => {
      const i = index(x, z);
      return i < 0 ? OCCUPANCY.furniture : data[i];
    },
  };
}

/** Room bounds of a zone, or null when the zone is locked in this room. For the camera's zone keys. */
export function zoneBounds(plan: OfficePlan, id: ZoneId): Bounds | null {
  return plan.zones[id]?.bounds ?? null;
}
