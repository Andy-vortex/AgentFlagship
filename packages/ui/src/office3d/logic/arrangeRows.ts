// The rows of the list in 「布置办公室」 (block ARR): how a piece stands, as a word with an icon of its own shape, and where.
// Pure; test/office3d/arrangePick.test.ts.
import { Archive, ImageOff, MapPin, TriangleAlert, type LucideIcon } from 'lucide-react';
import { cellText, type FurnitureRow } from './companyFurniture.ts';
import { PLACE_PROBLEM_TEXT } from './furnitureGrid.ts';

/** `misfit`: it was put out, and its place is taken or gone in the room as it is now. */
export type RowState = 'placed' | 'stored' | 'misfit' | 'undrawn';

export const ROW_STATE: Readonly<Record<RowState, { label: string; Icon: LucideIcon }>> = {
  placed: { label: '已摆上', Icon: MapPin },
  stored: { label: '没摆上', Icon: Archive },
  misfit: { label: '放不下', Icon: TriangleAlert },
  undrawn: { label: '摆不了', Icon: ImageOff },
};

export function rowState(row: Pick<FurnitureRow, 'model' | 'placement' | 'problem'>): RowState {
  return !row.model ? 'undrawn' : !row.placement ? 'stored' : row.problem ? 'misfit' : 'placed';
}

export function whereText(row: FurnitureRow): string {
  if (!row.model) return '还没有模型，先放在仓库';
  if (!row.placement) return '在仓库';
  if (row.problem) return `原来的位置放不下了（${PLACE_PROBLEM_TEXT[row.problem]}），重新摆一下`;
  return `摆在${cellText(row.placement)}${row.placement.turns ? '，转了 ' + row.placement.turns * 90 + '°' : ''}`;
}
