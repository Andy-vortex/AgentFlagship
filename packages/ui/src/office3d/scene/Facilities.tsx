// The facilities the company bought (block U10), one batch for all of them (scene/facilityParts.ts). Mounted inside
// Room's shell group, so the dark theme tints them like the wings. Nothing is mounted while there are none.
import { useMemo } from 'react';
import type { FacilityPlace } from '../logic/facilities.ts';
import { facilityParts } from './facilityParts.ts';
import { useBatch } from './InstancedFurniture';
import { IDENTITY, partsBatch } from './instancing.ts';

export function Facilities({ places }: { places: readonly FacilityPlace[] }) {
  // The plan is made anew whenever somebody's state changes; the furniture only when what is owned or the room does.
  const key = places.map(p => `${p.id}@${p.things[0].minX},${p.things[0].minZ}`).join('|');
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const batch = useMemo(() => (places.length > 0 ? partsBatch(facilityParts(places), 1) : null), [key]);
  useBatch(batch, IDENTITY);
  return batch ? <primitive object={batch.object} /> : null;
}
