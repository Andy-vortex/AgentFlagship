import React, { useMemo } from 'react';
import { AnimatePresence, motion } from 'framer-motion';
import {
  AlertTriangle,
  Command,
  History,
  Monitor,
  Moon,
  MoreHorizontal,
  Network,
  PanelLeftClose,
  PanelLeftOpen,
  Pencil,
  Plus,
  Puzzle,
  RefreshCw,
  Settings,
  SquareTerminal,
  Sun,
  Trash2,
} from 'lucide-react';
import { type ThemeMode, useOfficeStore } from '../store/useOfficeStore';
import { useWorktreeLeftovers } from '../store/worktreeLeftovers';
import { worktreeLeftoversReminder } from './WorktreeLeftoversPanel';
import { fullTime, humanTime, quotedSegments } from '../utils/teamVoice';
import { keyLabel } from '../utils/shortcutLabel.ts';
import { MOTION_FAST } from '../utils/motion';
import { MemberAvatar } from './MemberAvatar';
import { SupervisorPicker } from './SupervisorPicker';
import { TeamUsage } from './TeamUsage';
import { useTeam, type TeamMember } from './useTeam';
import { usePopover } from './usePopover';
import { SessionTitleEditor, renameButtonId } from './ConversationHeader';
import { useProfileEntry } from './world/memberProfileEntry.ts';
import { MemberNameLabel } from './world/MemberNameLabel';
import { useMemberName, useMemberNames } from '../world/hooks';
import { memberNameText } from '../world/model.ts';

const NEXT_THEME: Record<ThemeMode, ThemeMode> = { system: 'light', light: 'dark', dark: 'system' };
const THEME_ICON = { system: Monitor, light: Sun, dark: Moon } as const;

const iconBtn =
  'h-8 w-8 rounded-lg flex items-center justify-center text-ao-muted hover:text-ao-primary ao-btn-quiet cursor-pointer shrink-0';

/** 更多：不常用的入口收在这里，侧栏只留常用的两个。 */
const MoreMenu: React.FC<{ placement: 'above' | 'right' }> = ({ placement }) => {
  const openSettings = useOfficeStore((s) => s.openSettings);
  const toggleCommandPalette = useOfficeStore((s) => s.toggleCommandPalette);
  const scanAgents = useOfficeStore((s) => s.scanAgents);
  const scanning = useOfficeStore((s) => s.scanningAgents);
  const { open, setOpen, triggerRef, panelRef, style } = usePopover({ width: 232, placement, gap: 6 });
  const item =
    'w-full h-8 px-2 rounded-md flex items-center gap-2 text-left text-ao-body text-ao-primary hover:bg-ao-hover transition-colors duration-ao-fast cursor-pointer disabled:opacity-50';
  const run = (fn: () => void) => () => {
    setOpen(false);
    fn();
  };
  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        data-testid="rail-more-button"
        aria-label="更多"
        aria-haspopup="menu"
        aria-expanded={open}
        title="更多"
        onClick={() => setOpen((v) => !v)}
        className={`${iconBtn} ${open ? 'bg-ao-active text-ao-primary' : ''}`}
      >
        <MoreHorizontal className="w-4 h-4" aria-hidden="true" />
      </button>
      <AnimatePresence>
        {open && (
          <motion.div
            ref={panelRef}
            style={style}
            role="menu"
            aria-label="更多"
            initial={{ opacity: 0, y: 4 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0, y: 4 }}
            transition={MOTION_FAST}
            className="z-50 rounded-xl bg-ao-surface border border-ao-hairline shadow-ao-modal p-1"
          >
            <button type="button" role="menuitem" data-testid="rail-cmd-palette-button" aria-label={`打开全局快捷指令面板 (${keyLabel('Mod+K')})`} onClick={run(toggleCommandPalette)} className={item}>
              <Command className="w-3.5 h-3.5 text-ao-muted" aria-hidden="true" />
              <span className="flex-1">快捷命令</span>
              <span className="text-ao-caption text-ao-muted font-mono-tabular">{keyLabel('Mod+K')}</span>
            </button>
            <button type="button" role="menuitem" data-testid="rail-skills-button" aria-label="打开 Skill 技能库管理" onClick={run(() => openSettings('skills'))} className={item}>
              <Puzzle className="w-3.5 h-3.5 text-ao-muted" aria-hidden="true" />
              <span className="flex-1">技能</span>
            </button>
            <button type="button" role="menuitem" data-testid="rail-relays-button" aria-label="打开本地中转网关配置" onClick={run(() => openSettings('relays'))} className={item}>
              <Network className="w-3.5 h-3.5 text-ao-muted" aria-hidden="true" />
              <span className="flex-1">本机中转</span>
            </button>
            <div className="my-1 h-px bg-ao-hairline" />
            <button type="button" role="menuitem" aria-label="重新扫描本地编程工具" disabled={scanning} onClick={run(() => void scanAgents())} className={item}>
              <RefreshCw className={`w-3.5 h-3.5 text-ao-muted ${scanning ? 'animate-spin' : ''}`} aria-hidden="true" />
              <span className="flex-1">{scanning ? '正在找…' : '重新找一遍本机工具'}</span>
            </button>
          </motion.div>
        )}
      </AnimatePresence>
    </>
  );
};

const ThemeButton: React.FC = () => {
  const themeMode = useOfficeStore((s) => s.themeMode);
  const resolved = useOfficeStore((s) => s.resolvedTheme);
  const setThemeMode = useOfficeStore((s) => s.setThemeMode);
  const Icon = THEME_ICON[themeMode];
  const now = themeMode === 'system' ? `跟随系统，现在是${resolved === 'dark' ? '深色' : '浅色'}` : themeMode === 'light' ? '浅色' : '深色';
  return (
    <button
      type="button"
      data-testid="rail-theme-button"
      aria-label="切换外观主题亮度"
      title={`外观：${now}`}
      onClick={() => setThemeMode(NEXT_THEME[themeMode])}
      className={iconBtn}
    >
      <Icon className="w-4 h-4" aria-hidden="true" />
    </button>
  );
};

const MemberRow: React.FC<{ member: TeamMember }> = ({ member }) => {
  const requestInsertMention = useOfficeStore((s) => s.requestInsertMention);
  const selectThread = useOfficeStore((s) => s.selectThread);
  const { agent, isLeader, presence } = member;
  const absent = presence.tone === 'absent';
  const canWatch = presence.threadId && presence.tone !== 'idle';
  const detailId = `rail-member-detail-${agent.id}`;
  const profileEntry = useProfileEntry(agent.id);
  const name = useMemberName(agent.id);
  return (
    <li className="group relative">
      <button
        type="button"
        data-testid={`rail-cli-slot-${agent.id}`}
        aria-label={`点击插入 @${agent.name}`}
        aria-describedby={detailId}
        title={`${memberNameText(name)} · ${presence.roleFull}\n${presence.sentence}\n点一下，在输入框里 @${agent.name}${profileEntry.hint}`}
        onClick={() => requestInsertMention(agent.name)}
        {...profileEntry.props}
        className="w-full px-2 py-2 rounded-lg flex items-start gap-3 text-left hover:bg-ao-hover transition-colors duration-ao-fast cursor-pointer"
      >
        <MemberAvatar agent={agent} size="lg" tone={presence.tone} mark={presence.mark} />
        <span className={`flex-1 min-w-0 ${isLeader ? 'pr-10' : canWatch ? 'pr-6' : ''}`}>
          {/* 名字和分工占一行；分工放不下时整段换到被裁掉的第二行，不会在词中间截断 */}
          <span className="h-5 flex flex-wrap items-baseline content-start gap-x-2 overflow-hidden">
            <span className={`text-ao-body font-medium leading-5 max-w-full truncate ${absent ? 'text-ao-muted' : 'text-ao-primary'}`} data-testid={`rail-member-name-${agent.id}`}><MemberNameLabel name={name} /></span>
            <span className="text-ao-caption leading-5 text-ao-muted whitespace-nowrap">{presence.role}</span>
          </span>
          <span
            aria-hidden="true"
            className={`mt-0.5 text-ao-caption leading-snug line-clamp-2 break-words ${
              presence.tone === 'failed' ? 'text-red-600 dark:text-red-400' : absent ? 'text-ao-muted' : 'text-ao-secondary'
            }`}
          >
            {/* 「任务名」 moves to the next line as a whole instead of breaking inside the name. */}
            {quotedSegments(presence.brief).map((part, i) =>
              part.quoted ? <span key={i} className="whitespace-nowrap">{part.text}</span> : <React.Fragment key={i}>{part.text}</React.Fragment>,
            )}
          </span>
          <span id={detailId} className="sr-only">
            {presence.roleFull}。{presence.sentence}
          </span>
        </span>
      </button>
      <span className={`absolute right-2 flex items-center ${isLeader ? 'top-2' : 'top-1/2 -translate-y-1/2'}`}>
        {isLeader ? (
          <SupervisorPicker />
        ) : (
          canWatch && (
            <button
              type="button"
              aria-label={`看 ${name.name} 的过程`}
              title="看过程"
              onClick={() => selectThread(presence.threadId!, true, true, 'terminal')}
              className="h-6 w-6 rounded-md flex items-center justify-center text-ao-muted hover:text-ao-primary ao-btn-quiet cursor-pointer opacity-0 group-hover:opacity-100 focus-visible:opacity-100 transition-opacity duration-ao-fast"
            >
              <SquareTerminal className="w-3.5 h-3.5" aria-hidden="true" />
            </button>
          )
        )}
      </span>
    </li>
  );
};

/**
 * 左侧栏：先是你的团队（每个人一句话说自己在干什么），再是对话列表；
 * 不常用的入口收进「更多」。收起时只剩头像和几个图标。
 */
export const LeftRail: React.FC = () => {
  const activeSession = useOfficeStore((s) => s.activeSession);
  const sessions = useOfficeStore((s) => s.sessions);
  const memories = useOfficeStore((s) => s.memories);
  const historyDrawerOpen = useOfficeStore((s) => s.historyDrawerOpen);
  const expanded = useOfficeStore((s) => s.leftRailExpanded);
  const setHistoryDrawerOpen = useOfficeStore((s) => s.setHistoryDrawerOpen);
  const toggleLeftRail = useOfficeStore((s) => s.toggleLeftRail);
  const openSettings = useOfficeStore((s) => s.openSettings);
  const requestInsertMention = useOfficeStore((s) => s.requestInsertMention);
  const createSession = useOfficeStore((s) => s.createSession);
  const switchSession = useOfficeStore((s) => s.switchSession);
  const deleteSession = useOfficeStore((s) => s.deleteSession);
  const renaming = useOfficeStore((s) => s.renaming);
  const startRename = useOfficeStore((s) => s.startRename);
  const team = useTeam();
  const nameOf = useMemberNames();
  const worktreeLeftovers = useWorktreeLeftovers((s) => s.data);
  const leftoversReminder = useMemo(
    () => worktreeLeftoversReminder(worktreeLeftovers, { surface: 'rail' }),
    [worktreeLeftovers],
  );

  const recent = useMemo(
    () =>
      sessions
        .filter((s) => s.workspacePath === activeSession?.workspacePath)
        .sort((a, b) => b.updatedAt - a.updatedAt)
        .slice(0, 8),
    [sessions, activeSession?.workspacePath],
  );

  const expandToggle = (
    <button
      type="button"
      data-testid="rail-expand-toggle"
      aria-label="折叠或展开左侧栏"
      aria-expanded={expanded}
      onClick={toggleLeftRail}
      title={`${expanded ? '收起侧栏' : '展开侧栏'} (${keyLabel('Mod+B')})`}
      className={iconBtn}
    >
      {expanded ? <PanelLeftClose className="w-4 h-4" aria-hidden="true" /> : <PanelLeftOpen className="w-4 h-4" aria-hidden="true" />}
    </button>
  );

  const historyButton = (label: boolean) => (
    <button
      type="button"
      data-testid="rail-history-button"
      aria-label="展开或收起历史会话与项目记忆"
      aria-expanded={historyDrawerOpen}
      title="全部对话和项目记忆"
      onClick={() => setHistoryDrawerOpen(!historyDrawerOpen)}
      className={
        label
          ? 'w-full h-8 px-2 rounded-lg flex items-center gap-2 text-ao-body text-ao-muted hover:text-ao-primary ao-btn-quiet cursor-pointer'
          : `${iconBtn} ${historyDrawerOpen ? 'bg-ao-active text-ao-primary' : ''}`
      }
    >
      <History className="w-4 h-4 shrink-0" aria-hidden="true" />
      {label && (
        <span className="flex-1 text-left truncate">
          全部对话{memories.length > 0 && <span className="text-ao-caption"> · 记住了 {memories.length} 条</span>}
        </span>
      )}
    </button>
  );

  const settingsButton = (label: boolean) => (
    <button
      type="button"
      data-testid="rail-settings-button"
      aria-label="打开系统设置"
      title={`设置 (${keyLabel('Mod+,')})`}
      onClick={() => openSettings('cli')}
      className={
        label
          ? 'h-8 px-2 rounded-lg flex items-center gap-2 text-ao-body text-ao-secondary hover:text-ao-primary ao-btn-quiet cursor-pointer shrink-0 whitespace-nowrap'
          : iconBtn
      }
    >
      <Settings className="w-4 h-4" aria-hidden="true" />
      {label && <span>设置</span>}
    </button>
  );

  const leftoversReminderButton = (label: boolean) => {
    if (!leftoversReminder) return null;
    if (label) {
      return (
        <button
          type="button"
          data-testid="rail-leftovers-reminder"
          data-icon="AlertTriangle"
          aria-label={leftoversReminder.fullLabel}
          title={leftoversReminder.fullLabel}
          onClick={() => openSettings('update')}
          className="h-8 px-2 rounded-lg ao-btn flex items-center gap-1.5 text-ao-caption font-medium text-ao-primary shrink-0 whitespace-nowrap max-w-[104px] cursor-pointer"
        >
          <AlertTriangle className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
          <span className="truncate">{leftoversReminder.label}</span>
        </button>
      );
    }
    return (
      <button
        type="button"
        data-testid="rail-leftovers-reminder"
        data-icon="AlertTriangle"
        aria-label={leftoversReminder.fullLabel}
        title={leftoversReminder.fullLabel}
        onClick={() => openSettings('update')}
        className={
          leftoversReminder.compactCount
            ? 'min-w-8 max-w-[44px] h-8 px-1.5 rounded-lg ao-btn flex items-center justify-center gap-0.5 text-ao-primary shrink-0 whitespace-nowrap cursor-pointer'
            : 'w-8 h-8 rounded-lg ao-btn flex items-center justify-center text-ao-primary shrink-0 cursor-pointer'
        }
      >
        <AlertTriangle className={leftoversReminder.compactCount ? 'w-3.5 h-3.5 shrink-0' : 'w-4 h-4 shrink-0'} aria-hidden="true" />
        {leftoversReminder.compactCount && (
          <span className="text-ao-caption leading-none font-mono-tabular font-semibold">{leftoversReminder.compactCount}</span>
        )}
      </button>
    );
  };

  return (
    <aside
      data-testid="left-space-rail"
      data-expanded={expanded ? 'true' : 'false'}
      aria-label="团队与对话"
      style={{ ['--ao-dot-ring' as string]: 'var(--ao-bg-rail)' }}
      className={`shrink-0 bg-ao-rail border-r border-ao-hairline flex flex-col select-none transition-[width] duration-ao-base ease-ao ${
        expanded
          ? 'w-[260px] max-w-[82vw] overflow-hidden relative z-30 max-md:absolute max-md:inset-y-0 max-md:left-0 max-md:z-40 max-md:shadow-ao-drawer'
          : 'w-[52px] items-center overflow-hidden relative z-30'
      }`}
    >
      {expanded ? (
        <>
          <div className="flex-1 min-h-0 overflow-y-auto px-2 pt-2">
            {/* 你的团队 */}
            <section aria-labelledby="rail-team-heading">
              <div className="h-8 pl-2 flex items-center gap-1">
                <h2 id="rail-team-heading" className="flex-1 text-ao-caption font-medium text-ao-muted">
                  你的团队
                </h2>
                <TeamUsage />
                {expandToggle}
              </div>
              <ul data-testid="rail-cli-slots" className="space-y-0.5">
                {team.members.map((m) => (
                  <MemberRow key={m.agent.id} member={m} />
                ))}
              </ul>
              {team.members.length === 0 && (
                <p className="px-2 py-2 text-ao-caption text-ao-muted">还没有成员</p>
              )}
              <button
                  type="button"
                  onClick={() => openSettings('cli')}
                  className="mt-1 w-full h-8 px-2 rounded-lg flex items-center gap-2 text-ao-caption text-ao-muted hover:text-ao-primary ao-btn-quiet cursor-pointer"
                >
                  <Plus className="w-3.5 h-3.5" aria-hidden="true" />
                  <span>{team.notInstalled > 0 ? `添加成员 · 还有 ${team.notInstalled} 个工具没装` : '添加成员'}</span>
                </button>
            </section>

            {/* 对话 */}
            <section aria-labelledby="rail-chat-heading" className="mt-4 pt-3 border-t border-ao-hairline">
              <div className="h-8 pl-2 flex items-center">
                <h2 id="rail-chat-heading" className="flex-1 text-ao-caption font-medium text-ao-muted">
                  对话
                </h2>
                <button
                  type="button"
                  aria-label="新建对话"
                  title={`新建对话 (${keyLabel('Mod+Shift+N')})`}
                  onClick={() => void createSession()}
                  className={iconBtn}
                >
                  <Plus className="w-4 h-4" aria-hidden="true" />
                </button>
              </div>
              <ul className="space-y-0.5">
                {recent.map((s) => {
                  const active = s.id === activeSession?.id;
                  const busy = s.planStatus === 'EXECUTING' || s.planStatus === 'PLANNING';
                  const canDelete = sessions.length > 1;
                  if (renaming?.surface === 'rail' && renaming.sessionId === s.id) {
                    return (
                      <li key={s.id} data-session-id={s.id} className="px-1 py-0.5">
                        <SessionTitleEditor session={s} surface="rail" inputClassName="h-7 px-1 text-ao-body" hintClassName="px-1 mt-0.5" />
                      </li>
                    );
                  }
                  return (
                    <li key={s.id} data-session-id={s.id} className="group relative">
                      <button
                        type="button"
                        aria-current={active ? 'true' : undefined}
                        aria-keyshortcuts="F2"
                        onClick={() => void switchSession(s.id)}
                        onKeyDown={(e) => {
                          if (e.key !== 'F2') return;
                          e.preventDefault();
                          startRename(s.id, 'rail');
                        }}
                        onContextMenu={(e) => {
                          e.preventDefault();
                          startRename(s.id, 'rail');
                        }}
                        title={`${s.title || '未命名对话'}\n右键或按 F2 改标题`}
                        className={`w-full h-8 pl-2 pr-2 ${canDelete ? 'group-hover:pr-14' : 'group-hover:pr-8'} rounded-lg flex items-center gap-2 text-left text-ao-body transition-colors duration-ao-fast cursor-pointer ${
                          active ? 'bg-ao-active text-ao-primary' : 'text-ao-secondary hover:bg-ao-hover hover:text-ao-primary'
                        }`}
                      >
                        <span className="flex-1 min-w-0 truncate">{s.title || '未命名对话'}</span>
                        {busy && <span className="w-1.5 h-1.5 rounded-full bg-ao-accent-dot ao-breathe shrink-0" aria-label="正在进行" />}
                        <span title={fullTime(s.updatedAt)} className="text-ao-caption text-ao-muted shrink-0 group-hover:hidden">
                          {humanTime(s.updatedAt)}
                        </span>
                      </button>
                      <button
                        type="button"
                        id={renameButtonId('rail', s.id)}
                        data-testid="session-rename-rail"
                        aria-label={`重命名对话「${s.title || '未命名对话'}」`}
                        title="改标题 (F2)"
                        onClick={(e) => {
                          e.stopPropagation();
                          startRename(s.id, 'rail');
                        }}
                        className={`absolute ${canDelete ? 'right-7' : 'right-1'} top-1 h-6 w-6 rounded-md flex items-center justify-center text-ao-muted hover:text-ao-primary ao-btn-quiet cursor-pointer opacity-0 group-hover:opacity-100 focus-visible:opacity-100 transition-opacity duration-ao-fast`}
                      >
                        <Pencil className="w-3.5 h-3.5" aria-hidden="true" />
                      </button>
                      {canDelete && (
                        <button
                          type="button"
                          aria-label={`删除会话 ${s.title}`}
                          title="删除这段对话"
                          onClick={(e) => {
                            e.stopPropagation();
                            void deleteSession(s.id);
                          }}
                          className="absolute right-1 top-1 h-6 w-6 rounded-md flex items-center justify-center text-ao-muted hover:text-red-600 dark:hover:text-red-400 ao-btn-quiet cursor-pointer opacity-0 group-hover:opacity-100 focus-visible:opacity-100 transition-opacity duration-ao-fast"
                        >
                          <Trash2 className="w-3.5 h-3.5" aria-hidden="true" />
                        </button>
                      )}
                    </li>
                  );
                })}
              </ul>
              <div className="mt-1">{historyButton(true)}</div>
            </section>
          </div>

          <div className="shrink-0 h-12 px-2 border-t border-ao-hairline flex items-center gap-1">
            {settingsButton(true)}
            {leftoversReminderButton(true)}
            <span className="flex-1 min-w-0" />
            <ThemeButton />
            <MoreMenu placement="above" />
          </div>
        </>
      ) : (
        <>
          <div className="pt-2 flex flex-col items-center gap-1">
            {expandToggle}
            <button type="button" aria-label="新建对话" title={`新建对话 (${keyLabel('Mod+Shift+N')})`} onClick={() => void createSession()} className={iconBtn}>
              <Plus className="w-4 h-4" aria-hidden="true" />
            </button>
            {historyButton(false)}
          </div>
          <div className="mt-3 pt-3 border-t border-ao-hairline">
            <TeamUsage compact />
          </div>
          {/* Wider than the avatars by the 4 px that the sign of the state stands out: what scrolls cuts off the rest. */}
          <ul data-testid="rail-cli-slots" className="mt-2 w-10 pb-1 flex-1 min-h-0 overflow-y-auto no-scrollbar flex flex-col items-center gap-2">
            {team.members.map(({ agent, presence }) => (
              <li key={agent.id}>
                <button
                  type="button"
                  data-testid={`rail-cli-slot-${agent.id}`}
                  aria-label={`点击插入 @${agent.name}`}
                  aria-describedby={`rail-member-detail-${agent.id}`}
                  title={`${memberNameText(nameOf(agent.id))} · ${presence.roleFull}\n${presence.sentence}`}
                  onClick={() => requestInsertMention(agent.name)}
                  className="relative rounded-full cursor-pointer block"
                >
                  <MemberAvatar agent={agent} size="lg" tone={presence.tone} mark={presence.mark} />
                  <span id={`rail-member-detail-${agent.id}`} className="sr-only">
                    {presence.roleFull}。{presence.sentence}
                  </span>
                </button>
              </li>
            ))}
            <li>
              <button type="button" aria-label="添加成员" title="添加成员" onClick={() => openSettings('cli')} className={`${iconBtn} rounded-full`}>
                <Plus className="w-4 h-4" aria-hidden="true" />
              </button>
            </li>
          </ul>
          <div className="py-2 flex flex-col items-center gap-1 border-t border-ao-hairline w-full">
            {leftoversReminderButton(false)}
            {settingsButton(false)}
            <ThemeButton />
            <MoreMenu placement="right" />
          </div>
        </>
      )}
    </aside>
  );
};
