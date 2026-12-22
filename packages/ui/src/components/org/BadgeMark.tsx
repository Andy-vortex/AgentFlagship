import React from 'react';
import type { OrgBadge } from '@agent-office/shared';
import { ORG_BADGE_COLOR } from '../../org/badges.ts';

/** The position's colour; decorative, the position's name always stands next to it. */
export const BadgeDot: React.FC<{ badge: OrgBadge }> = ({ badge }) => (
  <span aria-hidden="true" className="w-2 h-2 rounded-full shrink-0" style={{ backgroundColor: ORG_BADGE_COLOR[badge] }} />
);
