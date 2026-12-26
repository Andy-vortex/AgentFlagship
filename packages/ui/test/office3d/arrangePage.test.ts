// Block U5, the pure parts of 「布置办公室」 on the kernel's layout: what stands where while old entries move over, pieces the
// grown office has no place for, what is said about refused changes, finding a piece, and the 装修 page.
import assert from 'node:assert/strict';
import test from 'node:test';
import type { FurniturePlacement, OwnedItem, WorldCatalogItem } from '@agent-office/shared';
import { DECOR_SLOTS } from '@agent-office/shared/world';
import type { FurnitureRow } from '../../src/office3d/logic/companyFurniture.ts';
import { decorPlaces, unusedDecor } from '../../src/office3d/logic/decorChoices.ts';
import { gridPlacementOf, outgrownBySize, outgrownPieces, outgrownText, putAwayText, refusalLines, rotationOf, shownPlacements } from '../../src/office3d/logic/layoutShown.ts';
import { blockedCells, checkPlacement } from '../../src/office3d/logic/furnitureGrid.ts';
import { memberZoneOf } from '../../src/office3d/logic/members.ts';
import { createOfficePlanner } from '../../src/office3d/logic/officePlan.ts';
import { demoTeam } from '../../src/office3d/logic/demoTeam.ts';
import { filterRows, groupRows, zonesToOffer } from '../../src/office3d/logic/storageFilter.ts';
import type { LayoutRefusal } from '../../src/world/layoutQueue.ts';

const item = (id: string, over: Partial<WorldCatalogItem> = {}): WorldCatalogItem => ({ id, category: 'furniture', name: id, price: 1, payer: 'treasury', stackable: true, assetKey: 'x', ...over });
const row = (ownedId: string, over: Partial<FurnitureRow> = {}): FurnitureRow => ({ ownedId, item: item('furniture.' + ownedId), model: 'm.glb', footprint: { w: 1, d: 1 }, placement: null, problem: null, ...over });
const stands = (ownedId: string, col = 1, rotation: FurniturePlacement['rotation'] = 0): FurniturePlacement => ({ ownedId, itemId: 'furniture.' + ownedId, col, row: 2, rotation });
const at = (ownedId: string, col = 1) => ({ ownedId, col, row: 2, turns: 0 });

test('shown placements: the kernel\'s place wins, old entries fill in what it does not have, turns and degrees agree', () => {
  assert.deepEqual(shownPlacements({ placements: [stands('a', 5, 270)] }, [at('a', 1), at('b', 3)]), [{ ownedId: 'a', col: 5, row: 2, turns: 3 }, at('b', 3)]);
  assert.deepEqual(shownPlacements(null, [at('b')]), [at('b')], 'a kernel without the routes: what was arranged still shows');
  assert.deepEqual([0, 1, 2, 3, 4, -1].map(rotationOf), [0, 90, 180, 270, 0, 270]);
  for (const r of [0, 90, 180, 270] as const) assert.equal(rotationOf(gridPlacementOf(stands('a', 1, r)).turns), r);
});

test('after the office grew: only pieces the kernel holds and the room refuses are put away, not overlapping or old ones', () => {
  const rows = [row('out', { placement: at('out'), problem: 'outside' }), row('on-desk', { placement: at('on-desk'), problem: 'blocked' }),
    row('overlap', { placement: at('overlap'), problem: 'overlap' }), row('fine', { placement: at('fine') }), row('old', { placement: at('old'), problem: 'outside' })];
  const stored = { placements: ['out', 'on-desk', 'overlap', 'fine'].map(id => stands(id)) };
  assert.deepEqual(outgrownPieces(rows, stored).map(r => r.ownedId), ['out', 'on-desk']);
  assert.equal(outgrownText(['沙发']), '办公室扩建后，「沙发」原来的位置放不下了，已经收回仓库。');
  assert.equal(outgrownText(['a', 'b', 'c', 'd']), '办公室扩建后，「a」「b」「c」等 4 件原来的位置放不下了，已经收回仓库。');
});

test('a chair that got a bigger size is put away for that reason, not because the office grew', () => {
  const { plan } = createOfficePlanner(memberZoneOf)({ level: 1 }, demoTeam(8), new Map());
  const blocked = blockedCells(plan);
  const fits = (col: number, r: number, w: number) => checkPlacement(plan, blocked, [], { placement: { ownedId: 'c', col, row: r, turns: 0 }, footprint: { w, d: 1 } }) === null;
  const cells = Array.from({ length: plan.gridCols * plan.gridRows }, (_, i) => ({ col: i % plan.gridCols, row: Math.floor(i / plan.gridCols) }));
  const tight = cells.find(c => fits(c.col, c.row, 1) && !fits(c.col, c.row, 2))!;
  const taken = cells.find(c => !fits(c.col, c.row, 1))!;
  const chair = (where: typeof tight, id = 'furniture.design-chair') => row('c', { item: item(id), footprint: { w: 2, d: 1 }, placement: { ownedId: 'c', ...where, turns: 0 }, problem: 'blocked' });
  assert.equal(outgrownBySize(chair(tight), plan, blocked), true, 'one cell is free, two are not');
  assert.equal(outgrownBySize(chair(taken), plan, blocked), false, 'not even the old size stands there now: the room changed');
  assert.equal(outgrownBySize(chair(tight, 'furniture.tv-cabinet'), plan, blocked), false, 'always two cells wide');
  const [a, b] = [{ ownedId: 'a', name: '设计师椅', resized: true, facility: false }, { ownedId: 'b', name: '沙发', resized: false, facility: false }];
  assert.equal(putAwayText([a]), '「设计师椅」的尺寸调整过，原来的位置放不下了，已经先收进仓库。');
  assert.equal(putAwayText([b]), outgrownText(['沙发']));
  assert.equal(putAwayText([a, b]), '办公室扩建后，「沙发」原来的位置放不下了，已经收回仓库。「设计师椅」的尺寸调整过，原来的位置放不下了，已经先收进仓库。');
  assert.equal(putAwayText([]), '');
});

test('refused changes: one line for all that another page overtook, one with the reason for each other', () => {
  const place = (id: string, conflict: boolean): LayoutRefusal => ({
    change: { kind: 'place', ownedId: id, itemId: 'i.' + id, col: 0, row: 0, rotation: 0 }, conflict,
    error: { kind: 'world', status: 409, code: conflict ? 'LAYOUT_CONFLICT' : 'PLACEMENT_LIMIT', message: '' },
  });
  const decor: LayoutRefusal = { ...place('w', false), change: { kind: 'chooseDecor', slot: 'wall', ownedId: 'w', itemId: 'i.w', assetKey: 'k' } };
  const lines = refusalLines([place('a', true), place('b', false), place('c', true), decor], id => id.toUpperCase(), () => '满了。');
  assert.deepEqual(lines, [
    '布置刚在别处改过，已换成最新的样子；「I.A」「I.C」没摆上，看一眼再摆。',
    '「I.B」没摆上：满了。',
    '「I.W」没换上：满了。',
  ]);
  assert.deepEqual(refusalLines([], String, String), []);
  // A piece that stood there already was being moved.
  const move = (id: string, conflict: boolean): LayoutRefusal => ({ ...place(id, conflict), moving: true });
  assert.deepEqual(refusalLines([place('a', true), move('b', true), move('c', false)], id => id.toUpperCase(), () => '满了。'), [
    '布置刚在别处改过，已换成最新的样子；「I.A」没摆上，「I.B」没挪成，看一眼再摆。',
    '「I.C」没挪成：满了。',
  ]);
});

test('store room: every word must be in the name or a tag; kinds are offered only when there are several', () => {
  const rows = [row('sofa', { item: item('f.sofa', { name: '长沙发 L 形', tags: ['客厅'], zone: 'lounge' }), placement: at('sofa') }),
    row('lamp', { item: item('f.lamp', { name: '落地灯', tags: ['客厅'], zone: 'decor' }) }), row('desk', { item: item('f.desk', { name: '圆桌' }) })];
  const ids = (list: FurnitureRow[]) => list.map(r => r.ownedId);
  assert.deepEqual(ids(filterRows(rows, '  ', null)), ['sofa', 'lamp', 'desk']);
  assert.deepEqual(ids(filterRows(rows, 'ｌ形 客厅', null)), ['sofa'], 'wide letters and order do not matter');
  assert.deepEqual(ids(filterRows(rows, '客厅', 'decor')), ['lamp']);
  assert.deepEqual(filterRows(rows, '没有的', null), []);
  assert.deepEqual(zonesToOffer(rows).map(z => z.label), ['休息', '摆设']);
  assert.deepEqual(zonesToOffer([rows[2], rows[2]]), [], 'today\'s catalog names no kinds');
  assert.deepEqual([ids(groupRows(rows).placed), ids(groupRows(rows).stored)], [['sofa'], ['lamp', 'desk']]);
});

test('装修: per place the default and one entry per owned item; the copy in use is the one named; empty places are left out', () => {
  const decor = (id: string, slot: 'floor' | 'wall') => item(id, { category: 'decor', decorSlot: slot, assetKey: 'nothing.draws.this' });
  const own = (id: string, itemId: string, owner: OwnedItem['owner'] = 'treasury'): OwnedItem => ({ id, itemId, owner, acquiredAt: 0 } as OwnedItem);
  const catalog = { items: [decor('d.oak', 'floor'), decor('d.tile', 'floor'), decor('d.mint', 'wall'), item('f.sofa')] };
  const places = decorPlaces([own('1', 'd.oak'), own('2', 'd.oak'), own('3', 'd.tile'), own('4', 'f.sofa'), own('5', 'd.mint', 'member:a')], catalog, { floor: { ownedId: '2', itemId: 'd.oak', assetKey: 'k' } });
  assert.deepEqual(places.map(p => [p.slot, p.label, p.isDefault]), [['floor', '地板', false], ['wall', '墙面', true]]);
  assert.deepEqual(places[0].choices.map(c => [c.ownedId, c.inUse, c.placeholder]), [['2', true, true], ['3', false, true]]);
  assert.deepEqual(places[1].choices, [], 'only what the company owns, never a member\'s');
  assert.equal(unusedDecor(places), 1);
  assert.deepEqual(decorPlaces([], { items: [] }, {}), []);
  assert.equal(DECOR_SLOTS.length, 4);
});
