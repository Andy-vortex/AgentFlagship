// Where the fake kernel (fixture.ts) lets furniture stand, by the kernel's rule (crates/kernel/src/world/layout.rs):
// inside the room of the office's level and off the built-in furniture, seats and walkways. The kernel reads a
// table generated from the floor plan (scripts/contract/office-grid.mts); this reads the plan itself, the same way.
// Loaded only when a piece is placed, so the page does not carry it. test/world-fixture-layout.test.ts compares
// every level with the kernel's table.
import { blockedCells } from '../office3d/logic/furnitureGrid.ts';
import { DESK_ROWS, deskRowsFor, planOfficeRoom, type OfficeLevel, type OfficePlan } from '../office3d/logic/officePlan.ts';

interface Room { plan: OfficePlan; blocked: Uint8Array }

const rooms = new Map<OfficeLevel, Room[]>();

/** The rooms a level can have: level 0 grows with the number of people, which the kernel does not know. */
function roomsOf(level: OfficeLevel): Room[] {
  let found = rooms.get(level);
  if (!found) {
    found = [];
    for (let rows = level > 0 ? DESK_ROWS : deskRowsFor({ level }, -1); rows <= DESK_ROWS; rows++) {
      const plan = planOfficeRoom({ level }, rows);
      found.push({ plan, blocked: blockedCells(plan) });
    }
    rooms.set(level, found);
  }
  return found;
}

/** Whether a cell is free in at least one room of the level. */
export function cellFree(level: OfficeLevel, col: number, row: number): boolean {
  return roomsOf(level).some(({ plan, blocked }) =>
    col >= 0 && row >= 0 && col < plan.gridCols && row < plan.gridRows && !blocked[row * plan.gridCols + col]);
}

/** Whether a piece of w × d cells whose back-left cell is (col, row) stands on free cells only. */
export function roomTakes(level: OfficeLevel, col: number, row: number, w: number, d: number): boolean {
  for (let r = row; r < row + d; r++) {
    for (let c = col; c < col + w; c++) if (!cellFree(level, c, r)) return false;
  }
  return true;
}
