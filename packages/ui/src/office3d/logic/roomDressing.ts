// Pure dressing plan for the multi-level office (WU2): turns an OfficePlan into the list of
// room surfaces, partitions, furniture, lamps, model pieces and nameplate to draw, without
// importing three or React. Every position and size comes from the plan's own bounds and origin.
import { blockedCells } from './furnitureGrid.ts';
import { SEAT_Y, type Placement } from './layout.ts';
import type { Bounds, CellRect, FixtureKind, Obstacle, OfficePlan } from './officePlan.ts';

export const WALL_FACE = 0.046;
export const DESK_TOP = 0.384; // = scene/instancing.ts:17
export const SEAT_TOP = { chair: SEAT_Y + 0.11, sofa: SEAT_Y + 0.10, bench: SEAT_Y + 0.08 } as const;

export type DressKind =
  | 'floor' | 'doormat' | 'partition' | 'notchWall' | 'wallArt' | 'doorPlate'
  | 'chair' | 'collabTable' | 'meetingTable' | 'tableProps'
  | 'longSofa' | 'armchair' | 'waitingSofa' | 'tv' | 'roomBoard'
  | 'railing' | 'planter' | 'umbrellaTable' | 'bench'
  | 'reception' | 'nameplate' | 'shopCounter' | 'execDesk' | 'bookcase' | 'plant';

export type DressArea = 'shop' | 'collab' | 'loungeWing' | 'meetingRoom' | 'terrace' | 'lobby' | 'executive';

export interface DressItem {
  kind: DressKind;
  /** flat: lies on the floor (<= 0.012 high); solid / seat: stands on cells no furniture may take; wall: hangs on a wall. */
  mount: 'flat' | 'solid' | 'seat' | 'wall';
  area: DressArea | 'hall';
  /** Executive office 0 or 1 for things in an executive office, else null. */
  office: 0 | 1 | null;
  x: number; z: number;
  /** Height of its lowest point above the floor (0 for things standing on the floor). */
  y: number;
  rotationY: number;
  width: number; depth: number; height: number;
  footprint: Bounds;
  /** The plan's bounds it is drawn from (an obstacle, a fixture, a zone, a wall), null when derived from a point. */
  source: Bounds | null;
  seatTop: number | null;
  surface: 'rug' | 'carpet' | 'deck' | 'tiles' | 'mat' | null;
  variant: number;
}

export interface RoomDressing {
  /** Floor and slab rectangles: one for a plain room, two for the L-shaped L5. */
  footprint: Bounds[];
  items: DressItem[];
  glows: Array<{ x: number; y: number; z: number; radius: number }>;
  pieces: Array<{ id: string; model: 'plantSmall2' | 'computerScreen' | 'bear'; at: Placement; scale: number }>;
  nameplate: { x: number; y: number; z: number; rotationY: number; width: number; height: number } | null;
}

export const DRAWN_OBSTACLES: Readonly<Record<Obstacle['what'], readonly DressKind[]>> = {
  desk: [],
  lowTable: [],
  coffeeBar: [],
  meetingTable: ['collabTable', 'tableProps'],
  meetingRoomTable: ['meetingTable', 'tableProps'],
  shopCounter: ['shopCounter'],
  wall: ['partition'],
  railing: ['railing'],
  planter: ['planter'],
  terraceTable: ['umbrellaTable'],
  reception: ['reception'],
  execDesk: ['execDesk'],
  bookcase: ['bookcase'],
  // Drawn by scene/facilityParts.ts (block U10).
  facility: [],
};

export const DRAWN_FIXTURES: Readonly<Record<FixtureKind, DressKind>> = {
  longSofa: 'longSofa',
  armchair: 'armchair',
  tv: 'tv',
  roomBoard: 'roomBoard',
  bench: 'bench',
  waitingSofa: 'waitingSofa',
  nameplate: 'nameplate',
  plant: 'plant',
  chair: 'chair',
};

const SEAT_KINDS = new Set<DressKind>(['chair', 'longSofa', 'armchair', 'waitingSofa', 'bench']);

const KIND_HEIGHT: Record<DressKind, number> = {
  floor: 0.006,
  doormat: 0.006,
  partition: 0.88,
  notchWall: 0.88,
  wallArt: 0.28,
  doorPlate: 0.12,
  chair: 0.53,
  collabTable: DESK_TOP,
  meetingTable: DESK_TOP,
  tableProps: 0.12,
  longSofa: 0.48,
  armchair: 0.48,
  waitingSofa: 0.48,
  tv: 0.99,
  roomBoard: 1.1,
  railing: 0.66,
  planter: 0.53,
  umbrellaTable: 1.25,
  bench: 0.42,
  reception: 0.6,
  nameplate: 1.0,
  shopCounter: 0.98,
  execDesk: 0.56,
  bookcase: 0.92,
  plant: 0.01,
};

const DEG = Math.PI / 180;
const RAD_TO_DEG = 180 / Math.PI;
const AREA_PRIORITY: readonly DressArea[] = ['executive', 'meetingRoom', 'lobby', 'terrace', 'loungeWing', 'collab', 'shop'];

function cellRectBounds(plan: OfficePlan, rect: CellRect): Bounds {
  return {
    minX: plan.origin.x + rect.col * plan.cell,
    maxX: plan.origin.x + (rect.col + rect.cols) * plan.cell,
    minZ: plan.origin.z + rect.row * plan.cell,
    maxZ: plan.origin.z + (rect.row + rect.rows) * plan.cell,
  };
}

function insetBounds(b: Bounds, padX: number, padZ: number = padX): Bounds {
  return { minX: b.minX + padX, maxX: b.maxX - padX, minZ: b.minZ + padZ, maxZ: b.maxZ - padZ };
}

function copyBounds(b: Bounds): Bounds {
  return { minX: b.minX, maxX: b.maxX, minZ: b.minZ, maxZ: b.maxZ };
}

function dimsFromBounds(b: Bounds, rotationY: number): { x: number; z: number; width: number; depth: number } {
  const dx = b.maxX - b.minX;
  const dz = b.maxZ - b.minZ;
  const turned = Math.abs(Math.sin(rotationY)) > 0.5;
  return {
    x: (b.minX + b.maxX) / 2,
    z: (b.minZ + b.maxZ) / 2,
    width: turned ? dz : dx,
    depth: turned ? dx : dz,
  };
}

function toRoom(item: { x: number; y: number; z: number; rotationY: number }, lx: number, ly: number, lz: number): { x: number; y: number; z: number } {
  const c = Math.cos(item.rotationY);
  const s = Math.sin(item.rotationY);
  return {
    x: item.x + lx * c + lz * s,
    y: item.y + ly,
    z: item.z - lx * s + lz * c,
  };
}

function containsPoint(b: Bounds, x: number, z: number, margin = 0): boolean {
  return x >= b.minX - margin && x <= b.maxX + margin && z >= b.minZ - margin && z <= b.maxZ + margin;
}

function seatTopFor(kind: DressKind): number | null {
  if (kind === 'chair') return SEAT_TOP.chair;
  if (kind === 'longSofa' || kind === 'armchair' || kind === 'waitingSofa') return SEAT_TOP.sofa;
  if (kind === 'bench') return SEAT_TOP.bench;
  return null;
}

/** Floor and slab rectangles of the building: one rectangle normally, vertical strips when `outside` cuts a corner. */
export function roomFootprint(plan: OfficePlan): Bounds[] {
  const minX = plan.origin.x;
  const maxX = plan.origin.x + plan.halfW * 2;
  const minZ = plan.origin.z;
  const maxZ = plan.origin.z + plan.halfD * 2;
  if (plan.outside.length === 0) return [{ minX, maxX, minZ, maxZ }];
  const outs = plan.outside.map(r => cellRectBounds(plan, r));
  const xs = [minX, maxX, ...outs.flatMap(r => [r.minX, r.maxX])].sort((a, b) => a - b);
  const uniqueX: number[] = [];
  for (const x of xs) {
    if (uniqueX.length === 0 || x - uniqueX[uniqueX.length - 1] > 1e-6) uniqueX.push(x);
  }
  const strips: Bounds[] = [];
  for (let i = 0; i + 1 < uniqueX.length; i++) {
    const x0 = uniqueX[i];
    const x1 = uniqueX[i + 1];
    if (x1 - x0 <= 1e-6) continue;
    let stripMinZ = minZ;
    for (const o of outs) {
      if (o.minX <= x0 + 1e-6 && o.maxX >= x1 - 1e-6 && o.maxZ > stripMinZ) stripMinZ = o.maxZ;
    }
    if (maxZ - stripMinZ > 1e-6) strips.push({ minX: x0, maxX: x1, minZ: stripMinZ, maxZ });
  }
  return strips;
}

/** The dressing without the large desks of these executive offices, whose members have a desk of their own. */
export function withoutExecDesks(dressing: RoomDressing, offices: ReadonlySet<number>): RoomDressing {
  const gone = dressing.items.filter(it => it.kind === 'execDesk' && it.office !== null && offices.has(it.office));
  if (gone.length === 0) return dressing;
  return {
    ...dressing, items: dressing.items.filter(it => !gone.includes(it)),
    // The lamp on it goes, too.
    glows: dressing.glows.filter(g => !gone.some(it => containsPoint(it.footprint, g.x, g.z))),
  };
}

/** New and dressed areas in fixed order: shop, collab, loungeWing, meetingRoom, terrace, lobby, executive. */
export function dressingAreas(plan: OfficePlan): Array<{ area: DressArea; office: 0 | 1 | null; bounds: Bounds }> {
  const out: Array<{ area: DressArea; office: 0 | 1 | null; bounds: Bounds }> = [];
  if (plan.zones.shop) {
    out.push({ area: 'shop', office: null, bounds: copyBounds(plan.zones.shop.bounds) });
  }
  if (plan.collab) {
    out.push({ area: 'collab', office: null, bounds: cellRectBounds(plan, plan.collab) });
  } else if (plan.level >= 1 && plan.level <= 2 && plan.zones.meeting) {
    out.push({ area: 'collab', office: null, bounds: copyBounds(plan.zones.meeting.bounds) });
  }
  const longSofa = plan.fixtures.find(f => f.what === 'longSofa');
  if (longSofa && plan.zones.lounge) {
    const armchair = plan.fixtures.find(f => f.what === 'armchair');
    const minZ = armchair ? Math.min(longSofa.minZ, armchair.minZ) : longSofa.minZ;
    out.push({
      area: 'loungeWing',
      office: null,
      bounds: { minX: plan.zones.lounge.bounds.minX, maxX: plan.zones.lounge.bounds.maxX, minZ, maxZ: plan.zones.lounge.bounds.maxZ },
    });
  }
  if (plan.level >= 3 && plan.zones.meeting) {
    out.push({ area: 'meetingRoom', office: null, bounds: copyBounds(plan.zones.meeting.bounds) });
  }
  if (plan.zones.terrace) {
    out.push({ area: 'terrace', office: null, bounds: copyBounds(plan.zones.terrace.bounds) });
  }
  if (plan.level >= 5 && plan.zones.lobby) {
    out.push({
      area: 'lobby',
      office: null,
      bounds: { ...copyBounds(plan.zones.lobby.bounds), maxZ: plan.origin.z + 2 * plan.halfD },
    });
  }
  if (plan.executive) {
    plan.executive.offices.forEach((o, i) => {
      out.push({ area: 'executive', office: i as 0 | 1, bounds: copyBounds(o.bounds) });
    });
  }
  return out;
}

function nearestQuarterTurn(dx: number, dz: number): number {
  const angle = Math.atan2(dx, dz);
  return Math.round(angle / (Math.PI / 2)) * (Math.PI / 2);
}

/** Turns an OfficePlan into every surface, piece of furniture, lamp glow, model piece and nameplate to draw. */
export function dressRoom(plan: OfficePlan): RoomDressing {
  const footprint = roomFootprint(plan);
  const areas = dressingAreas(plan);
  const byPriority = AREA_PRIORITY.flatMap(a => areas.filter(x => x.area === a));
  const classify = (x: number, z: number): { area: DressArea | 'hall'; office: 0 | 1 | null } => {
    for (const a of byPriority) {
      if (containsPoint(a.bounds, x, z, 0.1)) return { area: a.area, office: a.office };
    }
    return { area: 'hall', office: null };
  };

  const items: DressItem[] = [];
  const glows: RoomDressing['glows'] = [];
  const pieces: RoomDressing['pieces'] = [];
  let nameplate: RoomDressing['nameplate'] = null;

  const pieceCounts = new Map<string, number>();
  const addPiece = (kind: string, model: 'plantSmall2' | 'computerScreen' | 'bear', at: Placement, scale: number) => {
    const n = pieceCounts.get(kind) ?? 0;
    pieceCounts.set(kind, n + 1);
    pieces.push({ id: `wing:${kind}:${n}`, model, at, scale });
  };

  const execOfficeOf = (x: number, z: number) =>
    plan.executive?.offices.find(o => containsPoint(o.bounds, x, z, 1e-6)) ?? null;

  // 1. Obstacles in plan order.
  for (const o of plan.obstacles) {
    const kinds = DRAWN_OBSTACLES[o.what];
    if (kinds.length === 0) continue;
    const cx = (o.minX + o.maxX) / 2;
    const cz = (o.minZ + o.maxZ) / 2;
    let rotationY = 0;
    if (o.what === 'shopCounter') {
      rotationY = plan.shop.counter.rotationY * DEG;
    } else if (o.what === 'reception' && plan.lobby) {
      rotationY = plan.lobby.reception.rotationY * DEG;
    } else if (o.what === 'execDesk') {
      const off = execOfficeOf(cx, cz);
      rotationY = off ? off.seat.rotationY + Math.PI : 0;
    } else if (o.what === 'bookcase') {
      const off = execOfficeOf(cx, cz);
      if (off) {
        const ox = (off.bounds.minX + off.bounds.maxX) / 2;
        const oz = (off.bounds.minZ + off.bounds.maxZ) / 2;
        rotationY = nearestQuarterTurn(ox - cx, oz - cz);
      }
    }
    const { x, z, width, depth } = dimsFromBounds(o, rotationY);
    const loc = classify(x, z);
    const src = copyBounds(o);
    for (const kind of kinds) {
      const y = kind === 'tableProps' ? DESK_TOP : 0;
      const variant = kind === 'tableProps'
        ? (o.what === 'meetingRoomTable' ? (plan.meetingRoom?.seats.length ?? 8) : (plan.meeting?.seats.length ?? 6))
        : 0;
      const item: DressItem = {
        kind,
        mount: 'solid',
        area: loc.area,
        office: loc.office,
        x, z, y, rotationY, width, depth,
        height: KIND_HEIGHT[kind],
        footprint: copyBounds(src),
        source: copyBounds(src),
        seatTop: null,
        surface: null,
        variant,
      };
      items.push(item);

      if (kind === 'railing') {
        const zMid = (o.minZ + o.maxZ) / 2;
        for (let gx = o.minX + 0.2; gx <= o.maxX - 0.2 + 1e-6; gx += 0.4) {
          glows.push({ x: gx, y: 0.64, z: zMid, radius: 0.022 });
        }
      } else if (kind === 'reception') {
        const g = toRoom(item, width / 2 - 0.12, 0.61, -depth / 2 + 0.1);
        glows.push({ ...g, radius: 0.03 });
        const deg = rotationY * RAD_TO_DEG;
        const scr = toRoom(item, 0.15, 0.45, -depth / 2 + 0.12);
        addPiece('reception', 'computerScreen', { ...scr, rotationY: deg + 180 }, 1);
        const pl = toRoom(item, -width / 2 + 0.12, 0.45, -depth / 2 + 0.12);
        addPiece('reception', 'plantSmall2', { ...pl, rotationY: deg }, 1.1);
        const br = toRoom(item, width / 2 - 0.12, 0.45, depth / 2 - 0.12);
        addPiece('reception', 'bear', { ...br, rotationY: deg }, 0.6);
      } else if (kind === 'execDesk') {
        const g = toRoom(item, -width / 2 + 0.1, DESK_TOP + 0.18, -depth / 2 + 0.1);
        glows.push({ ...g, radius: 0.03 });
        const scr = toRoom(item, 0, DESK_TOP, -depth / 2 + 0.12);
        addPiece('execDesk', 'computerScreen', { ...scr, rotationY: rotationY * RAD_TO_DEG }, 1);
      }
    }
  }

  // 2. Fixtures in plan order.
  const officesWithPlant = new Set<0 | 1>();
  for (const f of plan.fixtures) {
    const kind = DRAWN_FIXTURES[f.what];
    const { x, z, width, depth } = dimsFromBounds(f, f.rotationY);
    const loc = classify(x, z);
    const src = copyBounds(f);
    const mount: DressItem['mount'] = SEAT_KINDS.has(kind) ? 'seat' : 'solid';
    const item: DressItem = {
      kind,
      mount,
      area: loc.area,
      office: loc.office,
      x, z, y: 0, rotationY: f.rotationY, width, depth,
      height: KIND_HEIGHT[kind],
      footprint: copyBounds(src),
      source: copyBounds(src),
      seatTop: seatTopFor(kind),
      surface: null,
      variant: 0,
    };
    items.push(item);

    if (kind === 'plant') {
      if (loc.office !== null) officesWithPlant.add(loc.office);
      addPiece('plant', 'plantSmall2', { x, y: 0, z, rotationY: 0 }, 3.2);
    } else if (kind === 'nameplate') {
      const face = toRoom(item, 0, 0.6, 0.028);
      nameplate = { x: face.x, y: face.y, z: face.z, rotationY: item.rotationY, width: width - 0.12, height: 0.36 };
    }
  }

  // Bookcase top plant when its executive office has no floor plant fixture.
  for (const item of items) {
    if (item.kind === 'bookcase' && (item.office === null || !officesWithPlant.has(item.office))) {
      addPiece('bookcase', 'plantSmall2', { x: item.x, y: 0.92, z: item.z, rotationY: 0 }, 1.1);
    }
  }

  // 3. Derived floors: area floors first, then the three hall rugs (L1+).
  const pushFloor = (
    b: Bounds,
    source: Bounds | null,
    surface: 'rug' | 'carpet' | 'deck' | 'tiles',
    area: DressArea | 'hall',
    office: 0 | 1 | null,
    variant = 0,
  ) => {
    const { x, z, width, depth } = dimsFromBounds(b, 0);
    items.push({
      kind: 'floor',
      mount: 'flat',
      area,
      office,
      x, z, y: 0, rotationY: 0, width, depth,
      height: 0.006,
      footprint: copyBounds(b),
      source: source ? copyBounds(source) : null,
      seatTop: null,
      surface,
      variant,
    });
  };

  for (const a of areas) {
    if (a.area === 'collab' || a.area === 'loungeWing') {
      pushFloor(insetBounds(a.bounds, 0.1), a.bounds, 'rug', a.area, a.office);
    } else if (a.area === 'meetingRoom' || a.area === 'executive') {
      pushFloor(insetBounds(a.bounds, 0.02), a.bounds, 'carpet', a.area, a.office);
    } else if (a.area === 'terrace') {
      pushFloor(insetBounds(a.bounds, 0.02), a.bounds, 'deck', a.area, a.office);
    } else if (a.area === 'lobby') {
      pushFloor(insetBounds(a.bounds, 0.02), a.bounds, 'tiles', a.area, a.office);
    }
  }

  if (plan.level >= 1) {
    // (1) Decor corner rug.
    if (plan.decor) {
      const src = cellRectBounds(plan, plan.decor);
      const b = insetBounds(src, 0.1);
      const loc = classify((b.minX + b.maxX) / 2, (b.minZ + b.maxZ) / 2);
      pushFloor(b, src, 'rug', loc.area, loc.office, 1);
    }
    // (2) In front of the meeting room (L3+).
    if (plan.level >= 3 && plan.zones.meeting) {
      const src: Bounds = {
        minX: plan.zones.meeting.bounds.minX,
        maxX: plan.zones.meeting.bounds.maxX,
        minZ: plan.zones.meeting.bounds.maxZ,
        maxZ: plan.origin.z + plan.hall.depth,
      };
      const b = insetBounds(src, 0.1);
      const loc = classify((b.minX + b.maxX) / 2, (b.minZ + b.maxZ) / 2);
      pushFloor(b, src, 'rug', loc.area, loc.office, 2);
    }
    // (3) Middle of the lounge strip (from existing rug front to lounge wing or lounge front).
    if (plan.zones.lounge) {
      const lw = areas.find(a => a.area === 'loungeWing');
      const minZ = plan.rug.z + 0.6;
      const maxZ = (lw ? lw.bounds.minZ : plan.zones.lounge.bounds.maxZ) - 0.1;
      if (maxZ > minZ + 0.1) {
        const b: Bounds = {
          minX: plan.zones.lounge.bounds.minX + 0.2,
          maxX: plan.zones.lounge.bounds.maxX - 0.2,
          minZ,
          maxZ,
        };
        const loc = classify((b.minX + b.maxX) / 2, (b.minZ + b.maxZ) / 2);
        pushFloor(b, plan.zones.lounge.bounds, 'rug', loc.area, loc.office, 3);
      }
    }
  }

  // 4. Doormats.
  const pushDoormat = (cx: number, cz: number, width: number, depth: number) => {
    const b: Bounds = { minX: cx - width / 2, maxX: cx + width / 2, minZ: cz - depth / 2, maxZ: cz + depth / 2 };
    const loc = classify(cx, cz);
    items.push({
      kind: 'doormat',
      mount: 'flat',
      area: loc.area,
      office: loc.office,
      x: cx, z: cz, y: 0, rotationY: 0, width, depth,
      height: 0.006,
      footprint: b,
      source: null,
      seatTop: null,
      surface: 'mat',
      variant: 0,
    });
  };
  if (plan.level >= 3 && plan.meetingRoom) {
    pushDoormat(plan.meetingRoom.door.x, plan.meetingRoom.door.z, 0.6, 0.3);
  }
  if (plan.level >= 5 && plan.lobby) {
    pushDoormat(plan.lobby.entrance.x, plan.lobby.entrance.z, 0.7, 0.4);
  }

  // 5. Notch walls for L5's missing corner.
  for (const rect of plan.outside) {
    const o = cellRectBounds(plan, rect);
    if (Math.abs(o.minZ - plan.origin.z) > 1e-6) {
      throw new Error('office3d: outside notch must touch the back edge of the room');
    }
    const west: Bounds = { minX: o.minX, maxX: o.minX + 0.08, minZ: o.minZ, maxZ: o.maxZ };
    const south: Bounds = { minX: o.minX, maxX: o.maxX, minZ: o.maxZ - 0.08, maxZ: o.maxZ };
    for (const [seg, variant, height] of [[west, 0, 0.88], [south, 1, 1.25]] as const) {
      const { x, z, width, depth } = dimsFromBounds(seg, 0);
      const loc = classify(x, z);
      items.push({
        kind: 'notchWall',
        mount: 'solid',
        area: loc.area,
        office: loc.office,
        x, z, y: 0, rotationY: 0, width, depth, height,
        footprint: copyBounds(seg),
        source: copyBounds(seg),
        seatTop: null,
        surface: null,
        variant,
      });
    }
  }

  // 6. Wall art in the lounge wing.
  const loungeWing = areas.find(a => a.area === 'loungeWing');
  if (loungeWing) {
    const cz = (loungeWing.bounds.minZ + loungeWing.bounds.maxZ) / 2;
    const x = plan.origin.x + WALL_FACE + 0.015;
    [-0.3, 0.3].forEach((dz, i) => {
      const z = cz + dz;
      items.push({
        kind: 'wallArt',
        mount: 'wall',
        area: 'loungeWing',
        office: null,
        x, z, y: 0.58, rotationY: Math.PI / 2,
        width: 0.36, depth: 0.03, height: 0.28,
        footprint: { minX: x - 0.015, maxX: x + 0.015, minZ: z - 0.18, maxZ: z + 0.18 },
        source: null,
        seatTop: null,
        surface: null,
        variant: i,
      });
    });
  }

  // 7. Door plates for L6 executive offices.
  if (plan.executive) {
    const walls = plan.obstacles.filter(o => o.what === 'wall');
    plan.executive.offices.forEach((off, idx) => {
      const wallX = off.bounds.minX - 0.08;
      const cz = (off.bounds.minZ + off.bounds.maxZ) / 2;
      const candidates = walls.filter(
        w => Math.abs(w.minX - wallX) < 1e-4 && w.maxZ > off.bounds.minZ + 1e-4 && w.minZ < off.bounds.maxZ - 1e-4,
      );
      if (candidates.length === 0) return;
      const distToCenter = (w: Bounds) => (cz < w.minZ ? w.minZ - cz : cz > w.maxZ ? cz - w.maxZ : 0);
      candidates.sort((a, b) => distToCenter(a) - distToCenter(b));
      const chosen = candidates[0];
      const z = Math.abs(chosen.minZ - cz) < Math.abs(chosen.maxZ - cz) ? chosen.minZ + 0.15 : chosen.maxZ - 0.15;
      const x = chosen.minX - 0.015;
      items.push({
        kind: 'doorPlate',
        mount: 'wall',
        area: 'executive',
        office: idx as 0 | 1,
        x, z, y: 0.62, rotationY: -Math.PI / 2,
        width: 0.2, depth: 0.03, height: 0.12,
        footprint: { minX: x - 0.015, maxX: x + 0.015, minZ: z - 0.1, maxZ: z + 0.1 },
        source: copyBounds(chosen),
        seatTop: null,
        surface: null,
        variant: idx,
      });
    });
  }

  return { footprint, items, glows, pieces, nameplate };
}

let shared: { key: string; dressing: RoomDressing } | null = null;

/** dressRoom for the view: the same RoomDressing object for as long as the room's shape (level, rows, origin, size) stays. */
export function dressRoomShared(plan: OfficePlan): RoomDressing {
  const key = [plan.level, plan.rows, plan.origin.x, plan.origin.z, plan.halfW, plan.halfD].join('|');
  if (shared && shared.key === key) return shared.dressing;
  shared = { key, dressing: dressRoom(plan) };
  return shared.dressing;
}

/** Cells free for furniture that are not covered by any flat surface: total count and largest 4-connected patch. */
export function bareCells(plan: OfficePlan, dressing: RoomDressing): { total: number; largest: number } {
  const blocked = blockedCells(plan);
  const flats = dressing.items.filter(it => it.mount === 'flat');
  const { gridCols: cols, gridRows: rows, cell, origin } = plan;
  const bare = new Uint8Array(cols * rows);
  let total = 0;
  for (let r = 0; r < rows; r++) {
    const cz = origin.z + (r + 0.5) * cell;
    for (let c = 0; c < cols; c++) {
      const idx = r * cols + c;
      if (blocked[idx] !== 0) continue;
      const cx = origin.x + (c + 0.5) * cell;
      if (flats.some(f => containsPoint(f.footprint, cx, cz))) continue;
      bare[idx] = 1;
      total++;
    }
  }
  const seen = new Uint8Array(cols * rows);
  let largest = 0;
  const stack: number[] = [];
  for (let i = 0; i < bare.length; i++) {
    if (!bare[i] || seen[i]) continue;
    seen[i] = 1;
    stack.push(i);
    let size = 0;
    while (stack.length > 0) {
      const cur = stack.pop()!;
      size++;
      const r = Math.floor(cur / cols);
      const c = cur % cols;
      for (const [dc, dr] of [[1, 0], [-1, 0], [0, 1], [0, -1]] as const) {
        const nc = c + dc;
        const nr = r + dr;
        if (nc < 0 || nr < 0 || nc >= cols || nr >= rows) continue;
        const ni = nr * cols + nc;
        if (bare[ni] && !seen[ni]) {
          seen[ni] = 1;
          stack.push(ni);
        }
      }
    }
    if (size > largest) largest = size;
  }
  return { total, largest };
}

/** Fits the world name onto the lobby nameplate: trims, falls back, truncates by Unicode code points, picks font size. */
export function fitNameplate(name: string): { text: string; px: number } {
  const trimmed = name.trim();
  if (trimmed.length === 0) return { text: 'AgentFlagship', px: 32 };
  const chars = [...trimmed];
  const text = chars.length > 12 ? `${chars.slice(0, 12).join('')}…` : trimmed;
  const count = chars.length;
  const px = count <= 4 ? 56 : count <= 8 ? 44 : 32;
  return { text, px };
}
