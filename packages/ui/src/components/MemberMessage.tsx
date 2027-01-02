import React from 'react';
import { useOfficeStore } from '../store/useOfficeStore';
import { fullTime, humanTime } from '../utils/teamVoice';
import { MemberAvatar } from './MemberAvatar';
import { MemberNameLabel } from './world/MemberNameLabel';
import { useMemberName } from '../world/hooks';

/**
 * 一位成员说的一段话：左边头像，上面名字和时间，下面是内容。
 * 回答、方案、结果都用这一种样子，读起来像群聊。
 */
export const MemberMessage: React.FC<{
  senderId?: string;
  name: string;
  timestamp: number;
  /** 名字后面的一小句状态，例如「还在写」 */
  status?: React.ReactNode;
  actions?: React.ReactNode;
  testId?: string;
  pendingPlan?: boolean;
  /** Handlers for the whole message (oneClick.ts). */
  mouse?: Pick<React.DOMAttributes<HTMLDivElement>, 'onMouseDownCapture' | 'onClickCapture'>;
  children?: React.ReactNode;
}> = React.memo(({ senderId, name, timestamp, status, actions, testId, pendingPlan, mouse, children }) => {
  const agent = useOfficeStore((s) => s.agents.find((a) => a.id === senderId || a.name === senderId || a.displayName === name));
  // Ruling 28: the sender's current name, looked up by id, so older messages follow a rename too. A sender
  // that is not (or no longer) a member, or a member without a world name, keeps the name it was stored with.
  const current = useMemberName(agent?.id ?? '');
  const shown = agent && current.tool ? current : { name, tool: null };
  return (
    <div data-testid={testId} data-pending-plan={pendingPlan || undefined} {...mouse} className="flex gap-3">
      <MemberAvatar agent={agent} fallbackName={senderId || name} size="md" className="mt-0.5" />
      <div className="flex-1 min-w-0">
        <div className="min-h-7 flex flex-wrap items-center gap-x-2">
          <span className="text-ao-body font-medium text-ao-primary" data-testid="member-message-sender">
            <MemberNameLabel name={shown} />
          </span>
          {status}
          <time dateTime={new Date(timestamp).toISOString()} title={fullTime(timestamp)} className="text-ao-caption text-ao-secondary">
            {humanTime(timestamp)}
          </time>
          {actions && <span className="ml-auto flex items-center gap-1">{actions}</span>}
        </div>
        {children}
      </div>
    </div>
  );
});

/** 消息右上角的小按钮 */
export const messageAction =
  'h-6 px-2 rounded-md flex items-center gap-1 text-ao-caption text-ao-secondary hover:text-ao-primary ao-btn-quiet cursor-pointer whitespace-nowrap';
