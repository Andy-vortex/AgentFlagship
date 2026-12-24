// A badge as a little medal: a scalloped disc in the colour of what it counts, its picture in the middle and, for
// the ones that count up, the number on a ribbon. Not reached yet: only its outline. Drawn as SVG, no files.
// Decorative: whoever shows it says the name next to it (or in the control's label).
import React from 'react';
import { CalendarHeart, Gem, Heart, House, Package, PaintRoller, ShoppingBag, Sofa, Users, type LucideIcon } from 'lucide-react';
import type { MilestoneDefinition, MilestoneMetric } from '@agent-office/shared';

const LOOK: Record<MilestoneMetric, { icon: LucideIcon; face: string; rim: string; ribbon: string }> = {
  deliveries: { icon: Package, face: '#c47a08', rim: '#f6c453', ribbon: '#8a5304' },
  cleanTier3: { icon: Gem, face: '#7c55d8', rim: '#c3adf7', ribbon: '#54349f' },
  reworkedDelivered: { icon: Heart, face: '#d5524a', rim: '#f8b0a4', ribbon: '#97302b' },
  days: { icon: CalendarHeart, face: '#13857d', rim: '#86d9cf', ribbon: '#0a5a55' },
  purchases: { icon: ShoppingBag, face: '#c8457f', rim: '#f4aacb', ribbon: '#8d2856' },
  placements: { icon: Sofa, face: '#c8457f', rim: '#f4aacb', ribbon: '#8d2856' },
  decor: { icon: PaintRoller, face: '#c8457f', rim: '#f4aacb', ribbon: '#8d2856' },
  level: { icon: House, face: '#2f72cf', rim: '#a3c8fa', ribbon: '#1c4a8d' },
  team: { icon: Users, face: '#2c8a52', rim: '#9adcb3', ribbon: '#195a34' },
};

/** A circle of 12 soft bumps around (32, 30). */
const SCALLOP = (() => {
  const point = (i: number, r: number) => {
    const a = (i / 24) * Math.PI * 2;
    return `${(32 + r * Math.sin(a)).toFixed(2)} ${(30 - r * Math.cos(a)).toFixed(2)}`;
  };
  let d = `M${point(23, 25)}`;
  for (let i = 0; i < 24; i += 2) d += `Q${point(i, 31)} ${point(i + 1, 25)}`;
  return `${d}Z`;
})();

export const BadgeMedal: React.FC<{ badge: Pick<MilestoneDefinition, 'metric' | 'target'>; reached?: boolean; size?: number }> = ({ badge, reached = true, size = 48 }) => {
  const { icon: Icon, face, rim, ribbon } = LOOK[badge.metric];
  const count = badge.target > 1 ? String(badge.target) : null;
  const width = count ? 14 + count.length * 7 : 0;
  return (
    <svg aria-hidden="true" data-badge-reached={reached} width={size} height={size} viewBox="0 0 64 64" className="shrink-0 overflow-visible text-ao-muted">
      <path d={SCALLOP} fill={reached ? rim : 'none'} stroke={reached ? 'none' : 'currentColor'} strokeWidth={1.5} strokeDasharray={reached ? undefined : '3 3'} />
      {reached && <circle cx={32} cy={30} r={20.5} fill={face} />}
      {/* A soft shine, top left. */}
      {reached && <path d="M16.5 27a16 16 0 0 1 11-12.5" fill="none" stroke="#fff" strokeOpacity={0.55} strokeWidth={2.5} strokeLinecap="round" />}
      <Icon x={20} y={count ? 15.5 : 18} width={24} height={24} color={reached ? '#fff' : 'currentColor'} strokeWidth={2} />
      {count && (
        <g>
          <rect x={32 - width / 2} y={42} width={width} height={16} rx={8} fill={reached ? ribbon : 'var(--ao-bg-surface)'} stroke={reached ? '#fff' : 'currentColor'} strokeWidth={reached ? 1.5 : 1.2} />
          <text x={32} y={53.8} textAnchor="middle" fontSize={11} fontWeight={700} fill={reached ? '#fff' : 'currentColor'}>{count}</text>
        </g>
      )}
    </svg>
  );
};
