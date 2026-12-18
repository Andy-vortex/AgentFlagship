// Company furniture on the grid for the 3D view: rows for 「布置办公室」 and the pieces the scene draws.
// Empty while the world is not ready (an old kernel shows the room as before).
import { useMemo } from 'react';
import { useWorldStore } from '../../world/store.ts';
import type { OfficePlan } from '../logic/officePlan.ts';
import { companyFurniture, gridPieces, type FurnitureRow } from '../logic/companyFurniture.ts';
import type { GridPlacement } from '../logic/furnitureGrid.ts';

export function useCompanyFurniture(placements: readonly GridPlacement[], plan: OfficePlan) {
  const ready = useWorldStore(s => s.status === 'ready');
  const inventory = useWorldStore(s => s.inventory);
  const catalog = useWorldStore(s => s.catalog);
  const rows = useMemo<FurnitureRow[]>(
    () => (ready ? companyFurniture(inventory, catalog, placements, plan) : []),
    [ready, inventory, catalog, placements, plan],
  );
  const pieces = useMemo(() => gridPieces(rows, plan), [rows, plan]);
  return { rows, pieces };
}
