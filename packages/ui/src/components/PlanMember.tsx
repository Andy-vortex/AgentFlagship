import React from 'react';
import type { OrgAssignmentRefusal } from '@agent-office/shared';
import { useOfficeStore } from '../store/useOfficeStore';
import { useMemberNames } from '../world/hooks';
import { assignmentRefusalText } from '../org/refusal.ts';
import { useOrgStore } from '../org/store.ts';
import { resolveMemberId } from '../utils/memberRef.ts';
import { MemberTitle } from './org/MemberTitle';
import { MemberNameLabel } from './world/MemberNameLabel';

/**
 * A member named in a plan (the task's agent id or name, e.g. 「codex」), shown by the member's display
 * name like everywhere else (the rail, the roster, the 3D name tags), with the position's title. The title gives
 * way first (cut with …, whole in its tooltip), so a long one never squeezes the task's own title. A name that
 * matches no member is shown as written. `refusal`: the position limit that stopped this task (409
 * ORG_ASSIGNMENT_REFUSED); nothing sends one until the local service enforces positions.
 */
export const PlanMember: React.FC<{ refName: string; prefix?: string; refusal?: OrgAssignmentRefusal }> = ({ refName, prefix = '', refusal }) => {
  const agents = useOfficeStore((s) => s.agents);
  const org = useOrgStore((s) => s.org);
  const nameOf = useMemberNames();
  const id = resolveMemberId(agents, refName);
  const name = id ? nameOf(id) : null;
  const shown = name ? [name.name, name.tool].filter(Boolean).join(' · ') : refName;
  return (
    <span className="text-ao-primary min-w-0 max-w-[40%]" data-testid="plan-member">
      <span className="flex items-baseline min-w-0">
        <span className="shrink-0 max-w-full truncate" title={shown}>{prefix}{name ? <MemberNameLabel name={name} /> : refName}</span>
        {id && <MemberTitle agentId={id} className="ml-1.5" />}
      </span>
      {refusal && <span role="alert" data-testid="plan-member-refusal" className="block text-ao-caption text-red-600 dark:text-red-400">{assignmentRefusalText(refusal, org)}</span>}
    </span>
  );
};
