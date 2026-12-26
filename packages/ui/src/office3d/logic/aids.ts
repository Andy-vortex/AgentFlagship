// Aids a member can be drawn with (block SW-C, ruling 17): wheelchairs, canes, a crutch, a hearing aid. Free looks,
// chosen in 「换装」; only a look, nothing that hands out work reads them. This file is the one place the rest of the
// office asks "does this person use an aid, and what does that mean for how they move": hooks/useMemberProfile.ts
// has memberAid(id) / useMemberAid(id), the functions here answer the rest. Pure; test/office3d/aids.test.ts.
import type { MemberAid } from '@agent-office/shared';
import { SEAT_Y, type Spot } from './layout.ts';

export const AID_TEXT: Readonly<Record<MemberAid, { name: string; note: string }>> = {
  'wheelchair-blue': { name: '蓝色轮椅', note: '手推的，靠背软软的' },
  'wheelchair-coral': { name: '珊瑚色轮椅', note: '手推的，颜色很精神' },
  'wheelchair-power': { name: '电动轮椅', note: '右手有操纵杆，带头枕' },
  cane: { name: '手杖', note: '走路时拄着，坐下靠在桌边' },
  'white-cane': { name: '盲杖', note: '走路时在前面轻轻探路' },
  crutch: { name: '肘拐', note: '走路时撑着，坐下靠在桌边' },
  'hearing-aid': { name: '助听器', note: '戴在耳后，小小一枚' },
};

/** Always seated, also on the way: drawn with the wheelchair clips, never standing, never jumping. */
export function isWheeled(aid: MemberAid | null | undefined): boolean {
  return !!aid && aid.startsWith('wheelchair-');
}

/** Held in the left hand on the way and while standing, put aside while sitting. */
export function isHandAid(aid: MemberAid | null | undefined): aid is 'cane' | 'white-cane' | 'crutch' {
  return aid === 'cane' || aid === 'white-cane' || aid === 'crutch';
}

/** Whether somebody with this aid jumps for joy; the others raise their arms or wave instead. */
export function canHop(aid: MemberAid | null | undefined): boolean {
  return !isWheeled(aid) && !isHandAid(aid);
}

/**
 * Whether somebody sits in a wheelchair of their own wherever they are, at their desk too: then no chair is drawn for
 * them there. hooks/useMemberProfile.ts memberAid(id) / useWheeled(ids) say who that is.
 */
export function bringsOwnSeat(aid: MemberAid | null | undefined): boolean {
  return isWheeled(aid);
}

/** At most this far in front of a sofa or an armchair. */
const IN_FRONT = 0.5;
/** Who leans on the coffee bar with their back stands closer to it than a wheelchair's handles allow. */
const OFF_THE_BAR = 0.27;

/** Who drops by stands this far to the right of the chair (logic/idle.ts visitSpot). */
const BESIDE = 0.34;

/**
 * Where a wheelchair stops for somebody who is to be at `spot`. At a desk or a table it takes the place of the chair;
 * at a sofa it stops in front of it, where others step up to sit down (the first point of the way out lies straight
 * ahead there). Behind a colleague's chair it stays in the aisle and stands along it: across there is no room between
 * the rows. Everybody in a wheelchair sits, whatever the spot says. Places of logic/wheelRoom.ts are taken as they are.
 */
export function wheeledSpot(spot: Spot): Spot {
  if (spot.parked) return spot;
  if (spot.wheels) return { ...spot, ...spot.wheels, pose: 'sit' };
  // Come in forwards and stay like that.
  if (spot.aisle) return { ...spot, pose: 'sit', rotationY: Math.PI / 2 };
  const front = spot.way[0];
  if (spot.pose === 'stand' && spot.kind === 'coffee') {
    return { ...spot, pose: 'sit', x: spot.x + OFF_THE_BAR * Math.sin(spot.rotationY), z: spot.z + OFF_THE_BAR * Math.cos(spot.rotationY) };
  }
  if (spot.pose === 'stand' && spot.kind === 'desk') {
    // A visit stands beside the chair and leaves by the aisle; a hand-over is in the aisle already. There is no room to
    // turn round in it: they come in forwards and stop right behind the colleague, the handles between two chairs.
    const visit = front && Math.abs(front.x - spot.x) < 1e-6;
    return { ...spot, pose: 'sit', x: visit ? spot.x - BESIDE : spot.x, z: visit ? front.z : spot.z, rotationY: Math.PI / 2 };
  }
  if (spot.pose === 'sit' && spot.kind !== 'desk' && front) {
    const [dx, dz] = [front.x - spot.x, front.z - spot.z];
    const [sin, cos] = [Math.sin(spot.rotationY), Math.cos(spot.rotationY)];
    const ahead = dx * sin + dz * cos;
    if (ahead > 0.15 && Math.abs(dx * cos - dz * sin) < 0.05) {
      const step = Math.min(ahead, IN_FRONT);
      return { ...spot, x: spot.x + step * sin, z: spot.z + step * cos };
    }
  }
  return spot.pose === 'sit' ? spot : { ...spot, pose: 'sit' };
}

/** Height of somebody in a wheelchair, the same everywhere: the wheels stay on the floor. */
export const WHEELED_Y = SEAT_Y;
