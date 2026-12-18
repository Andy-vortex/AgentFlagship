// P1b item 23: the arrange panel's grid cursor (office3d/logic/gridCursor.ts). The page-level part
// (focus into the panel, Enter/Space on the map) is in scripts/verify-world-browser.py.
import assert from 'node:assert/strict';
import test from 'node:test';
import { cursorCells, moveCursor } from '../../src/office3d/logic/gridCursor.ts';

test('grid cursor: arrows move one cell, Shift four, and stay inside the grid', () => {
  const at = { col: 2, row: 3 };
  assert.deepEqual(moveCursor(at, 'ArrowLeft', false, 10, 8), { col: 1, row: 3 });
  assert.deepEqual(moveCursor(at, 'ArrowRight', false, 10, 8), { col: 3, row: 3 });
  assert.deepEqual(moveCursor(at, 'ArrowUp', false, 10, 8), { col: 2, row: 2 });
  assert.deepEqual(moveCursor(at, 'ArrowDown', false, 10, 8), { col: 2, row: 4 });
  assert.deepEqual(moveCursor(at, 'ArrowRight', true, 10, 8), { col: 6, row: 3 });
  assert.deepEqual(moveCursor(at, 'ArrowLeft', true, 10, 8), { col: 0, row: 3 });
  assert.deepEqual(moveCursor({ col: 9, row: 7 }, 'ArrowRight', false, 10, 8), { col: 9, row: 7 });
  assert.deepEqual(moveCursor({ col: 9, row: 7 }, 'ArrowDown', true, 10, 8), { col: 9, row: 7 });
  assert.deepEqual(moveCursor({ col: 0, row: 0 }, 'ArrowUp', false, 10, 8), { col: 0, row: 0 });
});

test('grid cursor: Home and End go to the row ends; other keys are not cursor keys', () => {
  assert.deepEqual(moveCursor({ col: 4, row: 2 }, 'Home', false, 10, 8), { col: 0, row: 2 });
  assert.deepEqual(moveCursor({ col: 4, row: 2 }, 'End', false, 10, 8), { col: 9, row: 2 });
  for (const key of ['Enter', ' ', 'Tab', 'Escape', 'a']) assert.equal(moveCursor({ col: 4, row: 2 }, key, false, 10, 8), null, key);
});

test('grid cursor: the cells a piece would cover at the cursor, turned or not, clipped to the grid', () => {
  // 2 wide, 1 deep at (1, 1) on a 4-column grid: cells 5 and 6.
  assert.deepEqual(cursorCells({ col: 1, row: 1 }, { w: 2, d: 1 }, 0, 4, 4), [5, 6]);
  // Turned a quarter: 1 wide, 2 deep: cells 5 and 9.
  assert.deepEqual(cursorCells({ col: 1, row: 1 }, { w: 2, d: 1 }, 1, 4, 4), [5, 9]);
  // At the right edge only the cell inside is listed.
  assert.deepEqual(cursorCells({ col: 3, row: 0 }, { w: 2, d: 1 }, 0, 4, 4), [3]);
});
