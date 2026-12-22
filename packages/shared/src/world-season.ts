// Seasons and sets of the shop, for the interface: whether an item is on sale today, when it comes back, and how
// many of a set somebody has. Pure helpers only, nothing here reads a clock but localDay's default. The kernel
// decides (crates/kernel/src/world/catalog/season.rs, the same rule); what is computed here is a hint. Types are
// all it imports, so node can load `@agent-office/shared/world-season` directly (as world.ts).
import type { CatalogAvailability, OwnedItem, WorldCatalog, WorldCatalogItem } from './world.js';

/** A day of the year on this computer's clock: month 1..12, day 1..31. */
export interface LocalDay { month: number; day: number }

export function localDay(now: Date = new Date()): LocalDay {
  return { month: now.getMonth() + 1, day: now.getDate() };
}

type Seasonal = { availability?: CatalogAvailability };

/** Days per month in a year without 29 February: a season names days that exist in every year. */
const DAYS = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

function dayOf(text: string): LocalDay | null {
  const found = /^(\d{2})-(\d{2})$/.exec(text);
  if (!found) return null;
  const [month, day] = [Number(found[1]), Number(found[2])];
  return month >= 1 && month <= 12 && day >= 1 && day <= DAYS[month - 1] ? { month, day } : null;
}

const order = (d: LocalDay) => d.month * 100 + d.day;

export type SeasonState =
  /** Not a seasonal item: on sale all year. */
  | { kind: 'always' }
  /** On sale until `to`, that day included. */
  | { kind: 'in'; from: LocalDay; to: LocalDay }
  /** Back on `from`. */
  | { kind: 'out'; from: LocalDay; to: LocalDay };

/** Both days are included; `from` after `to` runs over the new year. A season that is not one never opens, as in the kernel. */
export function seasonState(item: Seasonal, today: LocalDay): SeasonState {
  if (!item.availability) return { kind: 'always' };
  const [from, to] = [dayOf(item.availability.from), dayOf(item.availability.to)];
  if (!from || !to) return { kind: 'out', from: from ?? { month: 1, day: 1 }, to: to ?? { month: 1, day: 1 } };
  const [a, b, d] = [order(from), order(to), order(today)];
  return { kind: (a <= b ? a <= d && d <= b : d >= a || d <= b) ? 'in' : 'out', from, to };
}

/** Whether the item can be bought today, as far as its season goes. */
export function isInSeason(item: Seasonal, today: LocalDay): boolean {
  return seasonState(item, today).kind !== 'out';
}

const dayText = (d: LocalDay) => `${d.month} 月 ${d.day} 日`;

/** 「12 月 1 日—1 月 10 日」; null for an item sold all year. */
export function seasonDates(item: Seasonal): string | null {
  if (!item.availability) return null;
  const [from, to] = [dayOf(item.availability.from), dayOf(item.availability.to)];
  return from && to ? `${dayText(from)}—${dayText(to)}` : null;
}

/** 「12 月 1 日—1 月 10 日限定」; null for an item sold all year. */
export function seasonText(item: Seasonal): string | null {
  const dates = seasonDates(item);
  return dates && dates + '限定';
}

/** 「12 月再来」 while the item is out of season, with the day (「12 月 20 日再来」) when it is later this very month, 「明年 10 月再来」 when that month is this one and over; else null. */
export function seasonReturnText(item: Seasonal, today: LocalDay): string | null {
  const state = seasonState(item, today);
  if (state.kind !== 'out') return null;
  // In the month it starts in 「12 月再来」 would say nothing: later this month it has a day, after the season it is a year away.
  if (state.from.month !== today.month) return `${state.from.month} 月再来`;
  return state.from.day > today.day ? `${dayText(state.from)}再来` : `明年 ${state.from.month} 月再来`;
}

/** The items of a set, in the order of the catalog. */
export function itemsOfSet(catalog: Pick<WorldCatalog, 'items'>, setId: string): WorldCatalogItem[] {
  return catalog.items.filter(i => i.sets?.includes(setId));
}

export interface SetProgress {
  setId: string;
  /** Different items of the set that can be had. */
  total: number;
  owned: number;
  /** Ids of the items still missing, in the order of the catalog. */
  missing: string[];
  complete: boolean;
}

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
