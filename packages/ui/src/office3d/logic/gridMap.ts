// The small top view of the grid in 「布置办公室」 (ui/ArrangePanel.tsx GridMap): what each cell is. Pure, so
// test/office3d/gridMap.test.ts can check the classification and, against index.css, that the four kinds
// and the cursor stay apart in both themes (WCAG non-text contrast 3:1) and not by colour alone:
//   free     plain surface                                  可以放
//   blocked  diagonal hatch (--ao-text-muted on surface)     放不了（桌椅、座位、走道）
//   piece    solid (--ao-text-secondary)                     已摆的家具
//   active   solid accent with a surface dot in the middle   选中的家具
//   target   (on top of any kind) a double ring, accent outside and surface inside: where Enter puts it
import { cellsOf, type Blocked, type Footprint, type GridPlacement } from './furnitureGrid.ts';

export type GridCellKind = 'free' | 'blocked' | 'piece' | 'active';

/** Words of the legend under the map, in the order it shows them. */
export const GRID_LEGEND: ReadonlyArray<{ kind: GridCellKind | 'target'; text: string }> = [
  { kind: 'free', text: '可以放' },
  { kind: 'blocked', text: '放不了' },
  { kind: 'piece', text: '已摆的家具' },
  { kind: 'active', text: '选中的家具' },
  { kind: 'target', text: '要摆到的位置' },
];

export interface MapPiece {
  ownedId: string;
  placement: GridPlacement;
  footprint?: Footprint | null;
}

/** Kind of every cell, row by row (index = row * cols + col). Pieces outside the grid are cut at its edge. */
export function gridCellKinds(cols: number, rows: number, blocked: Blocked, pieces: readonly MapPiece[], activeId: string | null): GridCellKind[] {
  const out = new Array<GridCellKind>(cols * rows);
  for (let i = 0; i < out.length; i++) out[i] = blocked[i] ? 'blocked' : 'free';
  for (const p of pieces) {
    const size = cellsOf(p.footprint, p.placement.turns);
    for (let y = Math.max(0, p.placement.row); y < Math.min(rows, p.placement.row + size.d); y++) {
      for (let x = Math.max(0, p.placement.col); x < Math.min(cols, p.placement.col + size.w); x++) {
        out[y * cols + x] = p.ownedId === activeId ? 'active' : 'piece';
      }
    }
  }
  return out;
}
