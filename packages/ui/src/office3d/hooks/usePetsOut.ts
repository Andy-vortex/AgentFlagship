// Whether a pet of the company that walks is out in the office today, for what people do at the pet corner
// (logic/routine.ts): with one they bend down to it, without one they look at the sign over the empty nest. A tank or a
// parrot's stand is always there and no reason to bend down.
import { PET_REGISTRY } from '../logic/pets.ts';
import { usePetRoster } from './usePetRoster';

export function usePetsOut(): boolean {
  return usePetRoster().out.some(p => !PET_REGISTRY[p.kind].settled);
}
