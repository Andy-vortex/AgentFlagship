import assert from 'node:assert/strict';
import test from 'node:test';
import type { Office3DDiyConfig, Office3DDiyItem, OwnedItem, WorldCatalog } from '@agent-office/shared';
import { planOfficeRoom, type OfficePlan } from '../../src/office3d/logic/officePlan.ts';
import { deskSeat } from '../../src/office3d/logic/layout.ts';
import {
  GRID_ITEM_PREFIX, KERNEL_MAX_ITEMS, MAX_GRID_ITEMS, blockedCells, placeGridItem, cellsOf, checkPlacement, firstFreeCell, movedBy, placementAt, readGridPlacements,
  turned, withGridPlacement, type GridPlacement,
} from '../../src/office3d/logic/furnitureGrid.ts';
import { cellText, companyFurniture, gridPieces } from '../../src/office3d/logic/companyFurniture.ts';
import { FURNITURE_MODELS, OPTIONAL_PIECES, pieceResult, readArrangement, withPiece } from '../../src/office3d/logic/furniture.ts';

const plan: OfficePlan = planOfficeRoom(null, 2);
const blocked = blockedCells(plan);
const cellOf = (x: number, z: number) => ({
  col: Math.floor((x - plan.origin.x) / plan.cell + 1e-9),
  row: Math.floor((z - plan.origin.z) / plan.cell + 1e-9),
});
const at = (col: number, row: number, ownedId = 'own_a', turns = 0): GridPlacement => ({ ownedId, col, row, turns });
const isBlocked = (col: number, row: number) => blocked[row * plan.gridCols + col] === 1;

test('grid: desks, seats, standing places and the sofa are blocked; the open floor in front is free', () => {
  assert.equal(blocked.length, plan.gridCols * plan.gridRows);
  for (const d of plan.desks) {
    const c = cellOf(d.x, d.z);
    assert.ok(isBlocked(c.col, c.row), 'desk ' + JSON.stringify(c));
    const seat = deskSeat(d, plan);
    const s = cellOf(seat.x, seat.z);
    assert.ok(isBlocked(s.col, s.row), 'seat ' + JSON.stringify(s));
  }
  for (const p of [...plan.waiting, ...plan.lounge]) {
    const c = cellOf(p.x, p.z);
    assert.ok(isBlocked(c.col, c.row), 'place ' + JSON.stringify(c));
  }
  const sofa = cellOf(plan.sofa.x, plan.sofa.z);
  assert.ok(isBlocked(sofa.col, sofa.row));
  // The front row of the room is open floor.
  const front = plan.gridRows - 1;
  assert.ok([...Array(plan.gridCols).keys()].some(col => !isBlocked(col, front)));
});

test('placement checks: outside, blocked, overlap, fits; footprints swap on a quarter turn', () => {
  const desk = cellOf(plan.desks[0].x, plan.desks[0].z);
  const front = plan.gridRows - 1;
  assert.equal(checkPlacement(plan, blocked, [], { placement: at(-1, 0) }), 'outside');
  assert.equal(checkPlacement(plan, blocked, [], { placement: at(plan.gridCols - 1, front), footprint: { w: 2, d: 1 } }), 'outside');
  assert.equal(checkPlacement(plan, blocked, [], { placement: at(desk.col, desk.row) }), 'blocked');
  assert.equal(checkPlacement(plan, blocked, [], { placement: at(1.5, front) }), 'outside', 'only whole cells');
  const free = firstFreeCell(plan, blocked, [], 'own_a', { w: 2, d: 1 });
  assert.ok(free);
  assert.equal(checkPlacement(plan, blocked, [], { placement: free!, footprint: { w: 2, d: 1 } }), null);
  const other = { placement: at(free!.col + 1, free!.row, 'own_b'), footprint: { w: 1, d: 1 } };
  assert.equal(checkPlacement(plan, blocked, [other], { placement: free!, footprint: { w: 2, d: 1 } }), 'overlap');
  // The piece itself is ignored when it is in the list.
  assert.equal(checkPlacement(plan, blocked, [{ placement: free!, footprint: { w: 2, d: 1 } }], { placement: free!, footprint: { w: 2, d: 1 } }), null);
  assert.deepEqual(cellsOf({ w: 3, d: 1 }, 1), { w: 1, d: 3 });
  assert.deepEqual(cellsOf(undefined, 0), { w: 1, d: 1 });
  assert.deepEqual(turned(at(1, 2, 'x', 3)), at(1, 2, 'x', 0));
  assert.deepEqual(movedBy(at(1, 2), -1, 1), at(0, 3));
});

test('first free cell: starts at the front, never on a blocked or taken cell; null when the room is full', () => {
  const first = firstFreeCell(plan, blocked, [], 'own_a', { w: 1, d: 1 })!;
  assert.equal(first.row, plan.gridRows - 1);
  const placed = [{ placement: first, footprint: { w: 1, d: 1 } }];
  const second = firstFreeCell(plan, blocked, placed, 'own_b', { w: 1, d: 1 })!;
  assert.notDeepEqual([second.col, second.row], [first.col, first.row]);
  assert.equal(firstFreeCell(plan, blocked, [], 'own_c', { w: 30, d: 30 }), null);
});

test('drawn at the centre of its cells, turned in degrees', () => {
  const p = placementAt(plan, at(2, 3, 'own_a', 1), { w: 2, d: 1 });
  // Turned: 1 × 2 cells → centre half a cell right, one cell down from the corner.
  assert.deepEqual(p, { x: Math.round((plan.origin.x + 2.5 * plan.cell) * 1000) / 1000, y: 0, z: Math.round((plan.origin.z + 4 * plan.cell) * 1000) / 1000, rotationY: 90 });
});

test('stored in the 3D settings: round trip, put away, other items untouched, kernel clamps respected', () => {
  const legacy = { id: 'af-office:plant', name: '绿植', shape: 'glb', glbUrl: FURNITURE_MODELS.plantSmall2, x: 11.1, y: 0, z: 3.7, sx: 1, sy: 1, sz: 1, rotationY: 0, color: '#ffffff', material: 'matte', animation: 'none', visible: true } as const;
  const foreign = { id: 'diy_1234', name: 'box', shape: 'box', x: 8, y: 0, z: 6, sx: 1, sy: 1, sz: 1, rotationY: 0, color: '#38bdf8', material: 'matte', animation: 'none' } as const;
  const config: Office3DDiyConfig = { lightingMode: 'auto', items: [legacy, foreign], avatarGlbUrl: '/x.glb' };
  const placed = withGridPlacement(config, 'own_00000000000000aa', at(17, 15, 'own_00000000000000aa', 3), { name: '吧台', model: FURNITURE_MODELS.kitchenBar });
  const item = placed.items.find(i => i.id === GRID_ITEM_PREFIX + 'own_00000000000000aa')!;
  assert.ok(item.id.length <= 48);
  assert.ok(item.x >= 0.2 && item.x <= 15.8 && item.z >= 0.2 && item.z <= 11.8, JSON.stringify(item));
  assert.equal(item.glbUrl, FURNITURE_MODELS.kitchenBar);
  assert.deepEqual(readGridPlacements(placed), [at(17, 15, 'own_00000000000000aa', 3)]);
  assert.equal(placed.avatarGlbUrl, '/x.glb');
  assert.deepEqual(placed.items.slice(0, 2), [legacy, foreign]);
  // The built-in pieces read as before; grid items are not mistaken for them.
  assert.deepEqual([...readArrangement(placed).keys()], ['plant']);
  const moved = withGridPlacement(placed, 'own_00000000000000aa', at(3, 9, 'own_00000000000000aa'), { name: '吧台', model: FURNITURE_MODELS.kitchenBar });
  assert.equal(moved.items.length, 3);
  assert.deepEqual(readGridPlacements(moved), [at(3, 9, 'own_00000000000000aa')]);
  const away = withGridPlacement(moved, 'own_00000000000000aa', null, { name: '吧台', model: FURNITURE_MODELS.kitchenBar });
  assert.deepEqual(away.items, [legacy, foreign]);
  assert.equal(withGridPlacement(away, 'own_none', null, { name: '', model: '' }), away);
  // A full grid refuses a new piece instead of pushing out the user's other items.
  let full: Office3DDiyConfig = { lightingMode: 'auto', items: [] };
  for (let i = 0; i < MAX_GRID_ITEMS; i++) full = withGridPlacement(full, 'own_' + i, at(0, 0, 'own_' + i), { name: 'x', model: FURNITURE_MODELS.books });
  assert.equal(withGridPlacement(full, 'own_more', at(0, 0, 'own_more'), { name: 'x', model: FURNITURE_MODELS.books }), full);
  // Hidden or malformed grid items are skipped.
  assert.deepEqual(readGridPlacements({ items: [{ ...item, visible: false }, { ...item, id: GRID_ITEM_PREFIX }, { ...item, x: Number.NaN }] }), []);
});

const catalog: Pick<WorldCatalog, 'items'> = { items: [
  { id: 'furniture.kitchen-bar', category: 'furniture', name: '吧台', price: 900, payer: 'treasury', stackable: false, footprint: { w: 2, d: 1 }, assetKey: 'furniture.kitchen-bar.default' },
  { id: 'furniture.radio', category: 'furniture', name: '收音机', price: 220, payer: 'treasury', stackable: true, footprint: { w: 1, d: 1 }, assetKey: 'furniture.radio.unreleased' },
  { id: 'furniture.books', category: 'furniture', name: '一摞书', price: 100, payer: 'treasury', stackable: true, footprint: { w: 1, d: 1 }, assetKey: 'furniture.books.default' },
  { id: 'apparel.head.cap-blue', category: 'apparel', name: '帽子', price: 120, payer: 'member', slot: 'head', stackable: false, assetKey: 'head.cap.blue' },
] };
const owned = (id: string, itemId: string, owner: OwnedItem['owner'] = 'treasury'): OwnedItem => ({ id, itemId, owner, acquiredAt: 1, ledgerId: 1 });

test('company furniture: only furniture the treasury owns; no model → store room only; collisions keep the older piece', () => {
  const inventory = [
    owned('own_1', 'furniture.kitchen-bar'), owned('own_2', 'furniture.radio'), owned('own_3', 'furniture.books'),
    owned('own_4', 'furniture.books'), owned('own_5', 'apparel.head.cap-blue', 'member:claude'), owned('own_6', 'furniture.gone'),
  ];
  const bar = firstFreeCell(plan, blocked, [], 'own_1', { w: 2, d: 1 })!;
  const placements = [bar, { ...bar, ownedId: 'own_3' }, { ...bar, ownedId: 'own_2' }];
  const rows = companyFurniture(inventory, catalog, placements, plan);
  assert.deepEqual(rows.map(r => r.ownedId), ['own_1', 'own_2', 'own_3', 'own_4']);
  assert.equal(rows[0].problem, null);
  assert.equal(rows[1].model, null, 'the radio has no model yet');
  assert.equal(rows[1].problem, null, 'a piece without a model is never checked or drawn');
  assert.equal(rows[2].problem, 'overlap', 'the newer piece on the same cell gives way');
  assert.equal(rows[3].placement, null);
  const pieces = gridPieces(rows, plan);
  assert.deepEqual(pieces.map(p => p.id), ['grid:own_1']);
  assert.equal(pieces[0].model, FURNITURE_MODELS.kitchenBar);
  // A smaller room: a stored place that no longer fits is reported and not drawn.
  const outside = companyFurniture(inventory, catalog, [{ ownedId: 'own_1', col: 0, row: 40, turns: 0 }], plan);
  assert.equal(outside[0].problem, 'outside');
  assert.deepEqual(gridPieces(outside, plan), []);
  assert.equal(cellText({ col: 2, row: 8 }), '第 3 列第 9 排');
});

test('a piece that cannot be stored is reported, never claimed as placed (50 grid pieces, 60 items in all)', () => {
  const meta = { name: 'x', model: FURNITURE_MODELS.books };
  let full: Office3DDiyConfig = { lightingMode: 'auto', items: [] };
  for (let i = 0; i < MAX_GRID_ITEMS; i++) full = placeGridItem(full, 'own_' + i, at(0, 0, 'own_' + i), meta).config;
  const refused = placeGridItem(full, 'own_more', at(0, 0, 'own_more'), meta);
  assert.deepEqual([refused.written, refused.reason], [false, 'grid']);
  assert.equal(refused.config, full);
  // Moving one already stored still works when full.
  assert.equal(placeGridItem(full, 'own_3', at(2, 2, 'own_3'), meta).written, true);
  // The kernel keeps the first 60 entries of the list (TS: raw.slice(0, 60); Rust: items.iter().take(60)):
  // older items of other kinds count too.
  const legacy = Array.from({ length: 58 }, (_, i) => ({ id: 'diy_' + i, name: 'b', shape: 'box', x: 8, y: 0, z: 6, sx: 1, sy: 1, sz: 1, rotationY: 0, color: '#38bdf8', material: 'matte', animation: 'none' }) as Office3DDiyItem);
  let crowded: Office3DDiyConfig = { lightingMode: 'auto', items: legacy };
  crowded = placeGridItem(crowded, 'own_a', at(0, 0, 'own_a'), meta).config;
  crowded = placeGridItem(crowded, 'own_b', at(0, 0, 'own_b'), meta).config;
  assert.equal(crowded.items.length, KERNEL_MAX_ITEMS);
  const over = placeGridItem(crowded, 'own_c', at(0, 0, 'own_c'), meta);
  assert.deepEqual([over.written, over.reason], [false, 'kernel']);
  assert.equal(placeGridItem(crowded, 'own_a', null, meta).written, true, 'putting away always works');
  assert.equal(placeGridItem(crowded, 'own_none', null, meta).written, false, 'nothing to put away');
});

test('N5: switching on a built-in piece respects the kernel\'s 60 items too; an existing one still changes', () => {
  const box = (i: number) => ({ id: 'diy_' + i, name: 'b', shape: 'box', x: 8, y: 0, z: 6, sx: 1, sy: 1, sz: 1, rotationY: 0, color: '#38bdf8', material: 'matte', animation: 'none' }) as Office3DDiyItem;
  const full: Office3DDiyConfig = { lightingMode: 'auto', items: Array.from({ length: KERNEL_MAX_ITEMS }, (_, i) => box(i)) };
  const refused = pieceResult(full, OPTIONAL_PIECES[0].id, { on: true, spot: 0 });
  assert.deepEqual([refused.written, refused.reason], [false, 'kernel']);
  assert.equal(refused.config, full);
  assert.equal(withPiece(full, OPTIONAL_PIECES[0].id, { on: true, spot: 0 }), full, 'withPiece leaves it unchanged too');
  // One built-in piece already stored: switching it off or moving it is no new item.
  const withPlant = { ...full, items: [...full.items.slice(1), pieceResult({ lightingMode: 'auto', items: [] }, OPTIONAL_PIECES[0].id, { on: true, spot: 0 }).config.items[0]] };
  const off = pieceResult(withPlant, OPTIONAL_PIECES[0].id, { on: false, spot: 1 });
  assert.equal(off.written, true);
  assert.equal(off.config.items.length, KERNEL_MAX_ITEMS);
});
