import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import type { OwnedItem, WorldCatalog } from '@agent-office/shared';
import { deskSeat, walkPath, type Spot, type Vec2 } from '../../src/office3d/logic/layout.ts';
import type { Activity } from '../../src/office3d/logic/members.ts';
import {
  OCCUPANCY, createOfficePlanner, occupancy, planOffice, planOfficeRoom, zoneBounds,
  type OfficeLevel, type OfficePlan, type PlanMember, type SeatInfo, type ZoneId,
} from '../../src/office3d/logic/officePlan.ts';
import { blockedCells, checkPlacement, type GridPlacement } from '../../src/office3d/logic/furnitureGrid.ts';
import { companyFurniture, gridPieces } from '../../src/office3d/logic/companyFurniture.ts';
import { NO_SEAT_HINTS, levelOverride, officeLevelOf, officeWorldOf } from '../../src/office3d/logic/officeWorld.ts';
import {
  zoneButtonAriaLabel, zoneButtonLabel, zoneButtonShown, zoneDisabledTip,
} from '../../src/office3d/scene/sceneContext.ts';

const MIX: readonly Activity[] = ['working', 'resting', 'waitingUser', 'waitingColleague', 'working', 'offline', 'resting'];
const id = (i: number) => 'm' + String(i).padStart(2, '0');
const people = (n: number, activity?: Activity): PlanMember[] =>
  Array.from({ length: n }, (_, i) => ({ id: id(i), activity: activity ?? MIX[i % MIX.length], isSupervisor: i === 0 }));

const round = (v: number) => Math.round(v * 1000) / 1000;
const local = (p: Vec2, plan: OfficePlan): Vec2 => ({ x: round(p.x - plan.origin.x), z: round(p.z - plan.origin.z) });
const insideRoom = (p: Vec2, plan: OfficePlan, margin = 0.05) =>
  Math.abs(p.x) <= plan.halfW - margin && Math.abs(p.z) <= plan.halfD - margin;

const LEVELS: readonly OfficeLevel[] = [1, 2, 3, 4, 5, 6];
const ALL_LEVELS: readonly OfficeLevel[] = [0, 1, 2, 3, 4, 5, 6];

function allPlaces(plan: OfficePlan): Spot[] {
  return [
    ...plan.desks.map(d => deskSeat(d, plan)),
    ...plan.waiting,
    ...plan.lounge,
    ...(plan.meeting?.seats ?? []),
    ...(plan.meetingRoom?.seats ?? []),
    ...(plan.terrace?.seats ?? []),
    ...(plan.lobby?.seats ?? []),
    ...(plan.lobby ? [plan.lobby.entrance] : []),
    ...(plan.executive?.offices.map(o => o.seat) ?? []),
  ];
}

function freeCells(plan: OfficePlan): Array<[number, number]> {
  const blocked = blockedCells(plan);
  const out: Array<[number, number]> = [];
  for (let r = 0; r < plan.gridRows; r++) {
    for (let c = 0; c < plan.gridCols; c++) {
      if (!blocked[r * plan.gridCols + c]) out.push([c, r]);
    }
  }
  return out;
}

const SQUEEZED_L0_2ROWS: ReadonlyArray<[number, number]> = [
  [16, 6],
  ...Array.from({ length: 10 }, (_, i): [number, number] => [7 + i, 7]),
  ...Array.from({ length: 10 }, (_, i): [number, number] => [7 + i, 8]),
  ...Array.from({ length: 10 }, (_, i): [number, number] => [7 + i, 9]),
  ...Array.from({ length: 11 }, (_, i): [number, number] => [6 + i, 10]),
];
const SQUEEZED_L0_3ROWS: ReadonlyArray<[number, number]> = [
  [16, 9],
  ...Array.from({ length: 11 }, (_, i): [number, number] => [6 + i, 10]),
  ...Array.from({ length: 11 }, (_, i): [number, number] => [6 + i, 11]),
];
const SQUEEZED_L0_4ROWS: ReadonlyArray<[number, number]> = [
  [16, 12], [17, 12],
  [6, 13], [7, 13], [8, 13], [9, 13], [10, 13],
  [6, 14], [7, 14], [8, 14], [9, 14], [10, 14], [11, 14],
  [6, 15], [7, 15], [8, 15], [9, 15], [10, 15], [11, 15],
];

// 1
test('levels: room size, grid and hall per level', () => {
  const l0Specs = [
    { rows: 2, depth: 4.4, gridRows: 11, toZ: 3.98 },
    { rows: 3, depth: 4.8, gridRows: 12, toZ: 3.98 },
    { rows: 4, depth: 6.4, gridRows: 16, toZ: 5.15 },
  ];
  for (const s of l0Specs) {
    const p = planOfficeRoom({ level: 0 }, s.rows);
    assert.equal(round(p.halfW * 2), 7.2);
    assert.equal(round(p.halfD * 2), s.depth);
    assert.equal(p.gridCols, 18);
    assert.equal(p.gridRows, s.gridRows);
    assert.deepEqual(p.hall, { width: 7.2, depth: s.depth });
    assert.deepEqual(p.origin, { x: -3.6, z: round(-s.depth / 2) });
    assert.equal(round(p.corridor.aisleEndX - p.origin.x), 6.2);
    assert.equal(round(p.corridor.toZ - p.origin.z), s.toZ);
  }
  const specs: ReadonlyArray<{
    level: OfficeLevel; w: number; d: number; cols: number; rows: number;
    hallD: number; aisleEndX: number; toZ: number; ox: number; oz: number;
  }> = [
    { level: 1, w: 7.2, d: 7.2, cols: 18, rows: 18, hallD: 7.2, aisleEndX: 6.96, toZ: 6.85, ox: -3.6, oz: -3.6 },
    { level: 2, w: 7.2, d: 8.8, cols: 18, rows: 22, hallD: 8.8, aisleEndX: 6.96, toZ: 8.6, ox: -3.6, oz: -4.4 },
    { level: 3, w: 9.6, d: 8.8, cols: 24, rows: 22, hallD: 8.8, aisleEndX: 9.36, toZ: 8.6, ox: -4.8, oz: -4.4 },
    { level: 4, w: 9.6, d: 11.2, cols: 24, rows: 28, hallD: 8.8, aisleEndX: 9.36, toZ: 10.45, ox: -4.8, oz: -5.6 },
    { level: 5, w: 12.0, d: 11.2, cols: 30, rows: 28, hallD: 8.8, aisleEndX: 11.76, toZ: 10.45, ox: -6.0, oz: -5.6 },
    { level: 6, w: 12.0, d: 11.2, cols: 30, rows: 28, hallD: 8.8, aisleEndX: 11.76, toZ: 10.45, ox: -6.0, oz: -5.6 },
  ];
  for (const s of specs) {
    const p = planOfficeRoom({ level: s.level }, 4);
    assert.equal(p.level, s.level);
    assert.equal(round(p.halfW * 2), s.w, `L${s.level} width`);
    assert.equal(round(p.halfD * 2), s.d, `L${s.level} depth`);
    assert.equal(p.gridCols, s.cols, `L${s.level} cols`);
    assert.equal(p.gridRows, s.rows, `L${s.level} rows`);
    assert.deepEqual(p.hall, { width: 7.2, depth: s.hallD }, `L${s.level} hall`);
    assert.deepEqual(p.origin, { x: s.ox, z: s.oz }, `L${s.level} origin`);
    assert.equal(round(p.corridor.aisleEndX - p.origin.x), s.aisleEndX, `L${s.level} aisleEndX`);
    assert.equal(round(p.corridor.toZ - p.origin.z), s.toZ, `L${s.level} toZ`);
  }
});

// 2
test('levels: the grid origin never moves — the main hall keeps every cell', () => {
  const base = planOfficeRoom({ level: 1 }, 4);
  const snap = (p: OfficePlan) => ({
    desks: p.desks.map(d => local(d, p)),
    waiting: p.waiting.map(s => local(s, p)),
    sofa: p.lounge.slice(0, 3).map(s => local(s, p)),
    meeting: p.meeting!.seats.map(s => local(s, p)),
    board: local(p.board, p),
    door: local(p.door, p),
    plants: p.plants.map(x => local(x, p)),
    coatRack: local(p.shop.coatRack, p),
  });
  const ref = snap(base);
  for (const level of LEVELS) {
    assert.deepEqual(snap(planOfficeRoom({ level }, 4)), ref, `L${level}`);
  }
});

// 3
test('levels: a cell free for furniture stays free at every later level (L1 → L6)', () => {
  for (let k = 1; k <= 5; k++) {
    const prev = planOfficeRoom({ level: k as OfficeLevel }, 4);
    const next = planOfficeRoom({ level: (k + 1) as OfficeLevel }, 4);
    const bPrev = blockedCells(prev);
    const bNext = blockedCells(next);
    for (let r = 0; r < prev.gridRows; r++) {
      for (let c = 0; c < prev.gridCols; c++) {
        if (!bPrev[r * prev.gridCols + c]) {
          assert.equal(bNext[r * next.gridCols + c], 0, `L${k} -> L${k + 1} cell (${c},${r}) became blocked`);
        }
      }
    }
  }
});

// 4
test('levels: furniture placed on every free cell still fits after each upgrade', () => {
  const plans = new Map<OfficeLevel, { plan: OfficePlan; blocked: Uint8Array }>();
  for (const lv of LEVELS) {
    const plan = planOfficeRoom({ level: lv }, 4);
    plans.set(lv, { plan, blocked: blockedCells(plan) });
  }
  for (let k = 1; k <= 5; k++) {
    const { plan: pk } = plans.get(k as OfficeLevel)!;
    const cells = freeCells(pk);
    assert.ok(cells.length > 0);
    for (const [col, row] of cells) {
      const item = { placement: { ownedId: `own_${col}_${row}`, col, row, turns: 0 }, footprint: { w: 1, d: 1 } };
      for (let j = k + 1; j <= 6; j++) {
        const { plan: pj, blocked: bj } = plans.get(j as OfficeLevel)!;
        assert.equal(checkPlacement(pj, bj, [], item), null, `L${k} -> L${j} cell (${col},${row})`);
      }
    }
  }
});

// 3b
test('levels: L0 → L1 squeezes out exactly the listed cells', () => {
  const l1 = planOfficeRoom({ level: 1 }, 4);
  const b1 = blockedCells(l1);
  // 38b54b7 L1 had 122 free cells; the longer main aisle takes (16,12) and (17,12), the collaboration table's chairs five more (WU2): 115.
  assert.equal(freeCells(l1).length, 115);
  const cases: ReadonlyArray<[number, number, ReadonlyArray<[number, number]>]> = [
    [2, 80, SQUEEZED_L0_2ROWS],
    [3, 68, SQUEEZED_L0_3ROWS],
    [4, 107, SQUEEZED_L0_4ROWS],
  ];
  for (const [rows, expectedFree, expectedSqueezed] of cases) {
    const l0 = planOfficeRoom({ level: 0 }, rows);
    const free0 = freeCells(l0);
    assert.equal(free0.length, expectedFree, `L0 ${rows} rows free count`);
    const squeezed = free0.filter(([c, r]) => b1[r * l1.gridCols + c] !== 0);
    assert.deepEqual(squeezed, expectedSqueezed, `L0 ${rows} rows squeezed cells`);
  }
});

// 4b
test('levels: furniture squeezed out by an upgrade is kept, never dropped', () => {
  const catalog: Pick<WorldCatalog, 'items'> = {
    items: [
      { id: 'furniture.kitchen-bar', category: 'furniture', name: '吧台', price: 900, payer: 'treasury', stackable: false, footprint: { w: 2, d: 1 }, assetKey: 'furniture.kitchen-bar.default' },
      { id: 'furniture.radio', category: 'furniture', name: '收音机', price: 220, payer: 'treasury', stackable: true, footprint: { w: 1, d: 1 }, assetKey: 'furniture.radio.default' },
      { id: 'furniture.books', category: 'furniture', name: '一摞书', price: 100, payer: 'treasury', stackable: true, footprint: { w: 1, d: 1 }, assetKey: 'furniture.books.default' },
      { id: 'apparel.head.cap-blue', category: 'apparel', name: '帽子', price: 120, payer: 'member', slot: 'head', stackable: false, assetKey: 'head.cap.blue' },
    ],
  };
  const owned = (oid: string, itemId: string): OwnedItem => ({ id: oid, itemId, owner: 'treasury', acquiredAt: 1, ledgerId: 1 });
  const l0 = planOfficeRoom({ level: 0 }, 2);
  const l1 = planOfficeRoom({ level: 1 }, 4);

  // Piece on (8, 8): free in L0 (2 rows), squeezed in L1. Use furniture.books (1x1 with model).
  const inv1 = [owned('own_sq', 'furniture.books')];
  const pl1: GridPlacement[] = [{ ownedId: 'own_sq', col: 8, row: 8, turns: 0 }];
  const rows0 = companyFurniture(inv1, catalog, pl1, l0);
  assert.equal(rows0.length, 1);
  assert.equal(rows0[0].problem, null);
  assert.equal(gridPieces(rows0, l0).length, 1);

  const rows1 = companyFurniture(inv1, catalog, pl1, l1);
  assert.equal(rows1.length, 1);
  assert.deepEqual(rows1[0].placement, { ownedId: 'own_sq', col: 8, row: 8, turns: 0 });
  assert.equal(rows1[0].problem, 'blocked');
  assert.equal(gridPieces(rows1, l1).length, 0);

  // Piece on (2, 12): outside L0 (2 rows), free in L1.
  const inv2 = [owned('own_out', 'furniture.books')];
  const pl2: GridPlacement[] = [{ ownedId: 'own_out', col: 2, row: 12, turns: 0 }];
  const out0 = companyFurniture(inv2, catalog, pl2, l0);
  assert.equal(out0[0].problem, 'outside');
  const out1 = companyFurniture(inv2, catalog, pl2, l1);
  assert.equal(out1[0].problem, null);
});

// 5
test('levels: zones per level — the right set, inside the grid, disjoint, every place in its zone', () => {
  const expectedZones: Record<OfficeLevel, ZoneId[]> = {
    0: ['board', 'desks', 'lounge', 'shop'],
    1: ['board', 'desks', 'lounge', 'meeting', 'shop'],
    2: ['board', 'desks', 'lounge', 'meeting', 'shop'],
    3: ['board', 'desks', 'lounge', 'meeting', 'shop'],
    4: ['board', 'desks', 'lounge', 'meeting', 'shop', 'terrace'],
    5: ['board', 'desks', 'lobby', 'lounge', 'meeting', 'shop', 'terrace'],
    6: ['board', 'desks', 'executive', 'lobby', 'lounge', 'meeting', 'shop', 'terrace'],
  };
  const inBounds = (p: Vec2, b: { minX: number; maxX: number; minZ: number; maxZ: number }) =>
    p.x >= b.minX - 1e-9 && p.x <= b.maxX + 1e-9 && p.z >= b.minZ - 1e-9 && p.z <= b.maxZ + 1e-9;

  for (const level of ALL_LEVELS) {
    const plan = planOfficeRoom({ level }, 4);
    assert.deepEqual(Object.keys(plan.zones).sort(), expectedZones[level], `L${level} zone keys`);
    const owner = new Map<string, ZoneId>();
    for (const z of Object.values(plan.zones)) {
      const c = z!.cells;
      assert.ok(c.col >= 0 && c.row >= 0 && c.col + c.cols <= plan.gridCols && c.row + c.rows <= plan.gridRows, `L${level} ${z!.id} in grid`);
      for (let r = c.row; r < c.row + c.rows; r++) {
        for (let k = c.col; k < c.col + c.cols; k++) {
          assert.ok(!owner.has(`${k},${r}`), `L${level} cell ${k},${r} overlaps ${z!.id} and ${owner.get(`${k},${r}`)}`);
          owner.set(`${k},${r}`, z!.id);
        }
      }
    }
    const inZone = (p: Vec2, zone: ZoneId) => inBounds(p, plan.zones[zone]!.bounds);
    for (const d of plan.desks) assert.ok(inZone(d, 'desks'), `L${level} desk`);
    for (const s of plan.waiting) assert.ok(inZone(s, 'board'), `L${level} waiting`);
    for (const s of plan.lounge) assert.ok(inZone(s, 'lounge'), `L${level} lounge`);
    if (level === 1 || level === 2) {
      for (const s of plan.meeting!.seats) assert.ok(inZone(s, 'meeting'), `L${level} meeting`);
    }
    if (level >= 3) {
      for (const s of plan.meetingRoom!.seats) assert.ok(inZone(s, 'meeting'), `L${level} meetingRoom`);
      const col = plan.collab!;
      const cb = {
        minX: round(plan.origin.x + col.col * plan.cell),
        maxX: round(plan.origin.x + (col.col + col.cols) * plan.cell),
        minZ: round(plan.origin.z + col.row * plan.cell),
        maxZ: round(plan.origin.z + (col.row + col.rows) * plan.cell),
      };
      for (const s of plan.meeting!.seats) assert.ok(inBounds(s, cb), `L${level} collab`);
    }
    for (const s of plan.terrace?.seats ?? []) assert.ok(inZone(s, 'terrace'), `L${level} terrace`);
    for (const s of plan.lobby?.seats ?? []) assert.ok(inZone(s, 'lobby'), `L${level} lobby`);
    assert.ok(inZone(plan.shop.counter, 'shop'), `L${level} shop.counter`);
    for (const o of plan.executive?.offices ?? []) assert.ok(inBounds(o.seat, o.bounds), `L${level} exec office`);
    assert.equal(zoneBounds(plan, 'terrace') === null, level <= 3, `L${level} terrace bounds`);
    assert.equal(zoneBounds(plan, 'lobby') === null, level <= 4, `L${level} lobby bounds`);
  }
});

// 6
test('levels: capacities per level', () => {
  const loungeCaps = [8, 8, 13, 13, 13, 13, 13];
  const meetingCaps = [0, 6, 6, 14, 14, 14, 14];
  const terraceCaps = [0, 0, 0, 0, 6, 6, 6];
  const lobbyCaps = [0, 0, 0, 0, 0, 4, 4];
  const execCaps = [0, 0, 0, 0, 0, 0, 2];
  for (const level of ALL_LEVELS) {
    const plan = planOfficeRoom({ level }, level === 0 ? 2 : 4);
    assert.equal(plan.desks.length, level === 0 ? 10 : 20, `L${level} desks`);
    assert.equal(plan.waiting.length, 6, `L${level} board`);
    assert.equal(plan.lounge.length, loungeCaps[level], `L${level} lounge`);
    const mCount = (plan.meetingRoom?.seats.length ?? 0) + (plan.meeting?.seats.length ?? 0);
    assert.equal(mCount, meetingCaps[level], `L${level} meeting`);
    assert.equal(plan.terrace?.seats.length ?? 0, terraceCaps[level], `L${level} terrace`);
    assert.equal(plan.lobby?.seats.length ?? 0, lobbyCaps[level], `L${level} lobby`);
    assert.equal(plan.executive?.offices.length ?? 0, execCaps[level], `L${level} exec`);
    assert.ok(plan.lamps.length <= 3, `L${level} lamps`);
    if (level >= 2) {
      assert.deepEqual(
        plan.lounge.map(s => s.kind),
        ['lounge', 'lounge', 'lounge', 'lounge', 'lounge', 'lounge', 'lounge', 'lounge', 'lounge', 'lounge', 'lounge', 'coffee', 'coffee'],
        `L${level} lounge kinds`,
      );
    }
  }
});

// 7
test('levels: walks never cross furniture or walls at L2–L6', () => {
  for (const level of [2, 3, 4, 5, 6] as const) {
    const plan = planOfficeRoom({ level }, 4);
    const grid = occupancy(plan, 0.05);
    const places = allPlaces(plan);
    for (const s of places) {
      assert.notEqual(grid.at(s.x, s.z), OCCUPANCY.furniture, `L${level} place ${JSON.stringify(s)} on obstacle`);
    }
    for (const from of places) {
      for (const to of places) {
        const path = walkPath(from, to);
        for (let i = 1; i < path.length; i++) {
          const a = path[i - 1];
          const b = path[i];
          const deskSide = a.x > plan.corridorX + 1e-6 || b.x > plan.corridorX + 1e-6;
          if (deskSide) {
            assert.ok(Math.abs(a.x - b.x) < 1e-6 || Math.abs(a.z - b.z) < 1e-6, `L${level} diagonal on desk side`);
          }
          const steps = Math.ceil(Math.hypot(b.x - a.x, b.z - a.z) / 0.02);
          for (let k = 0; k <= steps; k++) {
            const p = { x: a.x + ((b.x - a.x) * k) / steps, z: a.z + ((b.z - a.z) * k) / steps };
            assert.notEqual(
              grid.at(p.x, p.z),
              OCCUPANCY.furniture,
              `L${level}: ${JSON.stringify(p)} on walk from ${JSON.stringify([from.x, from.z])} to ${JSON.stringify([to.x, to.z])}`,
            );
          }
        }
      }
    }
  }
});

// 8
test('levels: every way ends on the corridor\'s long leg; the corridor reaches every wing', () => {
  for (const level of ALL_LEVELS) {
    const plan = planOfficeRoom({ level }, 4);
    const k = plan.corridor;
    assert.ok(k.aisleZ <= k.toZ + 1e-6, `L${level} aisleZ <= toZ`);
    for (const s of allPlaces(plan)) {
      const end = s.way.at(-1)!;
      assert.ok(Math.abs(end.x - k.x) < 1e-6, `L${level} way ends on corridor x`);
      assert.ok(end.z >= k.fromZ - 1e-6 && end.z <= k.toZ + 1e-6, `L${level} way end z in [fromZ, toZ]`);
    }
    if (level >= 4) {
      const terraceWayZ = plan.terrace!.seats[0].way.at(-1)!.z;
      assert.equal(k.toZ, terraceWayZ, `L${level} corridor reaches terrace`);
    }
  }
});

// 9
test('levels: 1, 8, 12, 20 people at every level — a desk each, no shared place, everyone inside', () => {
  const check = (level: OfficeLevel, n: number, seats?: ReadonlyMap<string, SeatInfo>) => {
    const layout = planOffice({ level }, people(n), { seats });
    assert.equal(layout.spots.size, n, `L${level}/${n} spots`);
    assert.equal(layout.desks.length + layout.offices.size, n, `L${level}/${n} desks+offices`);
    const pts = [...layout.spots.values()].map(s => `${s.x},${s.z}`);
    assert.equal(new Set(pts).size, pts.length, `L${level}/${n} distinct spots`);
    for (const s of layout.spots.values()) {
      assert.ok(insideRoom(s, layout.plan, 0.1), `L${level}/${n} inside`);
    }
    for (const [mid, z] of layout.zoneOf) {
      assert.equal(layout.seating.get(mid)!.zone, z, `L${level}/${n} zoneOf`);
    }
  };
  for (const level of ALL_LEVELS) {
    for (const n of [1, 8, 12, 20]) check(level, n);
  }
  const execHints = new Map<string, SeatInfo>([
    ['m00', { hint: 'exec', rank: 1 }],
    ['m01', { hint: 'exec', rank: 2 }],
  ]);
  for (const n of [2, 8, 12, 20]) {
    check(6, n, execHints);
    const workingLayout = planOffice({ level: 6 }, people(n, 'working'), { seats: execHints });
    const wPts = [...workingLayout.spots.values()].map(s => `${s.x},${s.z}`);
    assert.equal(new Set(wPts).size, wPts.length, `L6/${n} working exec distinct spots`);
  }
});

// 10
test('levels: beyond 20, the same 20 come in at every level', () => {
  const many: PlanMember[] = [
    ...people(21, 'resting'),
    { id: 'w1', activity: 'waitingUser' },
    { id: 'w2', activity: 'working' },
    { id: 'w3', activity: 'waitingColleague' },
    { id: 'w4', activity: 'offline' },
  ];
  const base = planOffice({ level: 0 }, many);
  for (const level of LEVELS) {
    const l = planOffice({ level }, many);
    assert.equal(l.spots.size, 20, `L${level} spots`);
    assert.deepEqual(l.offscreen, base.offscreen, `L${level} offscreen`);
  }
  const allExec = new Map<string, SeatInfo>(many.map((m, i) => [m.id, { hint: 'exec', rank: i + 1 }]));
  const l6Exec = planOffice({ level: 6 }, many, { seats: allExec });
  assert.equal(l6Exec.spots.size, 20);
  assert.deepEqual(l6Exec.offscreen, base.offscreen);
  // Working takes priority over waitingColleague when > 20.
  const mixed25: PlanMember[] = [
    ...Array.from({ length: 15 }, (_, i) => ({ id: `wk${String(i).padStart(2, '0')}`, activity: 'working' as const })),
    ...Array.from({ length: 10 }, (_, i) => ({ id: `wc${String(i).padStart(2, '0')}`, activity: 'waitingColleague' as const })),
  ];
  const mixedRes = planOffice({ level: 6 }, mixed25);
  assert.equal(mixedRes.spots.size, 20);
  assert.deepEqual(mixedRes.offscreen, ['wc05', 'wc06', 'wc07', 'wc08', 'wc09']);
});

// 11
test('levels: anchors inside, off lanes, distinct; identical from L2 to L6', () => {
  for (const n of [0, 6, 12, 20]) {
    const plan = planOffice({ level: 0 }, people(n)).plan;
    const grid = occupancy(plan, 0.05);
    for (const [name, a] of Object.entries(plan.anchors)) {
      assert.ok(insideRoom(a, plan), `L0/${n} anchor ${name} inside`);
      if (a.y === 0) assert.notEqual(grid.at(a.x, a.z), OCCUPANCY.lane, `L0/${n} anchor ${name} off lane`);
    }
    const keys = Object.values(plan.anchors).map(a => `${a.x.toFixed(2)},${a.z.toFixed(2)}`);
    assert.equal(new Set(keys).size, keys.length, `L0/${n} distinct`);
  }
  let l2Anchors: Record<string, Vec2> | null = null;
  for (const level of LEVELS) {
    const plan = planOfficeRoom({ level }, 4);
    const grid = occupancy(plan, 0.05);
    const localMap: Record<string, Vec2> = {};
    for (const [name, a] of Object.entries(plan.anchors)) {
      assert.ok(insideRoom(a, plan), `L${level} anchor ${name} inside`);
      if (a.y === 0) assert.notEqual(grid.at(a.x, a.z), OCCUPANCY.lane, `L${level} anchor ${name} off lane`);
      localMap[name] = local(a, plan);
    }
    const keys = Object.values(plan.anchors).map(a => `${a.x.toFixed(2)},${a.z.toFixed(2)}`);
    assert.equal(new Set(keys).size, keys.length, `L${level} distinct`);
    if (level === 2) l2Anchors = localMap;
    if (level >= 2) assert.deepEqual(localMap, l2Anchors, `L${level} anchors match L2`);
  }
});

// 12
test('seats: no hints is today\'s seating, at every level', () => {
  const stripHint = (m: ReturnType<typeof planOffice>['seating']) =>
    new Map([...m.entries()].map(([k, v]) => [k, { desk: v.desk, zone: v.zone, slot: v.slot }]));
  for (const level of ALL_LEVELS) {
    for (const n of [1, 8, 12, 20, 25]) {
      const team = people(n);
      const allStaff = new Map<string, SeatInfo>(team.map(m => [m.id, { hint: 'staff', rank: 5 }]));
      const a = planOffice({ level }, team);
      const b = planOffice({ level }, team, { seats: NO_SEAT_HINTS });
      const c = planOffice({ level }, team, { seats: allStaff });
      assert.deepEqual(b.desks, a.desks, `L${level}/${n} desks`);
      assert.deepEqual([...b.spots.entries()], [...a.spots.entries()], `L${level}/${n} spots`);
      assert.deepEqual(b.offscreen, a.offscreen, `L${level}/${n} offscreen`);
      assert.deepEqual(stripHint(b.seating), stripHint(a.seating), `L${level}/${n} seating`);
      assert.deepEqual(c.desks, a.desks, `L${level}/${n} staff desks`);
      assert.deepEqual([...c.spots.entries()], [...a.spots.entries()], `L${level}/${n} staff spots`);
      assert.deepEqual(c.offscreen, a.offscreen, `L${level}/${n} staff offscreen`);
      assert.deepEqual(stripHint(c.seating), stripHint(a.seating), `L${level}/${n} staff seating`);
    }
  }
  const classic: PlanMember[] = [
    { id: 'zeta', activity: 'working' },
    { id: 'alpha', activity: 'working' },
    { id: 'boss', activity: 'working', isSupervisor: true },
    { id: 'beta', activity: 'working' },
  ];
  for (const level of [0, 1] as const) {
    const l = planOffice({ level }, classic);
    const map = new Map(l.desks.map(d => [d.memberId, `${d.row},${d.col}`]));
    assert.equal(map.get('boss'), '0,0');
    assert.equal(map.get('alpha'), '0,1');
    assert.equal(map.get('beta'), '0,2');
    assert.equal(map.get('zeta'), '0,3');
  }
});

// 13
test('seats: exec, lead and staff', () => {
  // (a) L6: supervisor exec + 2 execs (rank 2, rank 3) -> supervisor & rank 2 in offices 0, 1; rank 3 in first row.
  const execTeam: PlanMember[] = [
    { id: 'sup', activity: 'working', isSupervisor: true },
    { id: 'e2', activity: 'working' },
    { id: 'e3', activity: 'working' },
    { id: 's1', activity: 'working' },
  ];
  const execSeats = new Map<string, SeatInfo>([
    ['sup', { hint: 'exec', rank: 1 }],
    ['e2', { hint: 'exec', rank: 2 }],
    ['e3', { hint: 'exec', rank: 3 }],
  ]);
  const l6 = planOffice({ level: 6 }, execTeam, { seats: execSeats });
  assert.equal(l6.offices.get('sup'), 0);
  assert.equal(l6.offices.get('e2'), 1);
  assert.equal(l6.offices.has('e3'), false);
  assert.equal(l6.seating.get('e3')!.desk, 0);
  assert.equal(l6.seating.get('s1')!.desk, 1);
  // (e) Executive office occupants are not in desks, emptyDesks has 2 more, zoneOf is desks.
  assert.equal(l6.desks.some(d => d.memberId === 'sup' || d.memberId === 'e2'), false);
  assert.equal(l6.desks.length, 2);
  assert.equal(l6.plan.emptyDesks.length, 18);
  assert.equal(l6.zoneOf.get('sup'), 'desks');
  assert.equal(l6.zoneOf.get('e2'), 'desks');

  // (b) L5: same team -> supervisor desk 0, e2 desk 1, e3 desk 2.
  const l5 = planOffice({ level: 5 }, execTeam, { seats: execSeats });
  assert.equal(l5.offices.size, 0);
  assert.equal(l5.seating.get('sup')!.desk, 0);
  assert.equal(l5.seating.get('e2')!.desk, 1);
  assert.equal(l5.seating.get('e3')!.desk, 2);

  // (c) L1: 3 leads (same rank) -> desks 5, 10, 15 in id order (supervisor takes 0).
  const leadTeam3: PlanMember[] = [
    { id: 'sup', activity: 'working', isSupervisor: true },
    { id: 'lc', activity: 'working' },
    { id: 'la', activity: 'working' },
    { id: 'lb', activity: 'working' },
  ];
  const leadSeats3 = new Map<string, SeatInfo>([
    ['la', { hint: 'lead', rank: 3 }],
    ['lb', { hint: 'lead', rank: 3 }],
    ['lc', { hint: 'lead', rank: 3 }],
  ]);
  const l1Leads3 = planOffice({ level: 1 }, leadTeam3, { seats: leadSeats3 });
  assert.equal(l1Leads3.seating.get('sup')!.desk, 0);
  assert.equal(l1Leads3.seating.get('la')!.desk, 5);
  assert.equal(l1Leads3.seating.get('lb')!.desk, 10);
  assert.equal(l1Leads3.seating.get('lc')!.desk, 15);

  // (d) L1: supervisor + 4 leads -> first 3 take 5, 10, 15; 4th takes lowest free desk (1).
  const leadTeam4 = [...leadTeam3, { id: 'ld', activity: 'working' as const }];
  const leadSeats4 = new Map(leadSeats3);
  leadSeats4.set('ld', { hint: 'lead', rank: 3 });
  const l1Leads4 = planOffice({ level: 1 }, leadTeam4, { seats: leadSeats4 });
  assert.equal(l1Leads4.seating.get('la')!.desk, 5);
  assert.equal(l1Leads4.seating.get('lb')!.desk, 10);
  assert.equal(l1Leads4.seating.get('lc')!.desk, 15);
  assert.equal(l1Leads4.seating.get('ld')!.desk, 1);
});

// 14
test('seats: only a member whose hint changed moves (planner memory)', () => {
  const planner = createOfficePlanner();
  const team = people(12, 'working');
  const first = planner({ level: 1 }, team);
  const deskOf = (l: ReturnType<typeof planOffice>) => new Map([...l.seating.entries()].map(([k, v]) => [k, v.desk]));
  const d1 = deskOf(first);

  // Change m02 to lead -> only m02 moves (to 15, since 0, 5, 10 are occupied by others? Wait: m00..m11 occupy 0..11, so 15 is free).
  const leadMap = new Map<string, SeatInfo>([['m02', { hint: 'lead', rank: 3 }]]);
  const second = planner({ level: 1 }, team, leadMap);
  const d2 = deskOf(second);
  assert.notEqual(d2.get('m02'), d1.get('m02'));
  assert.equal(d2.get('m02'), 15);
  for (const m of team) {
    if (m.id !== 'm02') assert.equal(d2.get(m.id), d1.get(m.id), `${m.id} stayed`);
  }

  // Change m02 back to staff -> m02 takes lowest free desk (2), everyone else stays.
  const third = planner({ level: 1 }, team, NO_SEAT_HINTS);
  const d3 = deskOf(third);
  assert.equal(d3.get('m02'), 2);
  for (const m of team) {
    if (m.id !== 'm02') assert.equal(d3.get(m.id), d2.get(m.id), `${m.id} stayed`);
  }

  // L5 -> L6 upgrade: exec supervisor moves from desk 0 to executive office 0, everyone else stays.
  const upPlanner = createOfficePlanner();
  const execSup = new Map<string, SeatInfo>([['m00', { hint: 'exec', rank: 1 }]]);
  const atL5 = upPlanner({ level: 5 }, team, execSup);
  assert.equal(atL5.seating.get('m00')!.desk, 0);
  const atL6 = upPlanner({ level: 6 }, team, execSup);
  assert.equal(atL6.offices.get('m00'), 0);
  assert.equal(atL6.seating.get('m00')!.desk, 20);
  for (const m of team) {
    if (m.id !== 'm00') assert.equal(atL6.seating.get(m.id)!.desk, atL5.seating.get(m.id)!.desk, `${m.id} stayed on L5->L6`);
  }
});

// 15
test('officeWorldOf: level from the treasury\'s room expansions', () => {
  const t = (itemId: string): Pick<OwnedItem, 'itemId' | 'owner'> => ({ itemId, owner: 'treasury' });
  const m = (itemId: string): Pick<OwnedItem, 'itemId' | 'owner'> => ({ itemId, owner: 'member:claude' });
  assert.equal(officeLevelOf([]), 0);
  assert.equal(officeLevelOf([t('room.open-plan')]), 1);
  assert.equal(officeLevelOf([t('room.open-plan'), t('room.lounge'), t('room.meeting-room'), t('room.rooftop')]), 4);
  assert.equal(officeLevelOf([
    t('room.open-plan'), t('room.lounge'), t('room.meeting-room'), t('room.rooftop'), t('room.lobby'), t('room.executive'),
  ]), 6);
  assert.equal(officeLevelOf([t('room.lounge')]), 0, 'gap stops count');
  assert.equal(officeLevelOf([m('room.open-plan')]), 0, 'member-owned does not count');
  assert.equal(officeWorldOf('loading', [t('room.open-plan')]).level, 0);
  assert.equal(officeWorldOf('unavailable', [t('room.open-plan')]).level, 0);
  const w = officeWorldOf('ready', [t('room.open-plan'), t('facility.tea'), m('facility.snack')]);
  assert.equal(w.level, 1);
  assert.equal(w.facilities?.has('facility.tea'), true);
  assert.equal(w.facilities?.has('facility.snack'), false);
  assert.equal(levelOverride({ __AO_OFFICE3D_LEVEL__: 3 }), 3);
  assert.equal(levelOverride({ __AO_OFFICE3D_LEVEL__: '3' }), null);
  assert.equal(levelOverride({ __AO_OFFICE3D_LEVEL__: 2.5 }), null);
  assert.equal(levelOverride({ __AO_OFFICE3D_LEVEL__: -1 }), null);
  assert.equal(levelOverride({ __AO_OFFICE3D_LEVEL__: 7 }), null);
  assert.equal(levelOverride({}), null);
  assert.equal(levelOverride(undefined), null);
});

// 16
test('view: the office is planned with the world\'s level, not null', () => {
  const src = readFileSync(new URL('../../src/office3d/Office3DView.tsx', import.meta.url), 'utf8');
  assert.equal(src.includes('planner(null'), false);
  assert.ok(src.includes('officeWorldOf('));
  assert.ok(src.includes('levelOverride('));
  assert.ok(src.includes('data-office-level='));
  assert.ok(src.includes('zoneButtonShown('));
});

// 17
test('toolbar: the terrace and lobby buttons appear only when unlocked', () => {
  assert.equal(zoneButtonShown('terrace', true), false);
  assert.equal(zoneButtonShown('terrace', false), true);
  assert.equal(zoneButtonShown('lobby', true), false);
  assert.equal(zoneButtonShown('lobby', false), true);
  assert.equal(zoneButtonShown('meeting', true), true);
  assert.equal(zoneButtonLabel('terrace'), '露台');
  assert.equal(zoneButtonAriaLabel('terrace'), '把镜头转到露台');
  assert.equal(zoneDisabledTip('terrace'), '还没有露台');
  assert.equal(zoneButtonLabel('lobby'), '大堂');
  assert.equal(zoneButtonAriaLabel('lobby'), '把镜头转到大堂');
  assert.equal(zoneDisabledTip('lobby'), '还没有大堂');
});
