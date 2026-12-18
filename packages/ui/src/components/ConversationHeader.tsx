import React from 'react';
import { motion } from 'framer-motion';
import { Box, Columns2, Network, PanelRightClose, PanelRightOpen, PictureInPicture2, Users } from 'lucide-react';
import { type ViewMode, useOfficeStore } from '../store/useOfficeStore';
import { MOTION_BASE } from '../utils/motion';
import { formatWorkspaceSegments } from '../utils/format';
import { isLiveThread } from '../utils/teamVoice';
import { MemberAvatar } from './MemberAvatar';
import { useTeam } from './useTeam';

const VIEWS: ReadonlyArray<{ key: ViewMode; label: string; hint: string; Icon: React.ComponentType<{ className?: string }> }> = [
  { key: '2d', label: '流程', hint: '谁在做哪件事，画成一张图', Icon: Network },
  { key: '3d', label: '办公室', hint: '大家坐在办公室里的样子', Icon: Box },
  { key: 'list', label: '名单', hint: '每个人在做什么，列成一张表', Icon: Users },
  { key: 'split', label: '分屏', hint: '流程和办公室上下一起看', Icon: Columns2 },
];

/** 对话标题：这段对话叫什么、有谁、什么时候开始；右边是换个角度看和看过程。 */
export const ConversationHeader: React.FC = () => {
  const session = useOfficeStore((s) => s.activeSession);
  const viewMode = useOfficeStore((s) => s.viewMode);
  const stageOpen = useOfficeStore((s) => s.stageFloatOpen);
  const stageMode = useOfficeStore((s) => s.stageDisplayMode);
  const inspectorOpen = useOfficeStore((s) => s.inspectorOpen);
  const toggleStageFloat = useOfficeStore((s) => s.toggleStageFloat);
  const toggleInspector = useOfficeStore((s) => s.toggleInspector);
  const { members, latestThreads } = useTeam();
  const present = members.filter((m) => m.presence.tone !== 'absent');
  const busy = latestThreads.some(isLiveThread);
  const segments = formatWorkspaceSegments(session?.workspacePath || '');
  const project = segments[segments.length - 1];

  return (
    <div className="h-12 shrink-0 px-4 sm:px-6 flex items-center gap-4 border-b border-ao-hairline">
      <div className="min-w-0 flex-1 flex items-center gap-3">
        {present.length > 0 && (
          <span className="hidden sm:flex items-center -space-x-1.5 shrink-0" style={{ ['--ao-dot-ring' as string]: 'var(--ao-bg-canvas)' }}>
            {present.slice(0, 4).map((m) => (
              <MemberAvatar key={m.agent.id} agent={m.agent} size="sm" className="ring-2 ring-[color:var(--ao-bg-canvas)] rounded-full" />
            ))}
          </span>
        )}
        <div className="min-w-0">
          <h1 className="text-ao-title font-semibold text-ao-primary truncate">{session?.title || '新对话'}</h1>
          <p className="text-ao-caption text-ao-muted truncate">
            {present.length > 0 ? `你和 ${present.length} 位成员` : '还没有成员'}
            {project && <span title={session?.workspacePath}> · {project}</span>}
          </p>
        </div>
      </div>

      <div role="tablist" aria-label="换个角度看这段对话" className="h-8 p-0.5 rounded-lg flex items-center shrink-0">
        {VIEWS.map((v) => {
          const active = stageOpen && viewMode === v.key;
          const floating = active && stageMode === 'floating';
          const title = !stageOpen || !active ? `${v.label}：${v.hint}` : floating ? `再点一下关掉「${v.label}」` : `再点一下把「${v.label}」变成可拖动的小窗`;
          return (
            <button
              key={v.key}
              type="button"
              role="tab"
              data-testid={`view-tab-${v.key}`}
              aria-selected={active}
              aria-label={v.label}
              title={title}
              onClick={() => toggleStageFloat(v.key)}
              className={`relative h-7 px-2 rounded-md flex items-center gap-1 text-ao-body transition-colors duration-ao-fast cursor-pointer whitespace-nowrap ${
                active ? 'text-ao-primary' : 'text-ao-muted hover:text-ao-primary'
              }`}
            >
              {active && <motion.span layoutId="view-mode-pill" transition={MOTION_BASE} className="absolute inset-0 rounded-md bg-ao-active -z-10" />}
              <v.Icon className="w-3.5 h-3.5 shrink-0" />
              <span className="hidden lg:inline">{v.label}</span>
              {floating && <PictureInPicture2 className="w-3 h-3 text-ao-accent" aria-hidden="true" />}
            </button>
          );
        })}
      </div>

      <span className="w-px h-4 bg-ao-hairline shrink-0" aria-hidden="true" />

      <button
        type="button"
        data-testid="topbar-inspector-toggle"
        aria-label="展开或折叠右侧工作栏（实时终端与代码工作树）"
        aria-expanded={inspectorOpen}
        onClick={toggleInspector}
        title={inspectorOpen ? '收起过程 (⌘J)' : '看过程：终端输出和改动的代码 (⌘J)'}
        className={`h-8 px-2 rounded-lg flex items-center gap-1 text-ao-body cursor-pointer shrink-0 ao-btn-quiet ${
          inspectorOpen ? 'bg-ao-active text-ao-primary' : 'text-ao-muted hover:text-ao-primary'
        }`}
      >
        {inspectorOpen ? <PanelRightClose className="w-4 h-4" aria-hidden="true" /> : <PanelRightOpen className="w-4 h-4" aria-hidden="true" />}
        <span className="hidden md:inline">过程</span>
        {busy && <span className="w-1.5 h-1.5 rounded-full bg-ao-accent-dot ao-breathe" aria-hidden="true" />}
      </button>
    </div>
  );
};
