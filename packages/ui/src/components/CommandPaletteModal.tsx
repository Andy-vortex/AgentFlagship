import { useEnabledSkills } from '../store/useEnabledSkills';
import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import {
  Columns2,
  Command,
  Crown,
  FileDiff,
  LayoutGrid,
  Monitor,
  PanelRight,
  Pencil,
  Plus,
  Puzzle,
  Search,
  ShoppingBag,
  Terminal,
  Box,
} from 'lucide-react';
import { useOfficeStore } from '../store/useOfficeStore';
import { getThreadStatusMeta } from '../utils/format';
import { CliBrandIcon, getCliTheme } from '../utils/cliTheme';
import { useWorldStore } from '../world/store.ts';
import { Dialog, dialogReturnTarget } from './Dialog';
import { paletteMemberName, paletteMemberSubtitle } from './commandPaletteNames.ts';
import { openMemberProfile, useProfileCommands } from './world/memberProfileEntry.ts';
import { goToShop } from './world/shopEntry.ts';

interface PaletteActionItem {
  id: string;
  group: string;
  title: string;
  subtitle?: string;
  hint: string;
  hintColor?: string;
  icon: React.ReactNode;
  run: () => void | Promise<void>;
}

/**
 * 全局 ⌘K 快捷指令与主控热切换浮层（对应 Figma 02 · High-Interaction States）。
 * 输入框是 combobox：↑↓ 在列表里移动（读屏经 aria-activedescendant 读出当前项），回车执行，Esc 关闭；
 * 关闭后焦点回到打开它的控件。成员的名字用小世界里的显示名（世界没加载时就是工具名）。
 */
export const CommandPaletteModal: React.FC = () => {
  const open = useOfficeStore((s) => s.commandPaletteOpen);
  const agents = useOfficeStore((s) => s.agents);
  const activeSession = useOfficeStore((s) => s.activeSession);
  const threads = useOfficeStore((s) => s.threads);
  const skills = useEnabledSkills();
  const inspectorOpen = useOfficeStore((s) => s.inspectorOpen);
  const themeMode = useOfficeStore((s) => s.themeMode);

  const setCommandPaletteOpen = useOfficeStore((s) => s.setCommandPaletteOpen);
  const updateActiveSession = useOfficeStore((s) => s.updateActiveSession);
  const selectThread = useOfficeStore((s) => s.selectThread);
  const openStageFloat = useOfficeStore((s) => s.openStageFloat);
  const closeStageFloat = useOfficeStore((s) => s.closeStageFloat);
  const stageFloatOpen = useOfficeStore((s) => s.stageFloatOpen);
  const toggleInspector = useOfficeStore((s) => s.toggleInspector);
  const setThemeMode = useOfficeStore((s) => s.setThemeMode);
  const createSession = useOfficeStore((s) => s.createSession);
  const requestInsertMention = useOfficeStore((s) => s.requestInsertMention);
  const startRename = useOfficeStore((s) => s.startRename);
  const activeId = activeSession?.id;
  const activeTitle = activeSession?.title;
  const profileCommands = useProfileCommands();
  const worldMembers = useWorldStore((s) => (s.status === 'ready' ? s.members : null));
  const listId = useId();
  const optionId = (index: number) => `${listId}-option-${index}`;
  const openProfileFromPalette = useCallback(
    (agentId: string) => {
      // The palette goes away and the profile panel takes its place; when that closes, focus goes back
      // to whatever opened the palette (B12 had it land nowhere).
      const back = dialogReturnTarget(document.activeElement);
      setCommandPaletteOpen(false);
      openMemberProfile(agentId, back);
    },
    [setCommandPaletteOpen],
  );

  const [query, setQuery] = useState('');
  const [highlightIndex, setHighlightIndex] = useState(0);
  const inputRef = useRef<HTMLInputElement | null>(null);

  // A fresh search each time the palette opens, set while rendering the opening (not in an effect after it):
  // the first frame already shows the empty box and the full list, so an arrow key pressed straight after
  // Ctrl+K moves through that list. Closing leaves the search as it was, so the fading palette does not
  // flash the full list on its way out.
  const [shownOpen, setShownOpen] = useState(open);
  if (shownOpen !== open) {
    setShownOpen(open);
    if (open) {
      setQuery('');
      setHighlightIndex(0);
    }
  }

  const actions = useMemo<PaletteActionItem[]>(() => {
    const list: PaletteActionItem[] = [];
    const currentSup = activeSession?.supervisorAgentId;

    // 1. 切换主控
    for (const agent of agents.filter((a) => a.installed)) {
      const cliTheme = getCliTheme(agent.id || agent.name, agent.kind);
      const isCurrent = agent.id === currentSup;
      const name = paletteMemberName(worldMembers, agent.id, agent.displayName);
      list.push({
        id: `sup-${agent.id}`,
        group: '切换主控',
        title: isCurrent
          ? `当前主控：${name}`
          : `切换主控 → ${name}`,
        subtitle: paletteMemberSubtitle(name, agent.displayName, agent.name),
        hint: isCurrent ? 'ACTIVE' : 'MCP ↵',
        hintColor: cliTheme.brandColor,
        icon: (
          <CliBrandIcon
            agentIdOrName={agent.id || agent.name}
            kind={agent.kind}
            size={14}
          />
        ),
        run: () => {
          void updateActiveSession({ supervisorAgentId: agent.id });
          setCommandPaletteOpen(false);
        },
      });
    }

    // 2. 直达线程终端与 Diff 回执
    for (const t of threads) {
      const meta = getThreadStatusMeta(t.status);
      const who = paletteMemberName(worldMembers, t.agentId, t.agentName);
      if (t.receipt) {
        list.push({
          id: `diff-${t.id}`,
          group: '直达代码回执 / 实时终端',
          title: `查看 ${who} 代码 Diff：${t.title}`,
          subtitle: t.receipt.summary || `${t.receipt.filesChanged} 个文件`,
          hint: `+${t.receipt.additions}/-${t.receipt.deletions}`,
          hintColor: '#10B981',
          icon: <FileDiff className="w-3 h-3 text-ao-muted" />,
          run: () => {
            selectThread(t.id, true, true, 'receipt');
            setCommandPaletteOpen(false);
          },
        });
      }
      list.push({
        id: `term-${t.id}`,
        group: '直达代码回执 / 实时终端',
        title: `聚焦 ${who} 终端流：${t.title}`,
        subtitle: meta.label,
        hint: `${Math.round(t.progress)}%`,
        hintColor: meta.color,
        icon: <Terminal className="w-3 h-3 text-ao-accent" />,
        run: () => {
          selectThread(t.id, true, true, 'terminal');
          setCommandPaletteOpen(false);
        },
      });
    }

    // 3. 挂载 Skill SOP
    for (const sk of skills.filter((s) => s.enabled)) {
      list.push({
        id: `skill-${sk.id}`,
        group: 'Skill 技能 SOP',
        title: `挂载 /skill:${sk.name}`,
        subtitle: sk.description,
        hint: 'SOP',
        hintColor: '#F59E0B',
        icon: <Puzzle className="w-3 h-3 text-ao-muted" />,
        run: () => {
          // 复用 pendingMentionInsert 机制，若为 /skill 需在消费端识别，这里直接触发自定义事件让 GroupChat 插入
          window.dispatchEvent(
            new CustomEvent('ao:insert-composer-text', { detail: '/skill:' + sk.filename.replace(/\.md$/i,'') + ' ' }),
          );
          setCommandPaletteOpen(false);
        },
      });
    }

    // 4. 工作台浮窗与快捷控制
    list.push(
      {
        id: 'view-2d',
        group: '工作台浮窗与控制',
        title: '弹出浮窗 → 2D 编排拓扑（动态路由）',
        hint: '2D FLOAT',
        hintColor: '#38BDF8',
        icon: <LayoutGrid className="w-3 h-3 text-ao-accent" />,
        run: () => {
          openStageFloat('2d');
          setCommandPaletteOpen(false);
        },
      },
      {
        id: 'view-3d',
        group: '工作台浮窗与控制',
        title: '弹出浮窗 → 3D 沙盘办公室',
        hint: '3D FLOAT',
        hintColor: '#38BDF8',
        icon: <Box className="w-3 h-3 text-ao-accent" />,
        run: () => {
          openStageFloat('3d');
          setCommandPaletteOpen(false);
        },
      },
      {
        id: 'view-list',
        group: '工作台浮窗与控制',
        title: '弹出浮窗 → 办公室完整列表（成员与任务明细）',
        hint: 'LIST FLOAT',
        hintColor: '#10B981',
        icon: <LayoutGrid className="w-3 h-3 text-ao-muted" />,
        run: () => {
          openStageFloat('list');
          setCommandPaletteOpen(false);
        },
      },
      {
        id: 'view-split',
        group: '工作台浮窗与控制',
        title: '弹出浮窗 → 2D + 3D 分屏协同',
        hint: 'SPLIT',
        hintColor: '#38BDF8',
        icon: <Columns2 className="w-3 h-3 text-ao-accent" />,
        run: () => {
          openStageFloat('split');
          setCommandPaletteOpen(false);
        },
      },
      ...(stageFloatOpen
        ? [
            {
              id: 'close-float',
              group: '工作台浮窗与控制',
              title: '关闭当前工作台/办公室浮窗',
              hint: 'ESC',
              icon: <LayoutGrid className="w-3 h-3 text-ao-muted" />,
              run: () => {
                closeStageFloat();
                setCommandPaletteOpen(false);
              },
            },
          ]
        : []),
      {
        id: 'toggle-inspector',
        group: '工作台视图与控制',
        title: inspectorOpen ? '折叠右侧监视停靠栏（释放全宽画布）' : '展开右侧监视停靠栏',
        hint: 'PANEL',
        icon: <PanelRight className="w-3 h-3 text-ao-muted" />,
        run: () => {
          toggleInspector();
          setCommandPaletteOpen(false);
        },
      },
      {
        id: 'cycle-theme',
        group: '工作台视图与控制',
        title: `切换外观亮度（当前：${
          themeMode === 'system' ? '跟随系统' : themeMode === 'light' ? '浅色实验室' : '深色主战'
        }）`,
        hint: 'THEME',
        icon: <Monitor className="w-3 h-3 text-ao-muted" />,
        run: () => {
          const next = themeMode === 'dark' ? 'light' : themeMode === 'light' ? 'system' : 'dark';
          setThemeMode(next);
          setCommandPaletteOpen(false);
        },
      },
      ...(activeId
        ? [
            {
              id: 'rename-session',
              group: '工作台视图与控制',
              title: '重命名当前对话',
              subtitle: activeTitle || '新对话',
              hint: 'RENAME',
              icon: <Pencil className="w-3 h-3 text-ao-muted" />,
              run: () => {
                setCommandPaletteOpen(false);
                startRename(activeId, 'header');
              },
            },
          ]
        : []),
      {
        id: 'new-session',
        group: '工作台视图与控制',
        title: '新建空白编排会话',
        hint: 'NEW',
        icon: <Plus className="w-3 h-3 text-ao-muted" />,
        run: () => {
          void createSession();
          setCommandPaletteOpen(false);
        },
      },
    );

    // 5. 成员资料（小世界加载后才有）
    for (const member of profileCommands) {
      list.push({
        id: `profile-${member.agentId}`,
        group: '成员资料',
        title: `修改${member.name}的资料`,
        subtitle: member.known ? member.tool : `${member.tool} · 已卸载`,
        hint: '资料',
        icon: <Pencil className="w-3 h-3 text-ao-muted" />,
        run: () => openProfileFromPalette(member.agentId),
      });
    }

    // 6. 商店（小世界加载后才有，block B15）：打开 3D 办公室和右侧的商店面板
    if (worldMembers) {
      list.push({
        id: 'open-shop',
        group: '成员资料',
        title: '打开商店',
        subtitle: '给成员买衣服，给公司买家具、装修和扩建',
        hint: '商店',
        icon: <ShoppingBag className="w-3 h-3 text-ao-muted" />,
        run: () => {
          setCommandPaletteOpen(false);
          goToShop();
        },
      });
    }

    if (agents.some((a) => a.installed)) {
      const firstReady = agents.find((a) => a.installed)!;
      list.push({
        id: 'mention-first',
        group: '工作台视图与控制',
        title: `快速 @点名 ${paletteMemberName(worldMembers, firstReady.id, firstReady.displayName)}`,
        hint: `@${firstReady.name}`,
        icon: <Crown className="w-3 h-3 text-ao-muted" />,
        run: () => {
          requestInsertMention(firstReady.name);
          setCommandPaletteOpen(false);
        },
      });
    }

    return list;
  }, [
    agents,
    activeSession?.supervisorAgentId,
    activeId,
    activeTitle,
    threads,
    skills,
    inspectorOpen,
    themeMode,
    updateActiveSession,
    selectThread,
    openStageFloat,
    closeStageFloat,
    stageFloatOpen,
    toggleInspector,
    setThemeMode,
    createSession,
    requestInsertMention,
    startRename,
    setCommandPaletteOpen,
    profileCommands,
    worldMembers,
    openProfileFromPalette,
  ]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return actions;
    return actions.filter(
      (item) =>
        item.title.toLowerCase().includes(q) ||
        (item.subtitle && item.subtitle.toLowerCase().includes(q)) ||
        item.group.toLowerCase().includes(q) ||
        item.hint.toLowerCase().includes(q),
    );
  }, [actions, query]);

  useEffect(() => {
    setHighlightIndex(0);
  }, [query]);

  // Keep the highlighted entry in view while moving through the list with the arrow keys.
  useEffect(() => {
    if (!open) return;
    document.getElementById(`${listId}-option-${highlightIndex}`)?.scrollIntoView({ block: 'nearest' });
  }, [open, highlightIndex, listId]);

  const handleKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (filtered.length === 0 || e.nativeEvent.isComposing) return;
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      setHighlightIndex((i) => (i + 1) % filtered.length);
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      setHighlightIndex((i) => (i - 1 + filtered.length) % filtered.length);
    } else if (e.key === 'Home' && e.ctrlKey) {
      e.preventDefault();
      setHighlightIndex(0);
    } else if (e.key === 'End' && e.ctrlKey) {
      e.preventDefault();
      setHighlightIndex(filtered.length - 1);
    } else if (e.key === 'Enter') {
      e.preventDefault();
      const target = filtered[highlightIndex];
      if (target) void target.run();
    }
  };

  const activeOption = filtered.length > 0 ? optionId(Math.min(highlightIndex, filtered.length - 1)) : undefined;
  const typed = query.trim();

  return (
    <Dialog
      open={open}
      onClose={() => setCommandPaletteOpen(false)}
      title="快捷指令"
      placement="top"
      initialFocus={inputRef}
      testId="global-command-palette"
      className="w-full max-w-[560px] rounded-xl bg-ao-surface border border-ao-hairline shadow-ao-modal overflow-hidden"
    >
      {/* 搜索栏 */}
      <div className="px-3 py-2 border-b border-ao-hairline flex items-center gap-2">
        <Search className="w-3.5 h-3.5 text-ao-accent shrink-0" aria-hidden="true" />
        <input
          ref={inputRef}
          data-testid="command-palette-input"
          type="text"
          role="combobox"
          aria-label="搜索指令"
          aria-expanded="true"
          aria-controls={listId}
          aria-autocomplete="list"
          aria-activedescendant={activeOption}
          autoComplete="off"
          spellCheck={false}
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={handleKeyDown}
          placeholder="切换主控、查看代码改动、挂载 Skill、切换视图……"
          className="flex-1 bg-transparent text-ao-body text-ao-primary placeholder:text-ao-muted outline-none"
        />
        <kbd className="px-1 py-0.5 rounded bg-ao-elevated border border-ao-hairline text-ao-caption font-mono-tabular text-ao-muted shrink-0">
          Esc 关闭
        </kbd>
      </div>

      {/* 动作列表 */}
      <div id={listId} role="listbox" aria-label="指令" className="max-h-[340px] overflow-y-auto p-1 space-y-0.5">
        {filtered.length === 0 ? (
          <div role="status" data-testid="command-palette-empty" className="py-9 px-4 text-center text-ao-body text-ao-muted">
            没有和「{typed}」有关的指令。可以换个说法，比如成员的名字、「主控」「视图」「技能」。
          </div>
        ) : (
          filtered.map((item, idx) => {
            const active = idx === highlightIndex;
            return (
              <button
                key={item.id}
                id={optionId(idx)}
                type="button"
                role="option"
                aria-selected={active}
                tabIndex={-1}
                data-testid={`command-item-${item.id}`}
                onMouseEnter={() => setHighlightIndex(idx)}
                // Keep focus (and typing) in the search box; the click still runs the entry.
                onMouseDown={(e) => e.preventDefault()}
                onClick={() => void item.run()}
                className={`w-full px-3 py-2 rounded-md flex items-center justify-between gap-3 text-left transition-colors cursor-pointer border-l-2 ${
                  active ? 'bg-ao-elevated border-ao-accent' : 'border-transparent hover:bg-ao-hover'
                }`}
              >
                <div className="flex items-center gap-2 min-w-0">
                  <span aria-hidden="true" className="w-5 h-5 rounded-md bg-ao-canvas border border-ao-hairline flex items-center justify-center shrink-0">
                    {item.icon}
                  </span>
                  <div className="min-w-0">
                    <div className="text-ao-body font-medium text-ao-primary truncate">
                      {item.title}
                    </div>
                    {item.subtitle && (
                      <div className="text-ao-caption text-ao-muted font-mono-tabular truncate">
                        {item.subtitle}
                      </div>
                    )}
                  </div>
                </div>
                <span
                  className="text-ao-caption font-mono-tabular font-semibold shrink-0 px-1 py-0.5 rounded bg-ao-canvas border border-ao-hairline"
                  style={{ color: item.hintColor || 'var(--ao-text-muted)' }}
                >
                  {item.hint}
                </span>
              </button>
            );
          })
        )}
      </div>

      {/* 底部提示栏 */}
      <div className="px-3 py-2 bg-ao-rail border-t border-ao-hairline flex items-center justify-between text-ao-caption text-ao-muted font-mono-tabular">
        <span className="flex items-center gap-1">
          <Command className="w-2.5 h-2.5 text-ao-accent" aria-hidden="true" />
          <span>全局指挥棒控制中心</span>
        </span>
        <span>↑↓ 选择 · 回车执行 · Esc 关闭</span>
      </div>
    </Dialog>
  );
};
