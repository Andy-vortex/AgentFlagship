import React from 'react';
import type { OrgBadge } from '@agent-office/shared';
import { ORG_BADGE_COLOR } from '../../org/badges.ts';
import { BADGE_SHAPES, badgeShape, type BadgeShape } from '../../org/badgeShapes.ts';

interface BadgeMarkProps {
  shape: BadgeShape;
  /** #rrggbb */
  color: string;
  size?: number;
  className?: string;
}

/** The badge of a position: its shape in white on its colour, as people wear it in the 3D office. */
export const BadgeMark: React.FC<BadgeMarkProps> = ({ shape, color, size = 14, className = '' }) => (
  <svg aria-hidden="true" data-shape={shape} width={size} height={size} viewBox="-0.7 -0.7 1.4 1.4" className={`shrink-0 ${className}`} style={{ flex: 'none' }}>
    <rect x={-0.7} y={-0.7} width={1.4} height={1.4} rx={0.28} fill={color} />
    {BADGE_SHAPES[shape].bars.map(({ x, y, w, h, turn }, i) => (
      <rect key={i} x={x - w / 2} y={-y - h / 2} width={w} height={h} fill="#fff" transform={turn ? `rotate(${(-turn * 180) / Math.PI} ${x} ${-y})` : undefined} />
    ))}
  </svg>
);

/** Decorative: the position's name always stands next to it. */
export const PositionMark: React.FC<{ position: { id: string; badge: OrgBadge }; size?: number }> = ({ position, size }) => (
  <BadgeMark shape={badgeShape(position.id)} color={ORG_BADGE_COLOR[position.badge]} size={size} />
);
