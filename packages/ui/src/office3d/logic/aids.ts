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

/** At most this far in front of a sofa or an armchair. */
const IN_FRONT = 0.5;

/**
 * Where a wheelchair stops for somebody who is to be at `spot`. At a desk or a table it takes the place of the chair;
 * at a sofa it stops in front of it, where others step up to sit down (the first point of the way out lies straight
 * ahead there). Everybody in a wheelchair sits, whatever the spot says.
 */
export function wheeledSpot(spot: Spot): Spot {
  const front = spot.way[0];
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
