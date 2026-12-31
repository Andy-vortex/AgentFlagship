import { useEnabledSkills } from '../store/useEnabledSkills';
import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import {
  Columns2,
  Crown,
  FileDiff,
  LayoutGrid,
  Monitor,
  IdCard,
  PanelRight,
  Pencil,
  Plus,
  Puzzle,
  Search,
  ShoppingBag,
  Terminal,
  Trophy,
  Box,
  Users,
} from 'lucide-react';
import { useOfficeStore } from '../store/useOfficeStore';
import { getThreadStatusMeta } from '../utils/format';
import { shownStatus } from '../utils/shownStatus';
import { CliBrandIcon } from '../utils/cliTheme';
import { useWorldStore } from '../world/store.ts';
import { Dialog, dialogReturnTarget } from './Dialog';
import { ToneSign } from './MemberToneMark';
import { composing } from './heldKeys.ts';
import { useMemberOrgs } from '../org/hooks';
import { positionTitle } from '../org/memberOrg.ts';
import { supervisorRefusal } from '../org/refusal.ts';
import { useOrgStore } from '../org/store.ts';
import { openMilestoneRecord } from './world/milestoneRecord.ts';
import { orgText } from './org/orgText.ts';
import { paletteMemberName, paletteMemberSubtitle } from './commandPaletteNames.ts';
import { openMemberProfile, useProfileCommands } from './world/memberProfileEntry.ts';
import { goToShop } from './world/shopEntry.ts';
import { VIEW_HINTS, VIEW_NAMES, joinWithName } from './uiNames.ts';
import { shortcutLabel } from '../utils/shortcutLabel.ts';
import { isMacPlatform } from '../utils/desktop';
import type { ViewMode } from '../store/useOfficeStore';

/** The four views in the palette, with their icons (names and hints from uiNames.ts). */
const VIEW_ICONS: ReadonlyArray<[ViewMode, React.ReactNode]> = [
  ['2d', <LayoutGrid key="2d" className="w-3 h-3 text-ao-accent" />],
  ['3d', <Box key="3d" className="w-3 h-3 text-ao-accent" />],
  ['list', <Users key="list" className="w-3 h-3 text-ao-accent" />],
  ['split', <Columns2 key="split" className="w-3 h-3 text-ao-accent" />],
];

interface PaletteActionItem {
  id: string;
  group: string;
  title: string;
  subtitle?: string;
  /** A short tag on the right (a key, a count, 当前); empty when it would add nothing. */
  hint: string;
  /** Semantic theme tone for the right-hand tag (kept ≥ 4.5:1 on both light and dark themes). */
  hintTone?: 'added';
  icon: React.ReactNode;
  run: () => void | Promise<void>;
}

/**
 * 快捷指令面板（Ctrl+K，Mac 上 ⌘K）：换主控、看改动和终端、插入技能、换视图、常用操作。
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
  const org = useOrgStore((s) => s.org);
  const orgOf = useMemberOrgs();
  const openSettings = useOfficeStore((s) => s.openSettings);
  const mac = isMacPlatform();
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
      const isCurrent = agent.id === currentSup;
      const refusal = isCurrent ? null : supervisorRefusal(org, agent.id);
      const name = paletteMemberName(worldMembers, agent.id, agent.displayName);
      list.push({
        id: `sup-${agent.id}`,
        group: '切换主控',
        title: isCurrent ? joinWithName(['现在由', name, '当主控']) : joinWithName(['让', name, '当主控']),
        subtitle: refusal ?? [positionTitle(orgOf(agent.id)), paletteMemberSubtitle(name, agent.displayName, agent.name)].filter(Boolean).join(' · '),
        hint: isCurrent ? '当前' : '',
        icon: (
          <CliBrandIcon
            agentIdOrName={agent.id || agent.name}
            kind={agent.kind}
            size={14}
          />
        ),
        run: () => {
          setCommandPaletteOpen(false);
          // A position that may not lead: to where that is changed, not to a refusal.
          if (refusal) openSettings('org');
          else void updateActiveSession({ supervisorAgentId: agent.id });
        },
      });
    }

    // 2. 直达线程终端与 Diff 回执
    for (const t of threads) {
      const shown = shownStatus(t);
      const meta = getThreadStatusMeta(shown);
      const who = paletteMemberName(worldMembers, t.agentId, t.agentName);
      if (t.receipt) {
        list.push({
          id: `diff-${t.id}`,
          group: '看改动和终端',
          title: joinWithName(['看', who, `改的代码：${t.title}`]),
          subtitle: t.receipt.summary || `${t.receipt.filesChanged} 个文件`,
          hint: `+${t.receipt.additions}/-${t.receipt.deletions}`,
          hintTone: 'added',
          icon: <FileDiff className="w-3 h-3 text-ao-muted" />,
          run: () => {
            selectThread(t.id, true, true, 'receipt');
            setCommandPaletteOpen(false);
          },
        });
      }
      list.push({
        id: `term-${t.id}`,
        group: '看改动和终端',
        title: joinWithName(['看', who, `的终端：${t.title}`]),
        subtitle: meta.label,
        hint: shown === 'UNFINISHED' ? '' : `${Math.round(t.progress)}%`,
        icon: shown === 'UNFINISHED' ? <ToneSign tone="waiting" /> : <Terminal className="w-3 h-3 text-ao-accent" />,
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
        group: '技能',
        title: `在输入框里插入技能 /skill:${sk.name}`,
        subtitle: sk.description,
        hint: '',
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

    // 4. 视图和常用操作。视图的名字和对话标题栏的按钮一样（uiNames.ts）。
    for (const [view, icon] of VIEW_ICONS) {
      list.push({
        id: `view-${view}`,
        group: '视图',
        title: `看「${VIEW_NAMES[view]}」`,
        subtitle: VIEW_HINTS[view],
        hint: '',
        icon,
        run: () => {
          openStageFloat(view);
          setCommandPaletteOpen(false);
        },
      });
    }
    list.push(
      ...(stageFloatOpen
        ? [
            {
              id: 'close-float',
              group: '视图',
              title: '收起工作台',
              hint: 'Esc',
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
        group: '常用',
        title: inspectorOpen ? '收起过程' : '看过程：终端输出和改动的代码',
        hint: shortcutLabel('Mod+J', mac),
        icon: <PanelRight className="w-3 h-3 text-ao-muted" />,
        run: () => {
          toggleInspector();
          setCommandPaletteOpen(false);
        },
      },
      {
        id: 'cycle-theme',
        group: '常用',
        title: `换外观（现在：${themeMode === 'system' ? '跟随系统' : themeMode === 'light' ? '浅色' : '深色'}）`,
        hint: '',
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
              group: '常用',
              title: '重命名当前对话',
              subtitle: activeTitle || '新对话',
              hint: '',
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
        group: '常用',
        title: '新建对话',
        hint: shortcutLabel('Mod+Shift+N', mac),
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
        title: joinWithName(['修改', member.name, '的资料']),
        subtitle: [positionTitle(orgOf(member.agentId)), member.known ? member.tool : `${member.tool} · 已卸载`].filter(Boolean).join(' · '),
        hint: '',
        icon: <Pencil className="w-3 h-3 text-ao-muted" />,
        run: () => openProfileFromPalette(member.agentId),
      });
    }

    if (org) {
      list.push({
        id: 'open-org',
        group: '成员资料',
        title: '打开组织架构',
        subtitle: `安排职位和职责 · ${orgText(org.enforced).state}`,
        hint: '',
        icon: <IdCard className="w-3 h-3 text-ao-muted" />,
        run: () => {
          setCommandPaletteOpen(false);
          openSettings('org');
        },
      });
    }
    if (worldMembers) {
      list.push({
        id: 'open-milestones',
        group: '成员资料',
        title: '翻看里程碑',
        subtitle: '全公司和每位成员拿到的徽章',
        hint: '',
        icon: <Trophy className="w-3 h-3 text-ao-muted" />,
        run: () => {
          const back = dialogReturnTarget(document.activeElement);
          setCommandPaletteOpen(false);
          openMilestoneRecord(useWorldStore.getState().milestones, back);
        },
      });
    }

    // 6. 商店（小世界加载后才有，block B15）：打开 3D 办公室和右侧的商店面板
    if (worldMembers) {
      list.push({
        id: 'open-shop',
        group: '成员资料',
        title: '打开商店',
        subtitle: '给成员买衣服，给公司买家具、装修和扩建',
        hint: '',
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
        group: '常用',
        title: joinWithName(['在输入框里点名', paletteMemberName(worldMembers, firstReady.id, firstReady.displayName)]),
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
    org,
    orgOf,
    openSettings,
    openProfileFromPalette,
    mac,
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
    if (filtered.length === 0 || composing(e.nativeEvent)) return;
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
          placeholder="输入几个字找要做的事，比如成员名、「办公室」「主控」「技能」"
          className="flex-1 bg-transparent text-ao-body text-ao-primary placeholder:text-ao-muted outline-none"
        />
        <kbd className="px-1 py-0.5 rounded bg-ao-elevated border border-ao-strong text-ao-caption font-mono-tabular text-ao-secondary shrink-0">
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
                      <div className="text-ao-caption text-ao-secondary font-mono-tabular truncate">
                        {item.subtitle}
                      </div>
                    )}
                  </div>
                </div>
                {item.hint && (
                  <span
                    data-testid="command-item-hint"
                    className={`text-ao-caption font-mono-tabular font-semibold shrink-0 px-1 py-0.5 rounded bg-ao-canvas border border-ao-strong ${
                      item.hintTone === 'added' ? 'text-[var(--ao-diff-added)]' : 'text-ao-secondary'
                    }`}
                  >
                    {item.hint}
                  </span>
                )}
              </button>
            );
          })
        )}
      </div>

      {/* 底部提示栏 */}
      <p data-testid="command-palette-footer" className="px-3 py-2 bg-ao-rail border-t border-ao-hairline text-ao-caption text-ao-secondary">
        输入几个字筛选，↑↓ 选一项，回车执行，Esc 关闭；随时按 {shortcutLabel('Mod+K', mac)} 再打开这里。
      </p>
    </Dialog>
  );
};
