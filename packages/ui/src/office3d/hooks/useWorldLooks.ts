// Wires the small world's member profiles and catalog into the 3D look registry (setWorldLooks) while a
// 3D office is on screen. It lives on the 3D side on purpose: world/ never imports office3d/, so three.js
// stays out of the main bundle. A world that is not loaded or not there ('unavailable', 'error') leaves
// every member with the default look, quietly.
import { useEffect } from 'react';
import { subscribeWorldLooks, useWorldStore } from '../../world/store.ts';
import { clearWorldLooks, setWorldLooks } from './useMemberProfile';

let mounted = 0;
let stop: (() => void) | null = null;

/**
 * Start passing profiles and catalog on: now when the world is loaded, then on every snapshot,
 * MEMBER_PROFILE_UPDATED, equip and catalog change. Counted, so two views (or StrictMode's double
 * mount) share one subscription; the returned function undoes one call, and the last one unsubscribes
 * and drops the world looks.
 */
export function connectWorldLooks(): () => void {
  mounted += 1;
  if (mounted === 1) {
    stop = subscribeWorldLooks((profiles, catalog) => {
      if (useWorldStore.getState().status === 'ready') setWorldLooks(profiles, catalog);
      else clearWorldLooks();
    });
  }
  let done = false;
  return () => {
    if (done) return;
    done = true;
    mounted -= 1;
    if (mounted > 0) return;
    stop?.();
    stop = null;
    clearWorldLooks();
  };
}

/** Mount in the 3D office view: looks follow the world while it is open. */
export function useWorldLooks(): void {
  useEffect(connectWorldLooks, []);
}
