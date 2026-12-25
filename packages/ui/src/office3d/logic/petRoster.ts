// Which of the company's pets are in the office today and which rest (block U9). What stays in one place (a tank, a stand)
// is always there. Of those that walk at most MAX_PETS are out; with more they take turns by the day of this computer's
// clock, and whatever was bought today is out first. Pure: the caller hands in the time. test/office3d/petRoster.test.ts.
import type { OwnedItem, WorldCatalogItem } from '@agent-office/shared';
import { MAX_PETS, PET_REGISTRY, petOf, petsToday, type Pet } from './pets.ts';

export interface OwnedPet extends Pet {
  /** When it was bought (ms). */
  acquiredAt: number;
}

export interface PetRoster {
  out: OwnedPet[];
  resting: OwnedPet[];
  /** Of those who rest, who is out tomorrow; absent while nobody rests. */
  tomorrow?: OwnedPet[];
}

const settled = (p: Pet) => PET_REGISTRY[p.kind].settled;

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

/** The ids of the pets that walk and are out at `now`. */
function walkersOut(owned: readonly OwnedPet[], now: number): Set<string> {
  const day = localDay(now);
  const walkers = owned.filter(p => !settled(p));
  // The newest first; then those whose turn it is.
  const today = walkers.filter(p => localDay(p.acquiredAt) === day).sort((a, b) => b.acquiredAt - a.acquiredAt);
  const turn = petsToday(walkers, day).map(p => p.id);
  return new Set([...new Set([...today.map(p => p.id), ...turn])].slice(0, MAX_PETS));
}

/** Who is out at `now` and who rests, both in the order given. */
export function petRoster(owned: readonly OwnedPet[], now: number): PetRoster {
  const ids = walkersOut(owned, now);
  const isOut = (p: OwnedPet) => settled(p) || ids.has(p.id);
  const roster: PetRoster = { out: owned.filter(isOut), resting: owned.filter(p => !isOut(p)) };
  if (roster.resting.length === 0) return roster;
  const next = walkersOut(owned, nextLocalDay(now));
  return { ...roster, tomorrow: roster.resting.filter(p => next.has(p.id)) };
}

const names = (pets: readonly Pet[]) => pets.map(p => PET_REGISTRY[p.kind].label).join('、');

/** What the shop says about it, line by line. */
export function petRosterText(roster: PetRoster): string[] {
  const stay = roster.out.filter(settled);
  const walk = roster.out.filter(p => !settled(p));
  const always = stay.length > 0 ? [`${names(stay)}一直摆在办公室里，不用换班。`] : [];
  const rule = `会走动的宠物一次最多出来 ${MAX_PETS} 只，再多的每天轮流休息；新买的当天先出来。`;
  if (roster.resting.length === 0) return [...always, rule];
  const soon = roster.resting.filter(p => roster.tomorrow?.includes(p));
  const later = roster.resting.filter(p => !roster.tomorrow?.includes(p));
  const back = [soon.length > 0 ? `${names(soon)}（明天出来）` : '', later.length > 0 ? `${names(later)}（过几天出来）` : ''].filter(Boolean).join('、');
  return [...always, rule, `今天出来：${names(walk)}`, `今天轮到休息，没有走丢：${back}`];
}
