import React from 'react';
import type { AgentInfo } from '@agent-office/shared';
import { CliBrandIcon, getCliTheme } from '../utils/cliTheme';
import type { MemberTone } from '../utils/teamVoice';
import { HaltMark } from './HaltMark';

const SIZES = { sm: 20, md: 28, lg: 32 } as const;

/** 成员头像：圆形，用各工具自己的品牌色与标志；只有在忙、等你、出错三种状态才挂一个小点；停着的挂两道竖线，只停着一部分的挂一竖一三角。 */
export const MemberAvatar: React.FC<{
  agent?: Pick<AgentInfo, 'id' | 'name' | 'kind'> | null;
  /** 没有成员信息时（例如历史消息的发送者已不在名单里）用名字推断品牌 */
  fallbackName?: string;
  size?: keyof typeof SIZES;
  tone?: MemberTone;
  className?: string;
}> = ({ agent, fallbackName, size = 'md', tone, className = '' }) => {
  const px = SIZES[size];
  const key = agent?.id || agent?.name || fallbackName || '';
  const theme = getCliTheme(key, agent?.kind);
  const dot =
    tone === 'working' ? 'bg-ao-accent-dot ao-breathe' : tone === 'waiting' ? 'bg-amber-500' : tone === 'failed' ? 'bg-red-500' : '';
  return (
    <span
      aria-hidden="true"
      className={`relative inline-flex shrink-0 ${className}`}
      style={{ width: px, height: px }}
    >
      <span
        className={`w-full h-full rounded-full flex items-center justify-center overflow-hidden ${tone === 'absent' ? 'opacity-45 grayscale' : ''}`}
        style={{ backgroundColor: theme.tileBg, boxShadow: `inset 0 0 0 1px ${theme.tileBorder}` }}
      >
        <CliBrandIcon agentIdOrName={key} kind={agent?.kind} size={Math.round(px * 0.56)} onTile />
      </span>
      {(tone === 'paused' || tone === 'partly') && (
        <span className="absolute -right-1 -bottom-1 w-3.5 h-3.5 rounded-full bg-ao-surface text-ao-primary flex items-center justify-center" data-mark={tone}>
          <HaltMark shape={tone === 'paused' ? 'pause' : 'partly'} className="w-2.5 h-2.5" />
        </span>
      )}
      {dot && (
        <span
          className={`absolute -right-0.5 -bottom-0.5 w-2.5 h-2.5 rounded-full ao-dot ${dot}`}
        />
      )}
    </span>
  );
};
