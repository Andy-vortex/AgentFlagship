// Seasons and sets of the shop. SW-E writes the shared rule (packages/shared/src/world-season.ts, the same as the
// kernel's); until both blocks meet, this file stands in for it with the very same names and signatures, so that joining
// them is one line here: `export * from '@agent-office/shared/world-season';`. Hints only: the kernel decides.
import type { CatalogAvailability, OwnedItem, WorldCatalog, WorldCatalogItem } from '@agent-office/shared/world';

/** A day of the year on this computer's clock: month 1..12, day 1..31. */
export interface LocalDay { month: number; day: number }

export function localDay(now: Date = new Date()): LocalDay {
  return { month: now.getMonth() + 1, day: now.getDate() };
}

type Seasonal = { availability?: CatalogAvailability };

export type SeasonState =
  | { kind: 'always' }
  | { kind: 'in'; from: LocalDay; to: LocalDay }
  | { kind: 'out'; from: LocalDay; to: LocalDay };

const dayOf = (text: string): LocalDay => ({ month: Number(text.slice(0, 2)), day: Number(text.slice(3, 5)) });
const order = (d: LocalDay) => d.month * 100 + d.day;

/** Both days are included; `from` after `to` runs over the new year. */
export function seasonState(item: Seasonal, today: LocalDay): SeasonState {
  if (!item.availability) return { kind: 'always' };
  const [from, to] = [dayOf(item.availability.from), dayOf(item.availability.to)];
  const [a, b, d] = [order(from), order(to), order(today)];
  return { kind: (a <= b ? a <= d && d <= b : d >= a || d <= b) ? 'in' : 'out', from, to };
}

const dayText = (d: LocalDay) => `${d.month} 月 ${d.day} 日`;

/** 「12 月 1 日—1 月 10 日限定」; null for an item sold all year. */
export function seasonText(item: Seasonal): string | null {
  return item.availability ? `${dayText(dayOf(item.availability.from))}—${dayText(dayOf(item.availability.to))}限定` : null;
}

/** 「12 月再来」 while the item is out of season, with the day when it is later this very month; else null. */
export function seasonReturnText(item: Seasonal, today: LocalDay): string | null {
  const state = seasonState(item, today);
  if (state.kind !== 'out') return null;
  return state.from.month === today.month && state.from.day > today.day ? `${dayText(state.from)}再来` : `${state.from.month} 月再来`;
}

/** The items of a set, in the order of the catalog. */
export function itemsOfSet(catalog: Pick<WorldCatalog, 'items'>, setId: string): WorldCatalogItem[] {
  return catalog.items.filter(i => i.sets?.includes(setId));
}

export interface SetProgress { setId: string; total: number; owned: number; missing: string[]; complete: boolean }

/**
 * How much of a set there is: what a member pays for counts when `memberId` has it, what the treasury pays for when the
 * company has it; several copies of one item count once. An item no longer sold counts only for whoever has it.
 */
export function setProgress(
  catalog: Pick<WorldCatalog, 'items'>, inventory: readonly Pick<OwnedItem, 'itemId' | 'owner'>[], setId: string, memberId: string | null,
): SetProgress {
  const has = (item: WorldCatalogItem) => {
    const owner = item.payer === 'treasury' ? 'treasury' : memberId === null ? null : `member:${memberId}`;
    return owner !== null && inventory.some(o => o.itemId === item.id && o.owner === owner);
  };
  const items = itemsOfSet(catalog, setId).filter(i => !i.retired || has(i));
  const missing = items.filter(i => !has(i)).map(i => i.id);
  return { setId, total: items.length, owned: items.length - missing.length, missing, complete: items.length > 0 && missing.length === 0 };
}
