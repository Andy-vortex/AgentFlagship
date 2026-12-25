// The company's pets today, for the room (hooks/usePets.ts) and for the shop (ui/PetRoster.tsx): the same answer in
// both, new when something is bought and at local midnight.
import { useEffect, useMemo, useState } from 'react';
import { useWorldStore } from '../../world/store.ts';
import { companyPets, nextLocalDay, petRoster, type PetRoster } from '../logic/petRoster.ts';
import { idleClockOverride } from './useIdleMotion';

/** `now()` of the pets: the wall clock, or the test driver's (hooks/useIdleMotion.ts). */
export function petClock(): () => number {
  const base = typeof window === 'undefined' ? null : idleClockOverride(window);
  const start = performance.now();
  return base === null ? () => Date.now() : () => base + Math.round(performance.now() - start);
}

/** Longest a browser timer can wait. */
const LONGEST = 2 ** 31 - 1;

export function usePetRoster(): PetRoster {
  const [clock] = useState(petClock);
  const [seen, setSeen] = useState(clock);
  const ready = useWorldStore(s => s.status === 'ready');
  const inventory = useWorldStore(s => s.inventory);
  const catalog = useWorldStore(s => s.catalog);
  const owned = useMemo(() => (ready && catalog ? companyPets(inventory, catalog.items) : []), [ready, inventory, catalog]);
  const roster = useMemo(() => petRoster(owned, seen), [owned, seen]);
  const some = owned.length > 0;
  useEffect(() => {
    if (!some) return;
    const timer = window.setTimeout(() => setSeen(clock()), Math.min(LONGEST, Math.max(1000, nextLocalDay(seen) - clock() + 50)));
    return () => window.clearTimeout(timer);
  }, [some, seen, clock]);
  return roster;
}
