// The members' own desk equipment (block U12c) in the two executive offices of L6. What the office came with goes away
// where the member has something of their own (scene/Room.tsx). test/office3d/gear.test.ts.
import type { DeskGear } from '../logic/gear.ts';
import type { OfficePlan } from '../logic/officePlan.ts';
import type { RoomDressing } from '../logic/roomDressing.ts';
import type { Vec2 } from '../logic/layout.ts';
import { isTaken, placeMatrix, type OfficeGear } from './instancing.ts';

/**
 * What the members in the executive offices have bought: chair, screens and desk, in the frame of the office's desk.
 * `taken`: where a wheelchair stands instead of a chair (logic/wheelRoom.ts); their own chair is not drawn there either.
 */
export function gearInOffices(plan: OfficePlan, dressing: RoomDressing, offices?: ReadonlyMap<string, number>, gear?: ReadonlyMap<string, DeskGear>, taken: readonly Vec2[] = []): Array<OfficeGear & { office: number; screenId: string }> {
  return [...(offices ?? [])].flatMap(([member, office]) => {
    const at = plan.executive?.offices[office];
    const bought = gear?.get(member);
    const own = bought && at && isTaken(at.seat, taken) ? { ...bought, chair: undefined } : bought;
    if (!at || !(own?.chair || own?.monitor || own?.deskset)) return [];
    const chair = dressing.items.find(it => it.kind === 'chair' && it.office === office);
    const desks = dressing.items.filter(it => it.kind === 'execDesk');
    return [{
      office, gear: own, screenId: `wing:execDesk:${desks.findIndex(it => it.office === office)}`,
      chair: chair ? placeMatrix(chair.x, 0, chair.z, chair.rotationY) : placeMatrix(at.seat.x, 0, at.seat.z, at.seat.rotationY),
      desk: placeMatrix(at.desk.x, 0, at.desk.z + 0.05, at.seat.rotationY),
    }];
  });
}
