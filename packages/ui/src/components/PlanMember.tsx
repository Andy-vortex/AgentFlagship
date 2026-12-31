import React from 'react';
import { Ban, Clock, FolderLock, OctagonAlert } from 'lucide-react';
import type { OrgAssignmentRefusal } from '@agent-office/shared';
import { useOfficeStore } from '../store/useOfficeStore';
import { useMemberNames } from '../world/hooks';
import { formatRefusalLimit, type PlanLimitBorder, type PlanLimitCategory } from '../utils/planLimits.ts';
import { resolveMemberId } from '../utils/memberRef.ts';
import { MemberTitle } from './org/MemberTitle';
import { MemberNameLabel } from './world/MemberNameLabel';

export const LIMIT_BORDER_CLASS: Record<PlanLimitBorder, string> = {
  solid: 'border border-solid border-[color:var(--ao-text-secondary)]',
  dashed: 'border border-dashed border-[color:var(--ao-text-secondary)]',
  dotted: 'border border-dotted border-[color:var(--ao-text-secondary)]',
  double: 'border-2 border-double border-[color:var(--ao-text-secondary)]',
};

export const LimitCategoryIcon: React.FC<{ category: PlanLimitCategory; className?: string }> = ({ category, className = 'w-3.5 h-3.5 shrink-0' }) => {
  switch (category) {
    case 'narrow_scope':
      return <FolderLock className={className} aria-hidden="true" />;
    case 'stricter_cap':
      return <Clock className={className} aria-hidden="true" />;
    case 'quota_full':
      return <OctagonAlert className={className} aria-hidden="true" />;
    default:
      return <Ban className={className} aria-hidden="true" />;
  }
};

/**
 * A member named in a plan (the task's agent id or name, e.g. 「codex」), shown by the member's display
 * name like everywhere else (the rail, the roster, the 3D name tags), with the position's title. The title gives
 * way first (cut with …, whole in its tooltip), so a long one never squeezes the task's own title. A name that
 * matches no member is shown as written. `refusal`: the position limit that stopped this task (409
 * ORG_ASSIGNMENT_REFUSED or PlanCardShown.limits.refused). `compactRefusal`: show only the shape+text badge next
 * to the member when the full reason is displayed below the task row.
 */
export const PlanMember: React.FC<{ refName: string; prefix?: string; refusal?: OrgAssignmentRefusal; compactRefusal?: boolean }> = ({
  refName, prefix = '', refusal, compactRefusal = false,
}) => {
  const agents = useOfficeStore((s) => s.agents);
  const nameOf = useMemberNames();
  const id = resolveMemberId(agents, refName);
  const name = id ? nameOf(id) : null;
  const shown = name ? [name.name, name.tool].filter(Boolean).join(' · ') : refName;
  const limit = refusal ? formatRefusalLimit(refusal) : null;
  return (
    <span className="text-ao-primary min-w-0 max-w-[40%]" data-testid="plan-member">
      <span className="flex items-baseline flex-wrap gap-x-1.5 gap-y-0.5 min-w-0">
        <span className="shrink-0 max-w-full truncate" title={shown}>{prefix}{name ? <MemberNameLabel name={name} /> : refName}</span>
        {id && <MemberTitle agentId={id} />}
        {limit && (
          <span
            data-testid="plan-member-refusal"
            data-limit-kind={limit.category}
            aria-label={limit.ariaLabel}
            className={`inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-ao-caption font-medium text-ao-primary bg-ao-subtle ${LIMIT_BORDER_CLASS[limit.borderStyle]}`}
          >
            <LimitCategoryIcon category={limit.category} className="w-3 h-3 shrink-0 text-ao-primary" />
            <span>{limit.categoryLabel}{limit.rule ? ` · ${limit.rule}` : ''}</span>
          </span>
        )}
      </span>
      {limit && !compactRefusal && (
        <span role="alert" className="mt-0.5 block text-ao-caption text-ao-secondary [overflow-wrap:anywhere]">{limit.reason}</span>
      )}
    </span>
  );
};
