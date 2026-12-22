// Which of the company's pets are in the office today and which rest (block U9). At most MAX_PETS are out; with more they
// take turns by the day of this computer's clock, and whatever was bought today is out in any case. Pure: the caller
// hands in the time. test/office3d/petRoster.test.ts.
import type { OwnedItem, WorldCatalogItem } from '@agent-office/shared';
import { MAX_PETS, PET_REGISTRY, petOf, petsToday, type Pet } from './pets.ts';

export interface OwnedPet extends Pet {
  /** When it was bought (ms). */
  acquiredAt: number;
}

export interface PetRoster { out: OwnedPet[]; resting: OwnedPet[] }

/** The day on this computer's calendar as a number that goes up by one every local midnight, summer time or not. */
export function localDay(now: number): number {
  const d = new Date(now);
  return Math.round(Date.UTC(d.getFullYear(), d.getMonth(), d.getDate()) / 86_400_000);
}

/** The next local midnight. */
export function nextLocalDay(now: number): number {
  const d = new Date(now);
  return new Date(d.getFullYear(), d.getMonth(), d.getDate() + 1).getTime();
}

/** The pets the treasury owns, in the order they were bought. */
export function companyPets(inventory: readonly Pick<OwnedItem, 'id' | 'itemId' | 'owner' | 'acquiredAt'>[], items: readonly Pick<WorldCatalogItem, 'id' | 'category' | 'assetKey'>[]): OwnedPet[] {
  const keys = new Map(items.filter(i => i.category === 'pet').map(i => [i.id, i.assetKey]));
  return inventory.flatMap(o => {
    const entry = o.owner === 'treasury' ? petOf(keys.get(o.itemId)) : null;
    return entry ? [{ id: o.id, kind: entry.kind, acquiredAt: o.acquiredAt }] : [];
  });
}

/** Who is out at `now` and who rests, both in the order given. */
export function petRoster(owned: readonly OwnedPet[], now: number): PetRoster {
  const day = localDay(now);
  // The newest first; then those whose turn it is.
  const today = owned.filter(p => localDay(p.acquiredAt) === day).sort((a, b) => b.acquiredAt - a.acquiredAt);
  const turn = petsToday(owned, day).map(p => p.id);
  const ids = new Set([...new Set([...today.map(p => p.id), ...turn])].slice(0, MAX_PETS));
  return { out: owned.filter(p => ids.has(p.id)), resting: owned.filter(p => !ids.has(p.id)) };
}

const names = (pets: readonly Pet[]) => pets.map(p => PET_REGISTRY[p.kind].label).join('、');

/** What the shop says about it, line by line. */
export function petRosterText(roster: PetRoster): string[] {
  if (roster.resting.length === 0) return [`一次最多出来 ${MAX_PETS} 只，再多的就在窝里休息，每天换班；刚买的当天一定出来。`];
  return [
    `一次最多出来 ${MAX_PETS} 只，其它的在窝里休息，明天换班；刚买的当天一定出来。`,
    `今天出来：${names(roster.out)}`, `今天在休息：${names(roster.resting)}`,
  ];
}
