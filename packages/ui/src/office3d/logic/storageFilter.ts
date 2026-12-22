// Finding a piece in the store room of 「布置办公室」 (block U5): words, the kind of furniture, and the two groups
// 摆着的 / 在仓库. Pure; test/office3d/storageFilter.test.ts.
import type { FurnitureZone } from '@agent-office/shared';
import type { FurnitureRow } from './companyFurniture.ts';

export const FURNITURE_ZONES: ReadonlyArray<{ id: FurnitureZone; label: string }> = [
  { id: 'work', label: '办公' },
  { id: 'lounge', label: '休息' },
  { id: 'pantry', label: '茶水' },
  { id: 'decor', label: '摆设' },
];

/** From this many pieces on the search field shows. */
export const SEARCH_FROM = 6;

/** The kinds to offer: only those some piece has, and none when that would not narrow anything down. */
export function zonesToOffer(rows: readonly FurnitureRow[]): Array<{ id: FurnitureZone; label: string }> {
  const present = new Set(rows.map(r => r.item.zone));
  return present.size > 1 ? FURNITURE_ZONES.filter(z => present.has(z.id)) : [];
}

const plain = (text: string) => text.normalize('NFKC').toLowerCase().replace(/\s+/g, '');

/** Every word of the query must occur in the name or a tag, in any order. */
export function filterRows(rows: readonly FurnitureRow[], query: string, zone: FurnitureZone | null): FurnitureRow[] {
  const words = query.split(/\s+/).map(plain).filter(Boolean);
  return rows.filter(r => {
    if (zone && r.item.zone !== zone) return false;
    const text = [r.item.name, ...(r.item.tags ?? [])].map(plain).join('\n');
    return words.every(w => text.includes(w));
  });
}

/** Out in the room (also a place that no longer fits, so it can be put right), and in the store room. */
export function groupRows(rows: readonly FurnitureRow[]): { placed: FurnitureRow[]; stored: FurnitureRow[] } {
  return { placed: rows.filter(r => r.placement), stored: rows.filter(r => !r.placement) };
}
