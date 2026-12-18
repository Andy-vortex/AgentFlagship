// 「改资料」 on a roster card (名单). Shows only while the member's profile can be edited.
import React from 'react';
import { Pencil } from 'lucide-react';
import { openMemberProfile, useCanEditProfile } from './memberProfileEntry.ts';

export const EditProfileButton: React.FC<{ agentId: string; name: string; className: string }> = ({ agentId, name, className }) => {
  const editable = useCanEditProfile(agentId);
  if (!editable) return null;
  return (
    <button
      type="button"
      data-testid={`directory-edit-profile-${agentId}`}
      aria-label={`修改${name}的资料`}
      onClick={(e) => openMemberProfile(agentId, e.currentTarget)}
      className={className}
    >
      <Pencil className="w-2.5 h-2.5 text-ao-muted" aria-hidden="true" />
      <span>改资料</span>
    </button>
  );
};
