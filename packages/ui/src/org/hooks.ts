// Loading for the views that show the organization (settings page, 3D office).
import { useEffect } from 'react';
import { useOfficeStore } from '../store/useOfficeStore';
import { useOrgStore } from './store.ts';

/**
 * Loads the organization when the view opens and again after the office connection comes back (an
 * ORG_UPDATED may have been missed). Harmless when several views use it: one request at a time, and none
 * at all while the local service has no organization routes (org/api.ts ORG_SERVED).
 */
export function useOrgSync(): void {
  useEffect(() => {
    void useOrgStore.getState().load();
    return useOfficeStore.subscribe((state, previous) => {
      if (state.wsStatus !== previous.wsStatus && state.wsStatus === 'connected') void useOrgStore.getState().load();
    });
  }, []);
}
