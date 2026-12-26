// A member's position next to the name, on the pages that list members: the badge's mark and the title, with the
// whole title and the one-line duty as the tooltip. A title says nothing about what the member may do; the pages that use it say
// 「职位限制：未生效」 where permissions are the subject. Nothing for a member without a position.
import React from 'react';
import { useMemberOrg } from '../../org/hooks';
import { positionTitle } from '../../org/memberOrg.ts';
import { PositionMark } from './BadgeMark';

export const MemberTitle: React.FC<{ agentId: string | null; className?: string }> = ({ agentId, className = '' }) => {
  const of = useMemberOrg(agentId);
  const title = positionTitle(of);
  if (!of?.position || !title) return null;
  return (
    <span data-testid={`member-title-${agentId}`} title={[title, of.position.duties.summary].filter(Boolean).join('：')} className={`inline-flex items-baseline gap-1 min-w-0 text-ao-caption text-ao-secondary font-normal ${className}`}>
      <span className="self-center flex"><PositionMark position={of.position} size={12} /></span>
      <span className="truncate">{title}</span>
    </span>
  );
};
