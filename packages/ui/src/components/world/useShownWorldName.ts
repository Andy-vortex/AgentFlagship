import { useMemo } from 'react';
import { useWorldStore } from '../../world/store.ts';
import { shownWorldName, type ShownWorldName } from './worldName.ts';

/** The world's display name for the top bar and the welcome line, with its fallback state. */
export function useShownWorldName(fallback: string): ShownWorldName {
  const status = useWorldStore((s) => s.status);
  const world = useWorldStore((s) => s.world);
  const error = useWorldStore((s) => s.error);
  return useMemo(() => shownWorldName({ status, world, error }, fallback), [status, world, error, fallback]);
}
