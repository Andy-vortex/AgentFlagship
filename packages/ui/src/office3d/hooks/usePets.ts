// The company's pets for the 3D view: which ones are out today (hooks/usePetRoster.ts), where each wants to be now (logic/pets.ts), and who
// was just paid. Wakes up only when a new 30-second slot begins or somebody was paid; with motion off, never.
import { useEffect, useMemo, useState } from 'react';
import { subscribeLedgerAppended } from '../../world/store.ts';
import type { FurnitureRow } from '../logic/companyFurniture.ts';
import { paidMembers } from '../logic/coinFloat.ts';
import { cellsOf } from '../logic/furnitureGrid.ts';
import type { Bounds, OfficePlan } from '../logic/officePlan.ts';
import {
  PAYDAY_MS, PET_REGISTRY, nextPetChange, petCorner, petFloor, petGoals, petHomes, petsOverride,
  type PetDemo, type PetFloor, type PetGoal, type PetHome, type PetPerson,
} from '../logic/pets.ts';
import { petClock, usePetRoster } from './usePetRoster';

export interface PetsNow {
  pets: readonly PetDemo[];
  goals: ReadonlyMap<string, PetGoal>;
  /** Where the baskets stand (none for a pet the test driver put somewhere). */
  homes: ReadonlyMap<string, PetHome>;
  floor: PetFloor;
}

/** Furniture that lies flat: pets walk over it. */
const FLAT = /rug|doormat/;

const NOBODY: ReadonlySet<string> = new Set();

/** `lovers`: members who are mad about pets (logic/petLovers.ts). */
export function usePets(plan: OfficePlan, rows: readonly FurnitureRow[], people: readonly PetPerson[], enabled: boolean, lovers: ReadonlySet<string> = NOBODY): PetsNow {
  const [clock] = useState(petClock);
  const [now, setNow] = useState(clock);
  const [demo] = useState(() => petsOverride(typeof window === 'undefined' ? undefined : window));
  const roster = usePetRoster();
  const pets: readonly PetDemo[] = demo ?? roster.out;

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

  // Around the pet corner the company bought; without one in the quiet of the lounge.
  const corner = useMemo(() => petCorner(plan), [plan]);
  // One order for everybody owned, so a basket stays where it is whoever is out today.
  const homes = useMemo(() => petHomes(plan, floor, demo ? demo.filter(p => !p.pin) : [...roster.out, ...roster.resting].sort((a, b) => a.acquiredAt - b.acquiredAt || (a.id < b.id ? -1 : 1)), corner), [plan, floor, demo, roster, corner]);
  const goals = useMemo(() => {
    const free = pets.filter(p => !p.pin);
    const out = petGoals({ now, plan, floor, homes, pets: free, people, paid: [...paid].filter(([, until]) => until > now).map(([id]) => id), lovers, enabled });
    for (const p of pets) if (p.pin) out.set(p.id, p.pin);
    return out;
  }, [now, plan, floor, homes, pets, people, paid, lovers, enabled]);
  return useMemo(() => ({ pets, goals, homes, floor }), [pets, goals, homes, floor]);
}
