// The card of one member: what they are doing and three plain actions.
import { useEffect, useRef } from 'react';
import { X } from 'lucide-react';
import type { OfficeMember } from '../logic/members.ts';
import type { MemberPosition } from '../logic/positions.ts';
import { BadgeMark } from '../../components/org/BadgeMark';
import { nameWithTool, type MemberProfile } from '../logic/profile.ts';
import { mention, openDeskAction, openProcess } from '../actions';
import { MemberGrowthLine } from '../../components/world/MemberGrowthLine';
import { Avatar } from './Avatar';
import { StatusBadge } from './Lists';
import { useEscape } from './useEscape';
import { HabitEditor } from './HabitEditor';

interface MemberCardProps {
  member: OfficeMember;
  profile: MemberProfile;
  /** Title and badge colour; absent when the member has no position (no line is drawn). */
  position?: MemberPosition;
  connected: boolean;
  onClose: () => void;
  /** Opens the profile editor; the button is hidden when nobody provides one. */
  onEditProfile?: (memberId: string, tab?: 'form' | 'growth') => void;
  /** Opens the wardrobe on this member (design 2.4); the button is hidden without it (no ready world). */
  onWardrobe?: (memberId: string) => void;
}

export function MemberCard({ member, profile, position, connected, onClose, onEditProfile, onWardrobe }: MemberCardProps) {
  const ref = useRef<HTMLDivElement>(null);
  const { name, tool } = nameWithTool(profile);

  useEffect(() => {
    ref.current?.focus({ preventScroll: true });
  }, [member.id]);
  useEscape(onClose);

  const action = member.action;
  return (
    <div
      ref={ref}
      className="o3d-card"
      role="dialog"
      aria-label={`${name}的名片`}
      tabIndex={-1}
      data-testid="office3d-card"
    >
      <div className="o3d-card__head">
        <Avatar profile={profile} large />
        <div>
          <div className="o3d-card__title">{name}</div>
          {position && (
            <div className="o3d-card__position" data-testid="office3d-card-position">
              <BadgeMark shape={position.badgeShape} color={position.badgeColor} />{position.title}
            </div>
          )}
          <div className="o3d-card__tool">{tool ?? (member.isSupervisor ? '负责拆分和验收' : '执行成员')}</div>
        </div>
        <button type="button" className="o3d-btn o3d-card__close" aria-label="关闭名片" onClick={onClose}>
          <X size={14} aria-hidden="true" />
        </button>
      </div>
      <MemberGrowthLine agentId={member.id} onOpen={onEditProfile && (() => onEditProfile(member.id, 'growth'))} />
      <div>
        <StatusBadge member={member} className="o3d-chip" />
      </div>
      <p className="o3d-card__doing" style={{ margin: 0 }}>{member.doing}</p>
      {member.detail && <div className="o3d-card__detail" title={member.detail}>{member.detail}</div>}
      <HabitEditor key={member.id} memberId={member.id} />
      <div className="o3d-card__actions">
        {action && (
          <button
            type="button"
            className="o3d-btn o3d-btn--primary"
            data-desk-target={action.type}
            data-testid="office3d-card-action"
            disabled={!connected}
            onClick={() => void openDeskAction(action)}
          >
            去处理
          </button>
        )}
        {member.threadId && (
          <button type="button" className="o3d-btn" disabled={!connected} onClick={() => openProcess(member.threadId!)}>
            看过程
          </button>
        )}
        <button type="button" className="o3d-btn" disabled={!connected} onClick={() => mention(member.mentionName)}>
          找他
        </button>
        {onWardrobe && (
          <button type="button" className="o3d-btn" data-testid="office3d-card-wardrobe" onClick={() => onWardrobe(member.id)}>
            换装
          </button>
        )}
        {onEditProfile && (
          <button type="button" className="o3d-btn" onClick={() => onEditProfile(member.id)}>
            改资料
          </button>
        )}
      </div>
    </div>
  );
}
