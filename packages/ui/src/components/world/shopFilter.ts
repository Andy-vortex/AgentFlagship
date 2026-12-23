// Finding things in the shop (block SW-G, design 6.1): the search, the filters, the order, and which rows of a long
// list are drawn. Pure: no React, no network. 「买得起」 and 「已拥有」 only read the state shopItemStatus gives an item
// (the kernel's prices, balances and inventory); nothing about money is worked out here.
import type { WorldCatalog, WorldCatalogItem } from '@agent-office/shared/world';
import { groupOf, itemKindLabel, itemsForTab, type ShopItemStatus, type ShopTab } from './shopModel.ts';

export type ShopSort = 'default' | 'price-up' | 'price-down' | 'name';

export const SHOP_SORTS: ReadonlyArray<{ id: ShopSort; label: string }> = [
  { id: 'default', label: '按种类' },
  { id: 'price-up', label: '便宜的在前' },
  { id: 'price-down', label: '贵的在前' },
  { id: 'name', label: '按名字' },
];

/**
 * Prices in four steps. Where they lie comes from the catalog itself: of the 164 things on sale (block K6) 63 cost at
 * most 200, 54 up to 500, 25 up to 1,000 and 22 more than that; with the 204 of SW-E it is 80, 65, 33 and 26. So each
 * step holds a fair part, small clothes stand apart from furniture, and decor and rooms from both.
 */
export const PRICE_BANDS = [
  { id: 'to-200', label: '200 以内', over: 0, upTo: 200 },
  { id: 'to-500', label: '201–500', over: 200, upTo: 500 },
  { id: 'to-1000', label: '501–1,000', over: 500, upTo: 1000 },
  { id: 'above', label: '1,000 以上', over: 1000, upTo: Infinity },
] as const;
export type PriceBand = (typeof PRICE_BANDS)[number]['id'];

/** The step an item's price is in; null for what has no price to pay (free, or a reward). */
export function priceBandOf(item: Pick<WorldCatalogItem, 'price' | 'payer' | 'reward'>): PriceBand | null {
  if (item.payer === 'free' || item.reward) return null;
  return PRICE_BANDS.find(b => item.price <= b.upTo)!.id;
}

/** The steps to offer for these items: those with something in them, and none when all are in one. */
export function priceBandsOf(items: readonly WorldCatalogItem[]): Array<(typeof PRICE_BANDS)[number]> {
  const there = new Set(items.map(priceBandOf));
  const bands = PRICE_BANDS.filter(b => there.has(b.id));
  return bands.length > 1 ? bands : [];
}

export interface ShopFilter {
  query: string;
  /** A slot, a furniture zone or a place of decor (shopModel.ts shopGroups); null: the whole tab. */
  group: string | null;
  own: 'all' | 'missing' | 'owned';
  affordable: boolean;
  price: PriceBand | null;
  /** 'all' leaves what is out of season to 「往季」, unless somebody looks for it by name or by set. */
  season: 'all' | 'now' | 'past';
  set: string | null;
  sort: ShopSort;
}

export const NO_FILTER: ShopFilter = Object.freeze({ query: '', group: null, own: 'all', affordable: false, price: null, season: 'all', set: null, sort: 'default' });

/** One item on the shelf, with its state for the chosen member. */
export interface ShelfRow {
  item: WorldCatalogItem;
  status: ShopItemStatus;
  ownedCount: number;
}

const plain = (text: string) => text.normalize('NFKC').toLowerCase().replace(/\s+/g, '');

export function searchWords(query: string): string[] {
  return query.split(/\s+/).map(plain).filter(Boolean);
}

/** Every word must occur in the name, the description, a tag or the kind (「头饰」), in any order. */
export function matchesQuery(item: WorldCatalogItem, words: readonly string[]): boolean {
  if (words.length === 0) return true;
  const text = [item.name, item.description ?? '', itemKindLabel(item), ...(item.tags ?? [])].map(plain).join('\n');
  return words.every(w => text.includes(w));
}

const isPast = (row: ShelfRow) => row.status.kind === 'outOfSeason';

/** How many of the filters behind the 「筛选」 button are on (the order is not a filter). */
export function filterCount(f: ShopFilter): number {
  return Number(f.own !== 'all') + Number(f.affordable) + Number(f.price !== null) + Number(f.season !== 'all') + Number(f.set !== null);
}

/** Whether anything hides items now. */
export function isFiltering(f: ShopFilter): boolean {
  return filterCount(f) > 0 || f.group !== null || searchWords(f.query).length > 0;
}

/** The filters that are on, in words, for when they leave nothing: 「200 以内、买得起」. The search is not one of them. */
export function filterWords(f: ShopFilter, groupLabel = '', setName = ''): string {
  return [
    f.group && groupLabel, f.set && setName && `套装「${setName}」`, PRICE_BANDS.find(b => b.id === f.price)?.label, f.affordable && '买得起',
    f.own === 'missing' && '还没有的', f.own === 'owned' && '已拥有', f.season === 'now' && '应季限定', f.season === 'past' && '往季',
  ].filter(Boolean).join('、');
}

const byName = new Intl.Collator('zh-Hans-CN', { numeric: true });

function sorted(rows: readonly ShelfRow[], sort: ShopSort): ShelfRow[] {
  const list = [...rows];
  // sort() is stable: equal prices keep the order of the shelf.
  if (sort === 'price-up') list.sort((a, b) => a.item.price - b.item.price);
  else if (sort === 'price-down') list.sort((a, b) => b.item.price - a.item.price);
  else if (sort === 'name') list.sort((a, b) => byName.compare(a.item.name, b.item.name));
  // Whatever the order, what cannot be bought before its season comes round again stands last.
  return [...list.filter(r => !isPast(r)), ...list.filter(isPast)];
}

/**
 * The rows to show. `keepId` is the item a purchase is going on for: it stays whatever the filters say, or its
 * confirmation and its result would vanish with it (bought: no longer 「还没有」; paid: no longer 「买得起」).
 */
export function filterShelf(rows: readonly ShelfRow[], f: ShopFilter, keepId: string | null = null): ShelfRow[] {
  const words = searchWords(f.query);
  return sorted(rows.filter(row => {
    const { item, status, ownedCount } = row;
    if (item.id === keepId) return true;
    if (f.group && groupOf(item)?.id !== f.group) return false;
    if (f.set && !item.sets?.includes(f.set)) return false;
    if (f.own === 'owned' && ownedCount === 0) return false;
    if (f.own === 'missing' && ownedCount > 0) return false;
    if (f.affordable && status.kind !== 'buyable') return false;
    if (f.price && priceBandOf(item) !== f.price) return false;
    if (f.season === 'now' && (!item.availability || isPast(row))) return false;
    if (f.season === 'past' && !isPast(row)) return false;
    if (f.season === 'all' && isPast(row) && words.length === 0 && !f.set && f.own !== 'owned') return false;
    return matchesQuery(item, words);
  }), f.sort);
}

/** What the shelf leaves out only because its season is over: the shop says so under the list instead of hiding it. */
export function pastLeftOut(rows: readonly ShelfRow[], f: ShopFilter): ShelfRow[] {
  if (f.season !== 'all' || f.own === 'owned' || f.affordable || f.set || searchWords(f.query).length) return [];
  return filterShelf(rows, { ...f, season: 'past' });
}

/** Where else the words of the search are found: 「家具 2」, for the tabs shown other than this one. */
export function hitsElsewhere(
  catalog: Pick<WorldCatalog, 'items'> | null, inventory: Parameters<typeof itemsForTab>[2], tabs: ReadonlyArray<{ id: ShopTab; label: string }>, tab: ShopTab, query: string,
): Array<{ id: ShopTab; label: string; count: number }> {
  const words = searchWords(query);
  if (words.length === 0) return [];
  return tabs.filter(t => t.id !== tab)
    .map(t => ({ id: t.id, label: t.label, count: itemsForTab(catalog, t.id, inventory).filter(i => matchesQuery(i, words)).length }))
    .filter(t => t.count > 0);
}

// ---- which rows are drawn ----------------------------------------------------------------------------------------

/** Space between two rows of the list, in px (the same as --o3d-space-2). */
export const SHELF_GAP = 8;
/** Rows kept above and below the ones in view. */
export const SHELF_OVERSCAN = 4;

/** Items per line put into rows. */
export function shelfRows<T>(items: readonly T[], cols: number): T[][] {
  const rows: T[][] = [];
  for (let i = 0; i < items.length; i += cols) rows.push(items.slice(i, i + cols));
  return rows;
}

/** Where each row starts, and (one more, at the end) how tall the whole list is. A height not measured yet is `guess`. */
export function shelfOffsets(heights: ReadonlyArray<number | undefined>, guess: number): number[] {
  const out = [0];
  heights.forEach((h, i) => out.push(out[i] + (h ?? guess) + (i < heights.length - 1 ? SHELF_GAP : 0)));
  return out;
}

/**
 * The rows to draw: those between `top` and `top + height` of the list, a few more on both sides, and always the `keep`
 * ones (the row with the keyboard focus, the row of a purchase), so focus never falls off a row that scrolled away.
 */
export function shelfWindow(offsets: readonly number[], top: number, height: number, keep: readonly number[] = []): number[] {
  const count = offsets.length - 1;
  let first = 0;
  while (first < count - 1 && offsets[first + 1] <= top) first++;
  let last = first;
  while (last < count - 1 && offsets[last + 1] < top + height) last++;
  const from = Math.max(0, first - SHELF_OVERSCAN);
  const to = Math.min(count - 1, last + SHELF_OVERSCAN);
  const shown = new Set(keep.filter(i => i >= 0 && i < count));
  for (let i = from; i <= to; i++) shown.add(i);
  return [...shown].sort((a, b) => a - b);
}

export interface ShelfLine {
  /** Of these very items in this many columns: a line of others is another line, measured and drawn anew. */
  key: string;
  top: number;
  /** Its place among the lines, and its items with their place in the whole list. */
  at: number;
  cells: Array<{ row: ShelfRow; index: number; current: boolean }>;
}

/**
 * The lines of the list to draw now, and how tall all of it is. Always among them: the line of the current item (the one
 * with the keyboard) and those of the `pinned` ones (being bought, being tried on), wherever the scroll is.
 */
export function shelfPlan({ rows, cols, heights, guess, view, current, pinned }: {
  rows: readonly ShelfRow[]; cols: number; heights: ReadonlyMap<string, number>; guess: number;
  view: { top: number; height: number }; current: number; pinned: ReadonlyArray<string | null>;
}): { lines: ShelfLine[]; count: number; height: number } {
  const all = shelfRows(rows, cols);
  const keys = all.map(line => cols + ':' + line.map(r => r.item.id).join('|'));
  const offsets = shelfOffsets(keys.map(k => heights.get(k)), guess);
  const keep = [current, ...pinned.map(id => (id ? rows.findIndex(r => r.item.id === id) : -1))].filter(i => i >= 0).map(i => Math.floor(i / cols));
  return {
    count: all.length,
    height: offsets[offsets.length - 1],
    lines: shelfWindow(offsets, view.top, view.height, keep).map(at => ({
      key: keys[at], top: offsets[at], at,
      cells: all[at].map((row, i) => ({ row, index: at * cols + i, current: at * cols + i === current })),
    })),
  };
}

/** The item an arrow key moves to in a list of `cols` columns; null for a key that is not the list's. */
export function shelfKeyTarget(key: string, index: number, count: number, cols: number): number | null {
  if (count === 0) return null;
  const clamp = (i: number) => Math.max(0, Math.min(count - 1, i));
  switch (key) {
    case 'ArrowDown': return index + cols < count ? index + cols : Math.floor(index / cols) < Math.floor((count - 1) / cols) ? count - 1 : index;
    case 'ArrowUp': return index - cols >= 0 ? index - cols : index;
    case 'ArrowRight': return cols > 1 ? clamp(index + 1) : null;
    case 'ArrowLeft': return cols > 1 ? clamp(index - 1) : null;
    case 'PageDown': return clamp(index + 5 * cols);
    case 'PageUp': return clamp(index - 5 * cols);
    case 'Home': return 0;
    case 'End': return count - 1;
    default: return null;
  }
}

/** Whether a set is found by the search: by its own words or by one of its items. */
export function setMatches(set: { name: string; description?: string; items: readonly WorldCatalogItem[] }, query: string): boolean {
  const words = searchWords(query);
  const text = plain(set.name + '\n' + (set.description ?? ''));
  return words.every(w => text.includes(w)) || set.items.some(i => matchesQuery(i, words));
}

// ---- how the shop lies in the view ----------------------------------------------------------------------

/** Wide the shop is this many px. */
export const SHOP_WIDE = 720;
/** From this view width on the room still shows beside the wide shop. */
export const ROOM_BESIDE_WIDE = 1100;

/**
 * How the shop lies in a view this wide: spread out or not, and in how many columns. While something is being tried on the
 * office must be seen, so where the wide shop would cover it the shop draws back to its narrow form until that ends.
 */
export function shopSpread(wide: boolean, viewWidth: number, trying: boolean): { canWiden: boolean; wide: boolean; cols: 1 | 2 | 3 } {
  const width = Math.min(SHOP_WIDE, viewWidth - 24);
  const canWiden = width >= 560;
  const spread = wide && canWiden && (!trying || viewWidth >= ROOM_BESIDE_WIDE);
  return { canWiden, wide: spread, cols: !spread ? 1 : width >= 680 ? 3 : 2 };
}
