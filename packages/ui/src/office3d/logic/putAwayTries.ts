// Which pieces the 3D view puts away by itself, and how often (hooks/useLayoutUpkeep.ts). Every time a piece is
// pressed off its place it goes to the store room and the user is told, also when the same piece is put out again and
// the next purchase presses it again. Only a refusal is remembered, so it is not tried in a circle.
// Pure; test/office3d/putAwayTries.test.ts.
import type { FurnitureRow } from './companyFurniture.ts';
import { blockedCells, checkPlacement } from './furnitureGrid.ts';
import type { OfficePlan } from './officePlan.ts';

type Room = Pick<OfficePlan, 'level' | 'facilities'>;

export class PutAwayTries {
  private readonly tried = new Set<string>();

  /** Those not tried yet in this room; each counts as tried from now on. */
  begin(room: Room, rows: readonly FurnitureRow[]): FurnitureRow[] {
    const now = rows.filter(r => !this.tried.has(this.key(room, r.ownedId)));
    for (const r of now) this.tried.add(this.key(room, r.ownedId));
    return now;
  }

  /** It is in the store room now. If it is put out again and does not fit again, that is a new case. */
  done(room: Room, ownedId: string): void {
    this.tried.delete(this.key(room, ownedId));
  }

  /** A room with another facility is another room: what was refused before is worth one more try. */
  private key(room: Room, ownedId: string): string {
    return `${room.level}:${room.facilities.map(f => f.id).join('+')}:${ownedId}`;
  }
}

/** Whether a piece that does not fit would still stand where it is without the facilities: then one of them took the place. */
export function pressedByFacility(row: FurnitureRow, plan: OfficePlan): boolean {
  if (!row.placement || plan.facilities.length === 0) return false;
  const without: OfficePlan = { ...plan, facilities: [], obstacles: plan.obstacles.filter(o => o.what !== 'facility') };
  return checkPlacement(without, blockedCells(without), [], { placement: row.placement, footprint: row.footprint }) === null;
}
