// A wall of badges: reached ones in colour with the day, the others as an outline with what it takes. Used for
// a member's badges (MemberGrowthTab.tsx) and the company's milestones (MilestoneBook.tsx).
import React from 'react';
import { Pin } from 'lucide-react';
import { BadgeMedal } from './BadgeMedal';
import { badgeProgress, type BadgeView } from './memberGrowth.ts';
import { badgeDayText, dayText } from './milestoneRecord.ts';

interface BadgeWallProps {
  badges: readonly BadgeView[];
  now: number;
  label: string;
  /** A member's wall: the badge worn on the card, and choosing another (reached ones become buttons). */
  worn?: string | null;
  onWear?: (badgeId: string) => void;
}

export const BadgeWall: React.FC<BadgeWallProps> = ({ badges, now, label, worn = null, onWear }) => (
  <ul aria-label={label} data-testid="badge-wall" className="grid grid-cols-3 gap-1.5">
    {badges.map((badge) => {
      const { definition: d, reached } = badge;
      const progress = badgeProgress(badge);
      const note = reached ? `${dayText(reached.achievedAt, now)}得到` : progress || '还没得到';
      const shownNote = reached ? `${badgeDayText(reached.achievedAt, now)}得到` : note;
      const pinned = worn === d.id;
      const inside = (
        <>
          <span className="relative">
            <BadgeMedal badge={d} reached={!!reached} />
            {pinned && (
              <span className="absolute -right-1.5 -top-0.5 w-4 h-4 rounded-full bg-ao-surface border border-ao-strong flex items-center justify-center text-ao-accent">
                <Pin className="w-2.5 h-2.5" aria-hidden="true" />
              </span>
            )}
          </span>
          <span className={`mt-1 text-ao-body font-medium ${reached ? 'text-ao-primary' : 'text-ao-secondary'}`}>{d.name}</span>
          <span className="text-ao-caption text-ao-muted leading-snug">{d.description}</span>
          <span className="mt-auto pt-0.5 text-ao-caption text-ao-secondary tabular-nums whitespace-nowrap">{pinned ? '别在名片上' : shownNote}</span>
        </>
      );
      const box = 'w-full h-full min-w-0 px-1 py-2 rounded-lg border flex flex-col items-center text-center';
      return (
        <li key={d.id} data-testid={`badge-${d.id}`} data-reached={!!reached} className="min-w-0">
          {onWear && reached ? (
            <button
              type="button"
              aria-pressed={pinned}
              aria-label={`${d.name}：${d.description}，${note}。${pinned ? '现在别在名片上，再点一下取下' : '别在名片上'}`}
              title={pinned ? '从名片上取下' : '别在名片上'}
              onClick={() => onWear(d.id)}
              className={`${box} cursor-pointer transition-colors duration-ao-fast ${pinned ? 'border-ao-strong bg-ao-active' : 'border-ao-hairline hover:bg-ao-hover'}`}
            >
              {inside}
            </button>
          ) : (
            <div className={`${box} ${reached ? 'border-ao-hairline' : 'border-transparent bg-ao-canvas'}`}>{inside}</div>
          )}
        </li>
      );
    })}
  </ul>
);
