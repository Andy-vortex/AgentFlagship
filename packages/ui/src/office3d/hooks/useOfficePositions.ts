// The organization's seats and titles for the 3D view; loads it when the view opens (org/hooks.ts).
import { useMemo } from 'react';
import { useOrgSync } from '../../org/hooks';
import { useOrgStore } from '../../org/store.ts';
import { officePositionsOf, type OfficePositions } from '../logic/positions.ts';

export function useOfficePositions(): OfficePositions {
  useOrgSync();
  const members = useOrgStore(s => s.org?.members);
  return useMemo(() => officePositionsOf(members), [members]);
}
