// The company's pets for the 3D view: which ones the treasury owns, where each wants to be now (logic/pets.ts), and who
// was just paid. Wakes up only when a new 30-second slot begins or somebody was paid; with motion off, never.
import { useEffect, useMemo, useState } from 'react';
import { subscribeLedgerAppended, useWorldStore } from '../../world/store.ts';
import type { FurnitureRow } from '../logic/companyFurniture.ts';
import { paidMembers } from '../logic/coinFloat.ts';
import { cellsOf } from '../logic/furnitureGrid.ts';
import type { Bounds, OfficePlan } from '../logic/officePlan.ts';
import {
  PAYDAY_MS, PET_REGISTRY, nextPetChange, petFloor, petGoals, petHomes, petOf, petsOverride, petsToday,
  type PetDemo, type PetFloor, type PetGoal, type PetHome, type PetPerson,
} from '../logic/pets.ts';
import { idleClockOverride } from './useIdleMotion';

const DAY = 86_400_000;

export interface PetsNow {
  pets: readonly PetDemo[];
  goals: ReadonlyMap<string, PetGoal>;
  /** Where the baskets stand (none for a pet the test driver put somewhere). */
  homes: ReadonlyMap<string, PetHome>;
  floor: PetFloor;
}

/** Furniture that lies flat: pets walk over it. */
const FLAT = /rug|doormat/;

/** `now()` of the idle schedule: the wall clock, or the test driver's (hooks/useIdleMotion.ts). */
function petClock(): () => number {
  const base = typeof window === 'undefined' ? null : idleClockOverride(window);
  const start = performance.now();
  return base === null ? () => Date.now() : () => base + Math.round(performance.now() - start);
}

export function usePets(plan: OfficePlan, rows: readonly FurnitureRow[], people: readonly PetPerson[], enabled: boolean): PetsNow {
  const [clock] = useState(petClock);
  const [now, setNow] = useState(clock);
  const [demo] = useState(() => petsOverride(typeof window === 'undefined' ? undefined : window));
  const ready = useWorldStore(s => s.status === 'ready');
  const inventory = useWorldStore(s => s.inventory);
  const catalog = useWorldStore(s => s.catalog);
  const day = Math.floor(now / DAY);
  const pets = useMemo<readonly PetDemo[]>(() => {
    if (demo) return demo;
    if (!ready || !catalog) return [];
    const keys = new Map(catalog.items.filter(i => i.category === 'pet').map(i => [i.id, i.assetKey]));
    return petsToday(inventory.flatMap(o => {
      const entry = o.owner === 'treasury' ? petOf(keys.get(o.itemId)) : null;
      return entry ? [{ id: o.id, kind: entry.kind }] : [];
    }), day);
  }, [demo, ready, inventory, catalog, day]);

  const floor = useMemo(() => petFloor(plan, rows.flatMap((r): Bounds[] => {
    if (!r.placement || r.problem || FLAT.test(r.item.id)) return [];
    const size = cellsOf(r.footprint, r.placement.turns);
    const x = plan.origin.x + r.placement.col * plan.cell;
    const z = plan.origin.z + r.placement.row * plan.cell;
    return [{ minX: x, maxX: x + size.w * plan.cell, minZ: z, maxZ: z + size.d * plan.cell }];
  })), [plan, rows]);

  // Who was paid, and until when that makes them interesting.
  const [paid, setPaid] = useState<ReadonlyMap<string, number>>(() => new Map());
  const some = pets.length > 0;
  useEffect(() => {
    if (!some) return;
    return subscribeLedgerAppended(news => {
      const who = paidMembers(news.entries);
      if (who.length === 0) return;
      const t = clock();
      setPaid(old => new Map([...[...old].filter(([, until]) => until > t), ...who.map((id): [string, number] => [id, t + PAYDAY_MS])]));
      setNow(t);
    });
  }, [some, clock]);

  const walks = pets.some(p => !p.pin && !PET_REGISTRY[p.kind].settled);
  useEffect(() => {
    if (!enabled || !walks) return;
    const ends = [...paid.values()].filter(t => t > now);
    const timer = window.setTimeout(() => setNow(clock()), Math.max(50, Math.min(nextPetChange(now), ...ends) - clock() + 5));
    return () => window.clearTimeout(timer);
  }, [enabled, walks, now, paid, clock]);

  const goals = useMemo(() => {
    const free = pets.filter(p => !p.pin);
    const out = petGoals({ now, plan, floor, pets: free, people, paid: [...paid].filter(([, until]) => until > now).map(([id]) => id), enabled });
    for (const p of pets) if (p.pin) out.set(p.id, p.pin);
    return out;
  }, [now, plan, floor, pets, people, paid, enabled]);
  const homes = useMemo(() => petHomes(plan, floor, pets.filter(p => !p.pin)), [plan, floor, pets]);
  return useMemo(() => ({ pets, goals, homes, floor }), [pets, goals, homes, floor]);
}
