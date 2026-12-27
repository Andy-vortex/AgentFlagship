import React from 'react';
import type { AgentInfo } from '@agent-office/shared';
import { CliBrandIcon, getCliTheme } from '../utils/cliTheme';
import type { MemberTone } from '../utils/memberState';
import { MemberToneMark } from './MemberToneMark';

const SIZES = { sm: 20, md: 28, lg: 32 } as const;

/**
 * 成员头像：圆形，用各工具自己的品牌色与标志；在做、等你、等同事、出错、停着、部分停着各挂一个形状不同的小标记（MemberToneMark），
 * 标记有名字，读屏读得到；头像本身只是装饰，名字由旁边的文字说。
 */
export const MemberAvatar: React.FC<{
  agent?: Pick<AgentInfo, 'id' | 'name' | 'kind'> | null;
  /** 没有成员信息时（例如历史消息的发送者已不在名单里）用名字推断品牌 */
  fallbackName?: string;
  size?: keyof typeof SIZES;
  tone?: MemberTone;
  /** What the sign is called here, when that is not the usual name of the tone */
  mark?: string | null;
  className?: string;
}> = ({ agent, fallbackName, size = 'md', tone, mark, className = '' }) => {
  const px = SIZES[size];
  const key = agent?.id || agent?.name || fallbackName || '';
  const theme = getCliTheme(key, agent?.kind);
  return (
    <span
      className={`relative inline-flex shrink-0 ${className}`}
      style={{ width: px, height: px }}
    >
      <span
        aria-hidden="true"
        className={`w-full h-full rounded-full flex items-center justify-center overflow-hidden ${tone === 'absent' ? 'opacity-45 grayscale' : ''}`}
        style={{ backgroundColor: theme.tileBg, boxShadow: `inset 0 0 0 1px ${theme.tileBorder}` }}
      >
        <CliBrandIcon agentIdOrName={key} kind={agent?.kind} size={Math.round(px * 0.56)} onTile />
      </span>
      <MemberToneMark tone={tone} name={mark} className="absolute -right-1 -bottom-1" />
    </span>
  );
};
