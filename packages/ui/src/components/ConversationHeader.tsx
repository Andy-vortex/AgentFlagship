import React, { useCallback, useEffect, useId, useRef, useState } from 'react';
import { motion } from 'framer-motion';
import { Box, Columns2, Network, PanelRightClose, PanelRightOpen, Pencil, PictureInPicture2, Users } from 'lucide-react';
import type { SessionSummary } from '@agent-office/shared';
import { type ViewMode, useOfficeStore } from '../store/useOfficeStore';
import { checkSessionTitle, type RenameSurface } from '../store/sessionRename';
import { MOTION_BASE } from '../utils/motion';
import { formatWorkspaceSegments } from '../utils/format';
import { headerAvatarSlice, headerLayout } from '../utils/headerLayout';
import { stateOf } from '../utils/shownStatus';
import { isLiveThread } from '../utils/memberState';
import { composing } from './heldKeys.ts';
import { MemberAvatar } from './MemberAvatar';
import { ScheduleEntry } from './schedule/ScheduleEntry';
import { useTeam } from './useTeam';
import { VIEW_HINTS, VIEW_NAMES, VIEW_ORDER, showInspectorLiveDot } from './uiNames.ts';
import { shortcutLabel } from '../utils/shortcutLabel.ts';
import { isMacPlatform } from '../utils/desktop';

const VIEW_ICONS: Record<ViewMode, React.ComponentType<{ className?: string }>> = { '2d': Network, '3d': Box, list: Users, split: Columns2 };
/** The view buttons; their names are the app's names for the views (uiNames.ts). */
const VIEWS = VIEW_ORDER.map((key) => ({ key, label: VIEW_NAMES[key], hint: VIEW_HINTS[key], Icon: VIEW_ICONS[key] }));

/** Width of an element, measured when it mounts (before paint) and whenever it resizes. */
function useElementWidth(): [(el: HTMLElement | null) => void, number | null] {
  const [width, setWidth] = useState<number | null>(null);
  const observer = useRef<ResizeObserver | null>(null);
  const ref = useCallback((el: HTMLElement | null) => {
    observer.current?.disconnect();
    observer.current = null;
    if (!el || typeof ResizeObserver === 'undefined') return;
    setWidth(el.getBoundingClientRect().width);
    // The border-box width: the padding itself changes with the layout, so the content box would feed back.
    observer.current = new ResizeObserver(() => setWidth(el.getBoundingClientRect().width));
    observer.current.observe(el);
  }, []);
  return [ref, width];
}

/** 改名按钮的 id：回车或 Esc 结束编辑后，焦点回到这里。 */
export function renameButtonId(surface: RenameSurface, sessionId?: string): string {
  return surface === 'header' ? 'session-rename-header' : `session-rename-${surface}-${sessionId}`;
}

/** 正在显示的输入框（入口:会话）各有几个；用来分辨真卸载和 StrictMode 的假卸载。 */
const mountedEditors = new Map<string, number>();

/**
 * 就地改对话标题的输入框：对话标题栏、左栏、历史抽屉共用。
 * 回车保存，Esc 取消，失焦也保存；失焦时是空的就当没改。标题不合规时回车不保存，在框下说明原因。
 * 输入的内容只在打开时取一次，之后内核推来的更新不会冲掉正在输入的字。
 */
export const SessionTitleEditor: React.FC<{ session: SessionSummary; surface: RenameSurface; inputClassName: string; hintClassName?: string }> = ({
  session,
  surface,
  inputClassName,
  hintClassName = '',
}) => {
  const renameSession = useOfficeStore((s) => s.renameSession);
  const stopRename = useOfficeStore((s) => s.stopRename);
  const [draft, setDraft] = useState(session.title);
  const [error, setError] = useState<string | null>(null);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const finished = useRef(false);
  const hintId = useId();

  useEffect(() => {
    inputRef.current?.focus();
    inputRef.current?.select();
  }, []);

  // 输入框没经过回车、Esc、失焦就消失了（对话在别处被删、用快捷键切走、左栏收起）：当作取消，
  // 收掉编辑状态，免得这条对话回来（撤销删除、切回来）时又自己打开。
  const sessionId = session.id;
  useEffect(() => {
    const key = surface + ':' + sessionId;
    mountedEditors.set(key, (mountedEditors.get(key) ?? 0) + 1);
    return () => {
      mountedEditors.set(key, (mountedEditors.get(key) ?? 1) - 1);
      setTimeout(() => {
        if (mountedEditors.get(key)) return;
        const r = useOfficeStore.getState().renaming;
        if (r && r.sessionId === sessionId && r.surface === surface) useOfficeStore.getState().stopRename();
      }, 0);
    };
  }, [surface, sessionId]);

  const finish = (mode: 'save' | 'cancel' | 'blur') => {
    if (finished.current) return;
    const check = checkSessionTitle(draft);
    if (mode === 'save' && !check.ok) {
      setError(check.reason);
      return;
    }
    finished.current = true;
    stopRename();
    if (mode !== 'blur') {
      const id = renameButtonId(surface, session.id);
      requestAnimationFrame(() => document.getElementById(id)?.focus());
    }
    if (mode === 'cancel' || (mode === 'blur' && !draft.trim())) return;
    // 失焦时不合规：不留在框里，交给 renameSession 出提示（标题不变）。
    if (!check.ok || check.title !== session.title) void renameSession(session.id, check.ok ? check.title : draft);
  };

  return (
    <>
      <input
        ref={inputRef}
        type="text"
        data-testid={`session-title-input-${surface}`}
        data-handles-escape=""
        aria-label={`对话「${session.title || '未命名对话'}」的新标题`}
        aria-describedby={hintId}
        aria-invalid={error ? 'true' : undefined}
        value={draft}
        onChange={(e) => {
          setDraft(e.target.value);
          setError(null);
        }}
        onClick={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          if (e.key === 'Enter') {
            if (composing(e.nativeEvent)) return;
            e.preventDefault();
            finish('save');
          } else if (e.key === 'Escape') {
            e.preventDefault();
            e.stopPropagation();
            finish('cancel');
          }
        }}
        onBlur={() => finish('blur')}
        className={`min-w-0 w-full rounded-md bg-ao-canvas border outline-none focus-visible:outline-offset-[-2px] text-ao-primary ${
          error ? 'border-red-500/60' : 'border-ao-strong'
        } ${inputClassName}`}
      />
      <span
        id={hintId}
        data-testid={`session-title-hint-${surface}`}
        title={error ?? undefined}
        className={`block truncate text-ao-caption ${error ? 'text-red-600 dark:text-red-400' : 'text-ao-secondary'} ${hintClassName}`}
      >
        {error ?? '回车保存 · Esc 取消'}
      </span>
      <span role="alert" className="sr-only">{error}</span>
    </>
  );
};

/** 对话标题：这段对话叫什么、有谁、什么时候开始；右边是换个角度看和看过程。
 * 栏宽（不是窗口宽）不够时先收起视图和「过程」的文字只留图标，再收起头像，任何时候都不重叠、不截断。
 * 副标题里的项目名放不下时整段不显示（悬停可见），不截成半截。 */
export const ConversationHeader: React.FC = () => {
  const session = useOfficeStore((s) => s.activeSession);
  const viewMode = useOfficeStore((s) => s.viewMode);
  const stageOpen = useOfficeStore((s) => s.stageFloatOpen);
  const stageMode = useOfficeStore((s) => s.stageDisplayMode);
  const inspectorOpen = useOfficeStore((s) => s.inspectorOpen);
  const toggleStageFloat = useOfficeStore((s) => s.toggleStageFloat);
  const toggleInspector = useOfficeStore((s) => s.toggleInspector);
  const { members, latestThreads } = useTeam();
  const wsStatus = useOfficeStore((s) => s.wsStatus);
  const present = members.filter((m) => m.presence.tone !== 'absent');
  const busy = showInspectorLiveDot(latestThreads.some((t) => isLiveThread(t) && !stateOf(t).shape), wsStatus);
  const segments = formatWorkspaceSegments(session?.workspacePath || '');
  const project = segments[segments.length - 1];
  const renaming = useOfficeStore((s) => s.renaming);
  const renameStatus = useOfficeStore((s) => s.renameStatus);
  const startRename = useOfficeStore((s) => s.startRename);
  const editing = !!session && renaming?.surface === 'header' && renaming.sessionId === session.id;
  const [headerRef, headerWidth] = useElementWidth();
  const layout = headerLayout(headerWidth, present.length);
  const avatarSlice = headerAvatarSlice(present.length);
  const title = session?.title || '新对话';
  const who = present.length > 0 ? `你和 ${present.length} 位成员` : '还没有成员';

  return (
    <div
      ref={headerRef}
      data-testid="conversation-header"
      data-layout={layout.labels ? 'full' : layout.avatars ? 'icons' : 'tight'}
      className={`min-h-12 shrink-0 flex items-center border-b border-ao-hairline ${layout.tight ? 'px-3 gap-2' : 'px-6 gap-4'}`}
    >
      <div className={`min-w-0 flex-1 flex items-center ${layout.tight ? 'gap-2' : 'gap-3'}`}>
        {layout.avatars && present.length > 0 && (
          <span className="flex items-center shrink-0" style={{ ['--ao-dot-ring' as string]: 'var(--ao-bg-canvas)' }}>
            <span className="flex items-center -space-x-1.5">
              {present.slice(0, avatarSlice.shown).map((m) => (
                <MemberAvatar key={m.agent.id} agent={m.agent} size="sm" className="ring-2 ring-[color:var(--ao-bg-canvas)] rounded-full" />
              ))}
            </span>
            {avatarSlice.overflow > 0 && (
              <span
                data-testid="conversation-avatar-overflow"
                title={`另外还有 ${avatarSlice.overflow} 位成员`}
                className="ml-1.5 h-5 min-w-5 px-1.5 rounded-full bg-ao-elevated text-ao-secondary text-ao-caption font-medium font-mono-tabular inline-flex items-center justify-center ring-2 ring-[color:var(--ao-bg-canvas)]"
              >
                +{avatarSlice.overflow}
              </span>
            )}
          </span>
        )}
        {session && editing ? (
          <div className="min-w-0 flex-1 py-1.5 flex flex-col justify-center gap-1">
            <SessionTitleEditor session={session} surface="header" inputClassName="h-6 px-1.5 text-ao-title font-semibold" hintClassName="leading-tight" />
          </div>
        ) : (
          <div className="min-w-0 group">
            <div className="flex items-center gap-1 min-w-0">
              <h1 data-testid="conversation-title" title={title} className="min-w-0 text-ao-title font-semibold text-ao-primary truncate">
                {session ? (
                  // 双击改名只是鼠标的捷径，不占 Tab 顺序；键盘走旁边的铅笔按钮或命令面板。
                  <button
                    type="button"
                    tabIndex={-1}
                    onDoubleClick={() => startRename(session.id, 'header')}
                    className="block max-w-full truncate text-left cursor-text"
                  >
                    {title}
                  </button>
                ) : (
                  title
                )}
              </h1>
              {session && (
                <button
                  type="button"
                  id={renameButtonId('header')}
                  data-testid="session-rename-header"
                  aria-label={`重命名对话「${title}」`}
                  title="改标题（也可以双击标题）"
                  onClick={() => startRename(session.id, 'header')}
                  className="h-6 w-6 rounded-md flex items-center justify-center shrink-0 text-ao-muted hover:text-ao-primary ao-btn-quiet cursor-pointer opacity-0 group-hover:opacity-100 focus-visible:opacity-100 transition-opacity duration-ao-fast"
                >
                  <Pencil className="w-3.5 h-3.5" aria-hidden="true" />
                </button>
              )}
            </div>
            {/* 副标题两段：成员数、项目名。按行排、只露第一行：项目名放不下时整段落到看不见的第二行，
                不会截成「last…」这种看不出意思的半截；完整说法和路径在悬停提示里。 */}
            <p
              data-testid="conversation-subtitle"
              title={project ? `${who} · ${session?.workspacePath}` : who}
              className="h-4 leading-[16px] overflow-hidden flex flex-wrap text-ao-caption text-ao-secondary"
            >
              <span className="min-w-0 max-w-full truncate">{who}</span>
              {project && <span className="whitespace-pre">{` · ${project}`}</span>}
            </p>
          </div>
        )}
        <span role="status" aria-live="polite" data-testid="session-rename-status" className="sr-only">
          {renameStatus?.kind === 'saved' ? renameStatus.text : ''}
        </span>
      </div>

      {/* A group of toggle buttons, not a tab list: each one opens its view beside the chat, a second click turns
          it into a small window and a third closes it, so often none is chosen. aria-pressed says which one is
          showing; aria-controls points at the panel or window while it is open. (P1c) */}
      <div role="group" aria-label="换个角度看这段对话" className="h-8 p-0.5 rounded-lg flex items-center shrink-0">
        {VIEWS.map((v) => {
          const active = stageOpen && viewMode === v.key;
          const floating = active && stageMode === 'floating';
          const title = !stageOpen || !active ? `${v.label}：${v.hint}` : floating ? `再点一下关掉「${v.label}」` : `再点一下把「${v.label}」变成可拖动的小窗`;
          return (
            <button
              key={v.key}
              type="button"
              data-testid={`view-tab-${v.key}`}
              aria-pressed={active}
              aria-controls={active ? (floating ? 'stage-floating-window' : 'stage-docked-panel') : undefined}
              aria-label={floating ? `${v.label}（小窗）` : v.label}
              title={title}
              onClick={() => toggleStageFloat(v.key)}
              className={`relative h-7 px-2 rounded-md flex items-center gap-1 text-ao-body transition-colors duration-ao-fast cursor-pointer whitespace-nowrap ${
                active ? 'text-ao-primary' : 'text-ao-secondary hover:text-ao-primary'
              }`}
            >
              {active && <motion.span layoutId="view-mode-pill" transition={MOTION_BASE} className="absolute inset-0 rounded-md bg-ao-active -z-10" />}
              <v.Icon className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
              {layout.labels && <span>{v.label}</span>}
              {floating && <PictureInPicture2 className="w-3 h-3 text-ao-accent" aria-hidden="true" />}
            </button>
          );
        })}
      </div>

      <span className="w-px h-4 bg-ao-hairline shrink-0" aria-hidden="true" />

      <div className="flex items-center gap-1 shrink-0">
        <ScheduleEntry />
        <button
          type="button"
          data-testid="topbar-inspector-toggle"
          aria-label="看过程：终端输出和改动的代码"
          aria-expanded={inspectorOpen}
          onClick={toggleInspector}
          title={`${inspectorOpen ? '收起过程' : '看过程：终端输出和改动的代码'}（${shortcutLabel('Mod+J', isMacPlatform())}）`}
          className={`h-8 px-2 rounded-lg flex items-center gap-1 text-ao-body cursor-pointer shrink-0 ao-btn-quiet ${
            inspectorOpen ? 'bg-ao-active text-ao-primary' : 'text-ao-secondary hover:text-ao-primary'
          }`}
        >
          {inspectorOpen ? <PanelRightClose className="w-4 h-4" aria-hidden="true" /> : <PanelRightOpen className="w-4 h-4" aria-hidden="true" />}
          {layout.labels && <span>过程</span>}
          {busy && <span className="w-1.5 h-1.5 rounded-full bg-ao-accent-dot ao-breathe" aria-hidden="true" />}
        </button>
      </div>
    </div>
  );
};
