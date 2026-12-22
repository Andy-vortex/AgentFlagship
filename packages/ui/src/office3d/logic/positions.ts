// What the 3D office reads of the organization (packages/shared/src/org.ts): where people sit, the title
// on the card and in the lists, and the badge colour. THE one place that turns organization data into
// office data. A position moves a desk and shows a title here, nothing else: it says nothing about what
// the member may do, and the name tag keeps its two lines (name, state) with the badge's mark before them.
import type { OrgMemberView } from '@agent-office/shared';
import { seatHint } from '@agent-office/shared/org';
import { ORG_BADGE_COLOR } from '../../org/badges.ts';
import { badgeShape, type BadgeShape } from '../../org/badgeShapes.ts';
import type { SeatInfo } from './officePlan.ts';

export interface MemberPosition {
  /** 「总经理 · 研发部」, or just the position without a department. */
  title: string;
  /** The badge's colour (#rrggbb): on the chest (block U16), over the head, and on the card. */
  badgeColor: string;
  /** Its shape, drawn wherever the colour is: a position is never told by colour alone. */
  badgeShape: BadgeShape;
}

export interface OfficePositions {
  /** For planOffice: only members whose position has a rank; anyone absent sits as 'staff'. */
  seats: ReadonlyMap<string, SeatInfo>;
  /** By agent id; a member without a position is absent, so nothing is drawn for them. */
  positions: ReadonlyMap<string, MemberPosition>;
}

/** No organization data (not loaded, not served, or nobody has a position): everyone sits and looks as before. */
export const NO_POSITIONS: OfficePositions = { seats: new Map(), positions: new Map() };

export function officePositionsOf(members: readonly OrgMemberView[] | null | undefined): OfficePositions {
  const held = (members ?? []).filter((m) => m.positionId !== null);
  if (!held.length) return NO_POSITIONS;
  const seats = new Map<string, SeatInfo>();
  const positions = new Map<string, MemberPosition>();
  for (const m of held) {
    if (m.rank !== null) seats.set(m.agentId, { hint: seatHint(m.rank), rank: m.rank });
    if (m.positionName) {
      positions.set(m.agentId, {
        title: m.departmentName ? `${m.positionName} · ${m.departmentName}` : m.positionName,
        badgeColor: ORG_BADGE_COLOR[m.badge ?? 'gray'],
        badgeShape: badgeShape(m.positionId ?? ''),
      });
    }
  }
  return { seats, positions };
}
