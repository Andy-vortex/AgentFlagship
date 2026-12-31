import { PendingList } from './DeliveryBoard';
import React, { useCallback, useEffect, useLayoutEffect, useState } from 'react';
import { Brain, ChevronDown, Clock, Loader2, Pencil, Pin, Plus, Sparkles, Trash2, X } from 'lucide-react';
import type { ProjectMemory, ProjectMemoryCategory } from '@agent-office/shared';
import { apiClient } from '../api/client';
import { describeFailure, type UiError } from '../api/errors.ts';
import { useOfficeStore } from '../store/useOfficeStore';
import {
  formatRelativeTime,
  getPlanStatusMeta,
} from '../utils/format';
import { renameOutlives } from '../store/sessionRename.ts';
import { Dialog } from './Dialog';
import { FormFailure } from './FormFailure';
import { GUARD_COOLING_CLASS } from './GuardLabel';
import { oneClickPerBurst } from './oneClick.ts';
import { agreesTo, useGuardCooling, whyNot, type NotMeant } from './pressOrigin.ts';
import { useSecondPress } from './secondPress.ts';
import { useRefusal } from './useRefusal';
import { SessionTitleEditor, renameButtonId } from './ConversationHeader';

const DeleteMemoryButton: React.FC<{
  memId: string;
  showing: string;
  busy: boolean;
  onDelete: () => void;
  onNotMeant: (why: NotMeant) => void;
}> = ({ memId, showing, busy, onDelete, onNotMeant }) => {
  const name = `delete-memory ${memId}`;
  const cooling = useGuardCooling(name);
  const onChanged = useCallback(() => {}, []);
  const second = useSecondPress<string>([showing], onChanged);
  const { onClick: onAgreeClick, ...agreeProps } = agreesTo(
    name,
    (waited) => {
      if (busy) return false;
      if (!waited || second.press(showing, memId, false, waited) !== 'agree') {
        onNotMeant('just-changed');
        return false;
      }
      onDelete();
      return true;
    },
    onNotMeant,
  );
  return (
    <button
      type="button"
      aria-label="移除该记忆条目"
      aria-disabled={busy || cooling || undefined}
      aria-busy={busy || undefined}
      {...agreeProps}
      onClick={busy ? undefined : onAgreeClick}
      title={cooling ? '移除该记忆条目（请稍候）' : '移除该记忆条目'}
      className={`p-1 rounded border text-ao-muted hover:text-red-500 cursor-pointer ${
        cooling ? `border-ao-hairline ${GUARD_COOLING_CLASS}` : 'border-transparent'
      }`}
    >
      {cooling ? <Clock className="w-2.5 h-2.5" aria-hidden="true" /> : <Trash2 className="w-2.5 h-2.5" />}
    </button>
  );
};

const MEMORY_CATEGORY_META: Record<
  ProjectMemoryCategory,
  { label: string; className: string }
> = {
  preference: {
    label: '偏好',
    className: 'bg-ao-hover text-ao-secondary border-transparent',
  },
  architecture: {
    label: '架构',
    className: 'bg-ao-hover text-ao-secondary border-transparent',
  },
  pitfall: {
    label: '避坑',
    className: 'bg-ao-hover text-ao-secondary border-transparent',
  },
  experience: {
    label: '经验',
    className: 'bg-ao-hover text-ao-secondary border-transparent',
  },
};

/**
 * 左侧滑出抽屉：历史工作会话管理 + 会话前情摘要 + 项目长期记忆（project_memories）。
 * 是一个对话框（Dialog.tsx）：焦点进去、Tab 不出去、Esc 先关它（不动后面的浮窗），关了焦点回到打开它的按钮。
 * 每一行的主体是按钮，键盘能切到那段对话；改名和删除按钮在行获得焦点时也显示出来。
 */
/** 量出顶栏与错误条共同占用的下沿，作为历史抽屉的上沿，不写死高度。 */
function measureDrawerTop(): number {
  if (typeof document === 'undefined') return 0;
  const main = document.querySelector('main');
  if (main) return Math.max(0, main.getBoundingClientRect().top);
  const banner = document.querySelector('[data-testid="error-banner"]');
  if (banner) return Math.max(0, banner.getBoundingClientRect().bottom);
  const header = document.querySelector('header');
  if (header) return Math.max(0, header.getBoundingClientRect().bottom);
  return 0;
}

/** 抽屉打开时跟踪顶栏与错误条（出现、展开、收起、消失）的真实下沿。 */
function useDrawerTop(active: boolean): number {
  const [top, setTop] = useState<number>(measureDrawerTop);
  useLayoutEffect(() => {
    if (!active) return;
    const update = () => {
      const next = measureDrawerTop();
      setTop((prev) => (prev === next ? prev : next));
    };
    const resizeObserver = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(update);
    const observeTargets = () => {
      if (!resizeObserver) return;
      resizeObserver.disconnect();
      const main = document.querySelector('main');
      if (main) resizeObserver.observe(main);
      const banner = document.querySelector('[data-testid="error-banner"]');
      if (banner) resizeObserver.observe(banner);
      const header = document.querySelector('header');
      if (header) resizeObserver.observe(header);
    };
    observeTargets();
    update();
    const shell = document.querySelector('[data-testid="app-shell"]');
    const mutationObserver =
      typeof MutationObserver === 'undefined' || !shell
        ? null
        : new MutationObserver(() => {
            observeTargets();
            update();
          });
    mutationObserver?.observe(shell!, { childList: true });
    window.addEventListener('resize', update);
    return () => {
      resizeObserver?.disconnect();
      mutationObserver?.disconnect();
      window.removeEventListener('resize', update);
    };
  }, [active]);
  return top;
}

export const HistoryDrawer: React.FC = () => {
  const open = useOfficeStore((s) => s.historyDrawerOpen);
  const drawerTop = useDrawerTop(open);
  const sessions = useOfficeStore((s) => s.sessions);
  const activeSession = useOfficeStore((s) => s.activeSession);
  const memories = useOfficeStore((s) => s.memories);
  const workspacePath = useOfficeStore((s) => s.workspacePath);

  const setHistoryDrawerOpen = useOfficeStore((s) => s.setHistoryDrawerOpen);
  const createSession = useOfficeStore((s) => s.createSession);
  const switchSession = useOfficeStore((s) => s.switchSession);
  const deleteSession = useOfficeStore((s) => s.deleteSession);
  const renaming = useOfficeStore((s) => s.renaming);
  const startRename = useOfficeStore((s) => s.startRename);
  const upsertMemory = useOfficeStore((s) => s.upsertMemory);
  const deleteMemory = useOfficeStore((s) => s.deleteMemory);

  const stopRename = useOfficeStore((s) => s.stopRename);

  // 抽屉关了、或正在改名的那条对话不在列表里了（被删、被撤走）：输入框是直接消失的，不会经过失焦，
  // 这里把“正在抽屉里改名”的记录收掉，免得下次打开抽屉时它自己又冒出来（world-rulings：留给 P1 的第一条）。
  const sessionIds = sessions.map((s) => s.id).join('\n');
  useEffect(() => {
    if (renameOutlives(renaming, 'drawer', open, sessionIds ? sessionIds.split('\n') : [])) stopRename();
  }, [renaming, open, sessionIds, stopRename]);

  const [newTitle, setNewTitle] = useState('');
  const [creating, setCreating] = useState(false);
  const [createFailure, setCreateFailure] = useState<UiError | null>(null);

  const [summaryExpanded, setSummaryExpanded] = useState(false);
  const [compacting, setCompacting] = useState(false);
  const [notTaken, setNotTaken] = useState<{ id: string; text: string } | null>(null);
  const [deletingMemoryId, setDeletingMemoryId] = useState<string | null>(null);
  const { attempt, refusal } = useRefusal();
  const [memoryFormOpen, setMemoryFormOpen] = useState(false);

  const handleCompactCheckpoint = async () => {
    if (!activeSession || compacting) return;
    setCompacting(true);
    if (await attempt('compact', 'compactMemory', () => apiClient.compactSession(activeSession.id))) setSummaryExpanded(true);
    setCompacting(false);
  };
  const [editingMemoryId, setEditingMemoryId] = useState<string | null>(null);
  const [memoryText, setMemoryText] = useState('');
  const [memoryCategory, setMemoryCategory] = useState<ProjectMemoryCategory>('preference');
  const [memoryPinned, setMemoryPinned] = useState(true);
  const [savingMemory, setSavingMemory] = useState(false);
  const [memoryFailure, setMemoryFailure] = useState<UiError | null>(null);

  const openNewMemoryForm = () => {
    setEditingMemoryId(null);
    setMemoryText('');
    setMemoryCategory('preference');
    setMemoryPinned(true);
    setMemoryFailure(null);
    setMemoryFormOpen(true);
  };

  const openEditMemoryForm = (mem: ProjectMemory) => {
    setEditingMemoryId(mem.id);
    setMemoryText(mem.ruleSummary);
    setMemoryCategory(mem.category ?? 'experience');
    setMemoryPinned(Boolean(mem.pinned));
    setMemoryFailure(null);
    setMemoryFormOpen(true);
  };

  const handleSaveMemory = async (e: React.FormEvent) => {
    e.preventDefault();
    const targetWorkspace = activeSession?.workspacePath || workspacePath;
    if (!targetWorkspace || !memoryText.trim()) return;
    setSavingMemory(true);
    setMemoryFailure(null);
    try {
      await upsertMemory({
        id: editingMemoryId ?? undefined,
        workspacePath: targetWorkspace,
        ruleSummary: memoryText.trim(),
        category: memoryCategory,
        pinned: memoryPinned,
      });
      setMemoryFormOpen(false);
      setEditingMemoryId(null);
      setMemoryText('');
    } catch (err) {
      setMemoryFailure(describeFailure('saveMemory', err));
    } finally {
      setSavingMemory(false);
    }
  };

  const handleCreate = async (e: React.FormEvent) => {
    e.preventDefault();
    setCreating(true);
    setCreateFailure(null);
    // 没建成时 store 把原因放进顶栏下面的红条；抽屉开着时红条被挡住、读屏也读不到，所以在这里再说一遍
    const before = useOfficeStore.getState().errorDetail;
    try {
      await createSession({
        title: newTitle.trim() || undefined,
        workspacePath: workspacePath || undefined,
      });
      const failure = useOfficeStore.getState().errorDetail;
      if (failure && failure !== before) setCreateFailure(failure);
      else setNewTitle('');
    } finally {
      setCreating(false);
    }
  };

  return (
    <div className="contents" style={{ '--ao-history-drawer-top': `${drawerTop}px` } as React.CSSProperties}>
    <Dialog
      open={open}
      onClose={() => setHistoryDrawerOpen(false)}
      labelledBy="history-drawer-title"
      placement="left"
      as="aside"
      testId="history-drawer"
      layerClassName="top-[var(--ao-history-drawer-top,0px)] z-40"
      backdropClassName="bg-ao-scrim"
      className="h-full w-[312px] max-w-full bg-ao-surface border-r border-ao-hairline shadow-ao-drawer flex flex-col"
    >
            {/* 抽屉头部 */}
            <div className="px-3 py-2 border-b border-ao-hairline flex items-center justify-between">
              <h2 id="history-drawer-title" className="text-ao-body font-medium text-ao-primary tracking-wide">
                工作记录与项目记忆
              </h2>
              <button
                type="button"
                aria-label="关闭历史抽屉"
                onClick={() => setHistoryDrawerOpen(false)}
                className="p-1 text-ao-muted hover:text-ao-primary rounded-md cursor-pointer"
              >
                <X className="w-3 h-3" />
              </button>
            </div>

            {/* 新建会话栏 */}
            <form
              onSubmit={handleCreate}
              className="p-3 border-b border-ao-hairline flex flex-wrap items-center gap-1"
            >
              <input
                type="text"
                value={newTitle}
                onChange={(e) => setNewTitle(e.target.value)}
                placeholder="输入新对话名称（可选）"
                className="flex-1 min-w-0 h-6 px-2 rounded-md bg-ao-canvas border border-ao-hairline focus:border-ao-strong outline-none text-ao-body text-ao-primary placeholder:text-ao-muted"
              />
              <button
                type="submit"
                disabled={creating}
                className="h-6 px-2 rounded-md text-ao-body text-ao-primary flex items-center gap-1 shrink-0 disabled:opacity-50 cursor-pointer ao-btn"
              >
                <Plus className="w-3 h-3" />
                <span>新建</span>
              </button>
              {createFailure && <FormFailure testId="session-create-error" detail={createFailure} headline={createFailure.headline} hint={createFailure.hint} className="w-full mt-1" />}
            </form>

            {/* 历史会话列表 */}
            <div className="flex-1 overflow-y-auto divide-y divide-ao-hairline">
              {open && <PendingList />}
              <div className="p-3">
                <div className="text-ao-caption font-medium text-ao-muted mb-2 flex items-center justify-between">
                  <span>历史对话</span>
                  <span className="font-mono-tabular">{sessions.length}</span>
                </div>
                <div className="space-y-1">
                  {sessions.map((s) => {
                    const isActive = s.id === activeSession?.id;
                    const meta = getPlanStatusMeta(s.planStatus);
                    const editing = renaming?.surface === 'drawer' && renaming.sessionId === s.id;
                    return (
                      <div
                        key={s.id}
                        data-session-id={s.id}
                        className={`group flex items-center justify-between gap-2 px-2 py-2 rounded-md border transition-colors ${
                          isActive
                            ? 'bg-ao-elevated border-ao-strong'
                            : 'bg-transparent border-transparent hover:bg-ao-hover hover:border-ao-hairline'
                        }`}
                      >
                        {editing ? (
                          <div className="min-w-0 flex-1">
                            <div className="flex items-center gap-1">
                              <span aria-hidden="true" className="w-1.5 h-1.5 rounded-full shrink-0" style={{ backgroundColor: meta.color }} />
                              <div className="min-w-0 flex-1">
                                <SessionTitleEditor session={s} surface="drawer" inputClassName="h-6 px-1 text-ao-body font-medium" hintClassName="mt-0.5" />
                              </div>
                            </div>
                            <SessionRowMeta progress={s.progress} label={meta.label} updatedAt={s.updatedAt} />
                          </div>
                        ) : (
                          <button
                            type="button"
                            data-testid="history-session-row"
                            aria-current={isActive ? 'true' : undefined}
                            onClick={() => void switchSession(s.id)}
                            className="min-w-0 flex-1 text-left rounded-md cursor-pointer"
                          >
                            <span className="flex items-center gap-1">
                              <span aria-hidden="true" className="w-1.5 h-1.5 rounded-full shrink-0" style={{ backgroundColor: meta.color }} />
                              <span title={s.title || undefined} className="text-ao-body font-medium text-ao-primary truncate">
                                {s.title || '未命名对话'}
                              </span>
                              {isActive && <span className="sr-only">（正在看的对话）</span>}
                            </span>
                            <SessionRowMeta progress={s.progress} label={meta.label} updatedAt={s.updatedAt} />
                          </button>
                        )}

                        {!editing && (
                          <button
                            type="button"
                            id={renameButtonId('drawer', s.id)}
                            data-testid="session-rename-drawer"
                            aria-label={`重命名对话「${s.title || '未命名对话'}」`}
                            title="改标题"
                            onClick={(e) => {
                              e.stopPropagation();
                              startRename(s.id, 'drawer');
                            }}
                            className="opacity-0 group-hover:opacity-100 group-focus-within:opacity-100 focus-visible:opacity-100 p-1 text-ao-muted hover:text-ao-primary transition-opacity cursor-pointer shrink-0"
                          >
                            <Pencil className="w-3 h-3" aria-hidden="true" />
                          </button>
                        )}
                        <button
                          type="button"
                          aria-label={`删除对话 ${s.title || '未命名对话'}`}
                          onClick={(e) => {
                            e.stopPropagation();
                            void deleteSession(s.id);
                          }}
                          title="删除该对话"
                          className="opacity-0 group-hover:opacity-100 group-focus-within:opacity-100 focus-visible:opacity-100 p-1 text-ao-muted hover:text-red-500 transition-opacity cursor-pointer"
                        >
                          <Trash2 className="w-3 h-3" />
                        </button>
                      </div>
                    );
                  })}
                </div>
              </div>

              {/* 项目长期记忆区域 */}
              <div className="p-3 space-y-2">
                {activeSession && (
                  <div className="rounded-md bg-ao-canvas border border-ao-hairline overflow-hidden">
                    <div className="px-2 py-1 flex items-center justify-between gap-2 text-ao-caption text-ao-secondary">
                      <button
                        type="button"
                        onClick={() => activeSession.rollingSummary && setSummaryExpanded((v) => !v)}
                        className="flex items-center gap-1 text-left hover:text-ao-primary cursor-pointer min-w-0 flex-1"
                      >
                        <span className="font-medium truncate">
                          {activeSession.rollingSummary
                            ? `上下文检查点（已压缩 ${activeSession.summarizedCount ?? 0} 条早期消息）`
                            : '上下文检查点（尚未触发压缩）'}
                        </span>
                        {activeSession.rollingSummary && (
                          <ChevronDown
                            className={`w-3 h-3 shrink-0 transition-transform ${
                              summaryExpanded ? 'rotate-180' : ''
                            }`}
                          />
                        )}
                      </button>
                      <button
                        type="button"
                        aria-disabled={compacting}
                        onClick={() => void handleCompactCheckpoint()}
                        title="立即生成或刷新 5 段式结构化检查点压缩摘要"
                        className="h-6 px-1 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 shrink-0 cursor-pointer aria-disabled:opacity-50 ao-btn"
                      >
                        {compacting ? (
                          <Loader2 className="w-2.5 h-2.5 animate-spin" />
                        ) : (
                          <Sparkles className="w-2.5 h-2.5 text-ao-accent" />
                        )}
                        <span>{compacting ? '压缩中' : '压缩检查点'}</span>
                      </button>
                    </div>
                    {refusal('compact', '原来的摘要没有变。', 'm-2')}
                    {activeSession.rollingSummary && summaryExpanded && (
                      <div className="px-2 pb-2 pt-1 border-t border-ao-hairline text-ao-caption text-ao-secondary whitespace-pre-wrap leading-relaxed max-h-[220px] overflow-y-auto">
                        {activeSession.rollingSummary}
                      </div>
                    )}
                  </div>
                )}

                <div className="text-ao-caption font-medium text-ao-muted flex items-center justify-between">
                  <span className="flex items-center gap-1">
                    <Brain className="w-3 h-3 text-ao-secondary" />
                    项目长期记忆
                    <span className="font-mono-tabular">({memories.length})</span>
                  </span>
                  <button
                    type="button"
                    onClick={openNewMemoryForm}
                    className="h-6 px-1 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-0.5 cursor-pointer ao-btn"
                  >
                    <Plus className="w-2.5 h-2.5" />
                    <span>新增</span>
                  </button>
                </div>

                {memoryFormOpen && (
                  <form
                    onSubmit={handleSaveMemory}
                    className="p-2 rounded-md bg-ao-canvas border border-ao-strong space-y-2"
                  >
                    <textarea
                      rows={2}
                      required
                      value={memoryText}
                      onChange={(e) => setMemoryText(e.target.value)}
                      placeholder="输入跨对话长期有效的规范、偏好或避坑经验…"
                      className="w-full p-1 rounded-md bg-ao-surface border border-ao-hairline focus:border-ao-strong outline-none text-ao-caption text-ao-primary resize-none"
                    />
                    {memoryFailure && <FormFailure testId="memory-save-error" detail={memoryFailure} headline={memoryFailure.headline} hint={`${memoryFailure.hint} 刚才写的内容还在。`} />}
                    <div className="flex items-center justify-between gap-1 text-ao-caption">
                      <div className="flex items-center gap-1">
                        <select
                          aria-label="记忆分类"
                          value={memoryCategory}
                          onChange={(e) =>
                            setMemoryCategory(e.target.value as ProjectMemoryCategory)
                          }
                          className="h-6 px-1 rounded-md bg-ao-surface border border-ao-hairline text-ao-primary outline-none cursor-pointer"
                        >
                          <option value="preference">偏好</option>
                          <option value="architecture">架构</option>
                          <option value="pitfall">避坑</option>
                          <option value="experience">经验</option>
                        </select>
                        <label className="flex items-center gap-1 text-ao-secondary cursor-pointer select-none">
                          <input
                            type="checkbox"
                            checked={memoryPinned}
                            onChange={(e) => setMemoryPinned(e.target.checked)}
                            className="rounded accent-amber-500 cursor-pointer"
                          />
                          <span>置顶</span>
                        </label>
                      </div>
                      <div className="flex items-center gap-1">
                        <button
                          type="button"
                          onClick={() => {
                            setMemoryFormOpen(false);
                            setEditingMemoryId(null);
                          }}
                          className="h-6 px-2 rounded-md text-ao-muted hover:text-ao-primary cursor-pointer ao-btn"
                        >
                          取消
                        </button>
                        <button
                          type="submit"
                          disabled={savingMemory || !memoryText.trim()}
                          className="h-6 px-2 rounded-md font-medium disabled:opacity-40 cursor-pointer ao-btn-primary"
                        >
                          {savingMemory ? '保存…' : '保存'}
                        </button>
                      </div>
                    </div>
                  </form>
                )}

                {memories.length === 0 ? (
                  <div className="text-ao-caption text-ao-muted py-3 border border-dashed border-ao-hairline rounded-md text-center">
                    任务验收通过后将自动提炼，也可点击上方手动新增
                  </div>
                ) : (
                  <div className="space-y-1">
                    {memories.map((mem) => {
                      const catMeta = MEMORY_CATEGORY_META[mem.category ?? 'experience'];
                      return (
                        <React.Fragment key={mem.id}>
                        <div
                          data-focus-place
                          {...oneClickPerBurst}
                          className={`group p-2 rounded-md bg-ao-canvas border flex items-start justify-between gap-2 ${
                            mem.pinned ? 'border-amber-500/35' : 'border-ao-hairline'
                          }`}
                        >
                          <div className="min-w-0 flex-1">
                            <div className="flex items-center gap-1 mb-1">
                              <span
                                className={`px-1  rounded text-ao-caption font-medium border leading-tight ${catMeta.className}`}
                              >
                                {catMeta.label}
                              </span>
                              {mem.pinned && (
                                <span className="inline-flex items-center gap-0.5 text-ao-caption text-amber-600 dark:text-amber-300">
                                  <Pin className="w-2 h-2" />
                                  置顶
                                </span>
                              )}
                              <span data-seen-count className="text-ao-caption text-ao-muted font-mono-tabular ml-auto">
                                {formatRelativeTime(mem.updatedAt)}
                              </span>
                            </div>
                            <p className="text-ao-caption text-ao-secondary leading-relaxed break-words">
                              {mem.ruleSummary}
                            </p>
                          </div>
                          <div className="flex flex-col gap-0.5 opacity-0 group-hover:opacity-100 group-focus-within:opacity-100 transition-opacity shrink-0">
                            <button
                              type="button"
                              aria-label={mem.pinned ? '取消置顶记忆' : '置顶记忆'}
                              title={mem.pinned ? '取消置顶' : '置顶（优先注入全部对话）'}
                              onClick={() =>
                                void attempt(`pin:${mem.id}`, 'pinMemory', () => upsertMemory({
                                  id: mem.id,
                                  workspacePath: mem.workspacePath,
                                  ruleSummary: mem.ruleSummary,
                                  category: mem.category,
                                  pinned: !mem.pinned,
                                }))
                              }
                              className={`p-1 cursor-pointer ${
                                mem.pinned
                                  ? 'text-amber-500'
                                  : 'text-ao-muted hover:text-amber-500'
                              }`}
                            >
                              <Pin className="w-2.5 h-2.5" />
                            </button>
                            <button
                              type="button"
                              aria-label="编辑记忆条目"
                              title="编辑记忆内容与分类"
                              onClick={() => openEditMemoryForm(mem)}
                              className="p-1 text-ao-muted hover:text-ao-primary cursor-pointer"
                            >
                              <Pencil className="w-2.5 h-2.5" />
                            </button>
                            <DeleteMemoryButton
                              memId={mem.id}
                              showing={`${mem.id}:${mem.updatedAt}`}
                              busy={deletingMemoryId === mem.id}
                              onDelete={() => {
                                setNotTaken(null);
                                setDeletingMemoryId(mem.id);
                                void attempt(`delete:${mem.id}`, 'deleteMemory', () => deleteMemory(mem.id)).finally(() => {
                                  setDeletingMemoryId((cur) => (cur === mem.id ? null : cur));
                                });
                              }}
                              onNotMeant={(why) => setNotTaken({ id: mem.id, text: whyNot(why, '没有移除', '这条记忆', '移除该记忆条目', 'remove') })}
                            />
                          </div>
                        </div>
                        {notTaken?.id === mem.id && <p role="alert" className="text-ao-caption text-red-600 dark:text-red-400">{notTaken.text}</p>}
                        {refusal(`delete:${mem.id}`, '这条记忆还在。')}
                        {refusal(`pin:${mem.id}`, '这条记忆还是原来的样子。')}
                        </React.Fragment>
                      );
                    })}
                  </div>
                )}
              </div>
            </div>
    </Dialog>
    </div>
  );
};

/** 历史行的第二行：进度、状态、多久之前。 */
const SessionRowMeta: React.FC<{ progress: number; label: string; updatedAt: number }> = ({ progress, label, updatedAt }) => (
  <span className="mt-1 flex items-center gap-2 text-ao-caption text-ao-muted font-mono-tabular">
    <span>{Math.round(progress)}%</span>
    <span aria-hidden="true">·</span>
    <span>{label}</span>
    <span aria-hidden="true">·</span>
    <span>{formatRelativeTime(updatedAt)}</span>
  </span>
);
