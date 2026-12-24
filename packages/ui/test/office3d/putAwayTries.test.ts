// What the 3D view puts away by itself (hooks/useLayoutUpkeep.ts): every time a purchase takes a piece's place, not only
// the first time, and with the real reason. Pure parts: logic/putAwayTries.ts and logic/layoutShown.ts.
import assert from 'node:assert/strict';
import test from 'node:test';
import type { FurniturePlacement, WorldCatalogItem } from '@agent-office/shared';
import { companyFurniture, type FurnitureRow } from '../../src/office3d/logic/companyFurniture.ts';
import { blockedCells, checkPlacement, type GridPlacement } from '../../src/office3d/logic/furnitureGrid.ts';
import { outgrownPieces, putAwayText, withPutAway, type PutAway } from '../../src/office3d/logic/layoutShown.ts';
import { planOfficeRoom, type OfficeLevel, type OfficePlan } from '../../src/office3d/logic/officePlan.ts';
import { PutAwayTries, pressedByFacility } from '../../src/office3d/logic/putAwayTries.ts';

const SOFA: WorldCatalogItem = { id: 'furniture.sofa', category: 'furniture', name: '沙发', price: 1, payer: 'treasury', stackable: true, assetKey: 'furniture.lounge-sofa-long.default' };
const room = (level: OfficeLevel, ...facilities: string[]) => planOfficeRoom({ level, facilities: new Set(facilities) }, 4);
const stored = (p: GridPlacement): FurniturePlacement => ({ ownedId: p.ownedId, itemId: SOFA.id, col: p.col, row: p.row, rotation: 0 });

/** A place that is fine in `before` and taken in `after`. */
function placeLostTo(before: OfficePlan, after: OfficePlan): GridPlacement {
  const [free, taken] = [blockedCells(before), blockedCells(after)];
  for (let row = 0; row < before.gridRows; row++) for (let col = 0; col < before.gridCols; col++) {
    const at = { placement: { ownedId: 'sofa', col, row, turns: 0 }, footprint: { w: 1, d: 1 } };
    if (!checkPlacement(before, free, [], at) && checkPlacement(after, taken, [], at)) return at.placement;
  }
  throw new Error('no such place');
}
function rowsIn(plan: OfficePlan, at: GridPlacement): FurnitureRow[] {
  return companyFurniture([{ id: 'sofa', itemId: SOFA.id, owner: 'treasury', acquiredAt: 0 } as never], { items: [SOFA] } as never, [at], plan);
}

test('two facilities bought one after the other: the same piece is put away and told about both times', () => {
  const [bare, one, two] = [room(3), room(3, 'facility.music-corner'), room(3, 'facility.music-corner', 'facility.tea-room')];
  const tries = new PutAwayTries();
  let notice: PutAway[] = [];
  const buy = (before: OfficePlan, after: OfficePlan) => {
    const at = placeLostTo(before, after);
    const gone = tries.begin(after, outgrownPieces(rowsIn(after, at), { placements: [stored(at)] }));
    // While the kernel answers the picture is drawn again: not asked twice.
    assert.deepEqual(tries.begin(after, outgrownPieces(rowsIn(after, at), { placements: [stored(at)] })), []);
    for (const r of gone) tries.done(after, r.ownedId);
    notice = withPutAway(notice, gone.map(r => ({ ownedId: r.ownedId, name: r.item.name, resized: false, facility: pressedByFacility(r, after) })));
    return gone.map(r => r.ownedId);
  };
  assert.deepEqual(buy(bare, one), ['sofa']);
  assert.equal(putAwayText(notice), '新设施占了这块地方，「沙发」已经收回仓库。');
  assert.deepEqual(buy(one, two), ['sofa'], 'put out again and pressed again');
  assert.equal(putAwayText(notice), '新设施占了这块地方，「沙发」已经收回仓库。', 'one piece, named once');
});

test('put away, put out and pressed again in the very same room: again; refused: not tried in a circle, but once more after another purchase', () => {
  const plan = room(3, 'facility.tea-room');
  const rows = rowsIn(plan, placeLostTo(room(3), plan));
  const tries = new PutAwayTries();
  assert.equal(tries.begin(plan, rows).length, 1);
  assert.equal(tries.begin(plan, rows).length, 0, 'refused');
  assert.equal(tries.begin(room(3, 'facility.tea-room', 'facility.nap-pods'), rows).length, 1);
  tries.done(plan, 'sofa');
  assert.equal(tries.begin(plan, rows).length, 1);
});

test('the reason: a facility only when the piece would still stand without it, otherwise the grown room', () => {
  const [small, grown] = [room(0), room(1, 'facility.print-corner')];
  const byRoom = placeLostTo(small, room(1));
  assert.equal(pressedByFacility(rowsIn(grown, byRoom)[0], grown), false);
  const byPrint = placeLostTo(room(1), grown);
  assert.equal(pressedByFacility(rowsIn(grown, byPrint)[0], grown), true);
  assert.equal(pressedByFacility(rowsIn(room(1), byPrint)[0], room(1)), false);
  const piece = (name: string, facility: boolean): PutAway => ({ ownedId: name, name, resized: false, facility });
  assert.equal(putAwayText([]), '');
  assert.equal(putAwayText([piece('圆桌', false)]), '办公室扩建后，「圆桌」原来的位置放不下了，已经收回仓库。');
  assert.equal(putAwayText([piece('圆桌', false), piece('沙发', true), piece('绿植', true)]),
    '办公室扩建后，「圆桌」原来的位置放不下了，已经收回仓库。新设施占了这块地方，「沙发」「绿植」已经收回仓库。');
});

/** `count` one-cell pieces side by side (none on another) where the facilities of `after` are and `before` had room. */
function piecesLostTo(before: OfficePlan, after: OfficePlan, count: number, prefix: string): GridPlacement[] {
  const [free, taken] = [blockedCells(before), blockedCells(after)];
  const out: GridPlacement[] = [];
  for (let row = 0; row < before.gridRows; row++) for (let col = 0; col < before.gridCols && out.length < count; col++) {
    const at = { placement: { ownedId: `${prefix}${out.length + 1}`, col, row, turns: out.length % 4 }, footprint: { w: 1, d: 1 } };
    if (!checkPlacement(before, free, [], at) && checkPlacement(after, taken, [], at)) out.push(at.placement);
  }
  assert.equal(out.length, count);
  return out;
}
/** What the hook does with one picture of the room, the kernel taking every change. */
function upkeep(tries: PutAwayTries, plan: OfficePlan, standing: readonly GridPlacement[], notice: readonly PutAway[]) {
  const inventory = standing.map(p => ({ id: p.ownedId, itemId: SOFA.id, owner: 'treasury', acquiredAt: 0 }) as never);
  const rows = companyFurniture(inventory, { items: [SOFA] } as never, standing, plan);
  const gone = tries.begin(plan, outgrownPieces(rows, { placements: standing.map(stored) }));
  for (const r of gone) tries.done(plan, r.ownedId);
  const told = withPutAway(notice, gone.map(r => ({ ownedId: r.ownedId, name: r.ownedId, resized: false, facility: pressedByFacility(r, plan) })));
  return { gone: gone.map(r => r.ownedId), notice: told };
}

test('one facility presses several pieces at once: every one of them is put away, not only the first', () => {
  const [bare, one] = [room(3), room(3, 'facility.reading-corner')];
  const standing = piecesLostTo(bare, one, 5, '柜');
  const got = upkeep(new PutAwayTries(), one, standing, []);
  assert.deepEqual(got.gone.sort(), standing.map(p => p.ownedId).sort());
  assert.equal(putAwayText(got.notice), '新设施占了这块地方，「柜1」「柜2」「柜3」等 5 件已经收回仓库。');
});

test('facilities bought one after the other while the notice is still open: it adds up, the pieces of the first one stay in it', () => {
  const [bare, one, two] = [room(3), room(3, 'facility.reading-corner'), room(3, 'facility.reading-corner', 'facility.tea-room')];
  const [first, second] = [piecesLostTo(bare, one, 2, '柜'), piecesLostTo(one, two, 2, '凳')];
  const tries = new PutAwayTries();
  const after = upkeep(tries, one, [...first, ...second], []);
  assert.deepEqual(after.gone, ['柜1', '柜2']);
  const both = upkeep(tries, two, second, after.notice);
  assert.deepEqual(both.gone, ['凳1', '凳2']);
  assert.deepEqual(both.notice.map(p => p.ownedId), ['柜1', '柜2', '凳1', '凳2']);
  assert.equal(putAwayText(both.notice), '新设施占了这块地方，「柜1」「柜2」「凳1」等 4 件已经收回仓库。');
});
