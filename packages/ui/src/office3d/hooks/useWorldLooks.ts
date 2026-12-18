// The one line between the world data layer and the 3D looks (left open by B7 and B11): every member
// profile and the catalog go to setWorldLooks now and whenever either changes, so an equip (optimistic,
// then confirmed or rolled back) shows on the person at once. Mounted by the 3D view.
import { useEffect } from 'react';
import { subscribeWorldLooks } from '../../world/store.ts';
import { setWorldLooks } from './useMemberProfile';

export function useWorldLooks(): void {
  useEffect(() => subscribeWorldLooks(setWorldLooks), []);
}
