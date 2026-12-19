import React from 'react';
import { useOfficeStore } from '../store/useOfficeStore';
import { useMemberNames } from '../world/hooks';
import { resolveMemberId } from '../utils/memberRef.ts';
import { MemberNameLabel } from './world/MemberNameLabel';

/**
 * A member named in a plan (the task's agent id or name, e.g. 「codex」), shown by the member's display
 * name like everywhere else (the rail, the roster, the 3D name tags). A name that matches no member is
 * shown as written.
 */
export const PlanMember: React.FC<{ refName: string; prefix?: string }> = ({ refName, prefix = '' }) => {
  const agents = useOfficeStore((s) => s.agents);
  const nameOf = useMemberNames();
  const id = resolveMemberId(agents, refName);
  return (
    <span className="text-ao-primary shrink-0">
      {prefix}
      {id ? <MemberNameLabel name={nameOf(id)} /> : refName}
    </span>
  );
};
