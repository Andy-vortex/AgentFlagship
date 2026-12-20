// Keyboard for the arrange panel's grid map (ui/ArrangePanel.tsx): a cursor that the arrow keys move
// over the office grid (Shift for four cells, Home/End to the row's ends), where Enter or Space puts
// the selected piece. The cursor is the piece's top-left corner, as GridPlacement's col/row are.
// Pure, so the unit tests can run it.
import { cellsOf, type Footprint } from './furnitureGrid.ts';

export interface GridCursor {
  col: number;
  row: number;
}

/** Where the cursor goes for a key, or null when the key is not a cursor key. Stays inside the grid. */
export function moveCursor(cursor: GridCursor, key: string, shift: boolean, cols: number, rows: number): GridCursor | null {
  const step = shift ? 4 : 1;
  const clamp = (v: number, n: number) => Math.min(Math.max(0, n - 1), Math.max(0, v));
  switch (key) {
    case 'ArrowLeft':
      return { col: clamp(cursor.col - step, cols), row: cursor.row };
    case 'ArrowRight':
      return { col: clamp(cursor.col + step, cols), row: cursor.row };
    case 'ArrowUp':
      return { col: cursor.col, row: clamp(cursor.row - step, rows) };
    case 'ArrowDown':
      return { col: cursor.col, row: clamp(cursor.row + step, rows) };
    case 'Home':
      return { col: 0, row: cursor.row };
    case 'End':
      return { col: Math.max(0, cols - 1), row: cursor.row };
    default:
      return null;
  }
}

/** The cells a piece would cover with its corner at the cursor (index = row * cols + col), inside the grid only. */
export function cursorCells(cursor: GridCursor, footprint: Footprint | undefined | null, turns: number, cols: number, rows: number): number[] {
  const size = cellsOf(footprint, turns);
  const out: number[] = [];
  for (let y = cursor.row; y < Math.min(rows, cursor.row + size.d); y++) {
    for (let x = cursor.col; x < Math.min(cols, cursor.col + size.w); x++) out.push(y * cols + x);
  }
  return out;
}
