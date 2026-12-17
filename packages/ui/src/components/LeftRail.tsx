import React, { useMemo } from 'react';
import {
  Brain,
  Command,
  Crown,
  History,
  Loader2,
  MessageSquare,
  Monitor,
  Moon,
  Network,
  PanelLeftClose,
  PanelLeftOpen,
  Plus,
  Puzzle,
  Settings,
  Sun,
  Trash2,
} from 'lucide-react';
import { type ThemeMode, useOfficeStore } from '../store/useOfficeStore';
import { formatRelativeTime, getAgentStatusMeta } from '../utils/format';
import { CliBrandIcon, getCliTheme, getCliTileStyle } from '../utils/cliTheme';
import { formatShortModelName, formatUsedTokensLabel } from '../utils/modelQuota';

const NEXT_THEME: Record<ThemeMode, ThemeMode> = {
  system: 'light',
  light: 'dark',
  dark: 'system',
};

const THEME_SHORT_LABEL: Record<ThemeMode, string> = {
  system: '外观 · 跟随系统',
  light: '外观 · 浅色',
  dark: '外观 · 深色',
};

/**
 * 左侧可折叠 IDE 双模式侧栏（LeftSpaceRail）：
 * - 收起态 (52px)：极窄原生图标导轨 + Hover 右侧悬浮名片
 * - 展开态 (244px)：桌面级混合工作台侧栏（快速新建会话、最近会话直切、在岗 CLI 原生瓷砖列表、底部单行工具条）
 */
export const LeftRail: React.FC = () => {
  const activeSession = useOfficeStore((s) => s.activeSession);
  const sessions = useOfficeStore((s) => s.sessions);
  const agents = useOfficeStore((s) => s.agents);
  const memories = useOfficeStore((s) => s.memories);
  const historyDrawerOpen = useOfficeStore((s) => s.historyDrawerOpen);
  const commandPaletteOpen = useOfficeStore((s) => s.commandPaletteOpen);
  const themeMode = useOfficeStore((s) => s.themeMode);
  const resolvedTheme = useOfficeStore((s) => s.resolvedTheme);
  const leftRailExpanded = useOfficeStore((s) => s.leftRailExpanded);

  const setHistoryDrawerOpen = useOfficeStore((s) => s.setHistoryDrawerOpen);
  const toggleCommandPalette = useOfficeStore((s) => s.toggleCommandPalette);
  const toggleLeftRail = useOfficeStore((s) => s.toggleLeftRail);
  const openSettings = useOfficeStore((s) => s.openSettings);
  const setThemeMode = useOfficeStore((s) => s.setThemeMode);
  const requestInsertMention = useOfficeStore((s) => s.requestInsertMention);
  const createSession = useOfficeStore((s) => s.createSession);
  const switchSession = useOfficeStore((s) => s.switchSession);
  const deleteSession = useOfficeStore((s) => s.deleteSession);

  const supervisorId = activeSession?.supervisorAgentId;

  // 排序：当前皇冠主控最前 -> 已安装优先 -> 名称稳定排序
  const orderedAgents = useMemo(() => {
    return [...agents].sort((a, b) => {
      const aSup = Number(a.id === supervisorId);
      const bSup = Number(b.id === supervisorId);
      if (aSup !== bSup) return bSup - aSup;
      const aInst = Number(a.installed);
      const bInst = Number(b.installed);
      if (aInst !== bInst) return bInst - aInst;
      return a.displayName.localeCompare(b.displayName);
    });
  }, [agents, supervisorId]);

  const recentSessions = useMemo(() => {
    return sessions.filter(s => s.workspacePath === activeSession?.workspacePath).sort((a, b) => b.updatedAt - a.updatedAt).slice(0, 8);
  }, [sessions, activeSession?.workspacePath]);

  // 左侧栏默认只展示「已安装」的 CLI 与已配置的 API 虚拟成员，未安装工具收敛在「设置 → CLI 工具」
  const visibleAgents = useMemo(
    () => orderedAgents.filter((a) => a.installed || a.kind === 'api'),
    [orderedAgents],
  );
  const uninstalledCliCount = useMemo(
    () => orderedAgents.filter((a) => a.kind === 'cli' && !a.installed).length,
    [orderedAgents],
  );

  const ThemeIcon = themeMode === 'system' ? Monitor : themeMode === 'light' ? Sun : Moon;
  const railExpandToggle = (
    <button
      type="button"
      data-testid="rail-expand-toggle"
      aria-label="折叠或展开左侧栏"
      aria-expanded={leftRailExpanded}
      onClick={toggleLeftRail}
      title={leftRailExpanded ? '折叠左侧栏 (⌘B)' : '展开左侧栏 (⌘B)'}
      className="h-8 w-8 rounded-lg text-ao-muted hover:text-ao-primary hover:bg-ao-hover flex items-center justify-center transition-colors cursor-pointer shrink-0"
    >
      {leftRailExpanded ? (
        <PanelLeftClose className="w-4 h-4" />
      ) : (
        <PanelLeftOpen className="w-4 h-4" />
      )}
    </button>
  );
  const themeLabel =
    themeMode === 'system'
      ? `外观主题：跟随系统（${resolvedTheme === 'dark' ? '深色' : '浅色'}）`
      : themeMode === 'light'
        ? '外观主题：浅色实验室（点击切至跟随系统）'
        : '外观主题：深色主战（点击切至浅色）';

  return (
    <aside
      data-testid="left-space-rail"
      data-expanded={leftRailExpanded ? 'true' : 'false'}
      aria-label="左侧空间工作导轨"
      className={`shrink-0 bg-ao-rail border-r border-ao-hairline py-2 flex flex-col justify-between gap-2 select-none transition-[width] duration-200 ease-out ${
        leftRailExpanded
          ? 'w-[260px] max-w-[82vw] items-stretch px-2.5 overflow-hidden relative z-30 max-md:absolute max-md:inset-y-0 max-md:left-0 max-md:z-40 max-md:shadow-ao-drawer'
          : 'w-[52px] items-center px-0 overflow-visible relative z-30'
      }`}
    >
      {leftRailExpanded ? (
        <>
          {/* 展开态：侧栏折叠入口置于新建会话正上方 */}
          <div className="flex justify-end shrink-0">{railExpandToggle}</div>

          {/* 展开态顶部快捷动作行：新建会话 + 记忆与历史 */}
          <div className="flex items-center gap-1.5 shrink-0">
            <button
              type="button"
              onClick={() => void createSession()}
              title="新建工作会话 (⌘⇧N)"
              className="h-9 flex-1 min-w-0 px-2.5 rounded-lg bg-ao-surface hover:bg-ao-elevated border border-ao-hairline hover:border-ao-strong text-ao-body font-medium text-ao-primary flex items-center justify-center gap-1.5 shadow-sm transition-colors cursor-pointer"
            >
              <Plus className="w-4 h-4 text-ao-accent shrink-0" />
              <span className="truncate">新建会话</span>
            </button>

            <button
              type="button"
              data-testid="rail-history-button"
              aria-label="展开或收起历史会话与项目记忆"
              aria-expanded={historyDrawerOpen}
              onClick={() => setHistoryDrawerOpen(!historyDrawerOpen)}
              title="历史会话与项目记忆"
              className={`h-9 px-2.5 rounded-lg border flex items-center gap-1 transition-colors cursor-pointer shrink-0 ${
                historyDrawerOpen
                  ? 'bg-ao-active border-ao-hairline text-ao-primary'
                  : 'bg-ao-surface border-ao-hairline text-ao-secondary hover:text-ao-primary hover:border-ao-strong'
              }`}
            >
              <Brain className="w-4 h-4 text-ao-muted shrink-0" />
              <span className="text-ao-body font-mono-tabular">{memories.length}</span>
            </button>
          </div>

          {/* 展开态中区：最近会话直切 + 在岗智能体扁平列表 */}
          <div className="flex-1 min-h-0 flex flex-col gap-3 overflow-hidden">
            {/* 区块 1：最近会话 */}
            <section className="flex flex-col min-h-0 shrink-0">
              <div className="px-1.5 pb-1 flex items-center justify-between text-ao-body font-medium text-ao-muted">
                <span>本项目最近会话</span>
                <button
                  type="button"
                  onClick={() => setHistoryDrawerOpen(true)}
                  className="text-ao-caption text-ao-muted hover:text-ao-primary font-mono-tabular transition-colors cursor-pointer"
                >
                  全部 ({sessions.length})
                </button>
              </div>
              <div className="max-h-[220px] overflow-y-auto space-y-0.5 pr-0.5">
                {recentSessions.map((s) => {
                  const isActive = s.id === activeSession?.id;
                  const isBusy = s.planStatus === 'EXECUTING' || s.planStatus === 'PLANNING';
                  return (
                    <div
                      key={s.id}
                      className={`group relative flex items-center rounded-lg transition-colors ${
                        isActive
                          ? 'bg-ao-active text-ao-primary'
                          : 'text-ao-secondary hover:bg-ao-hover hover:text-ao-primary'
                      }`}
                    >
                      {isActive && (
                        <span
                          aria-hidden="true"
                          className="absolute left-0 top-1.5 bottom-1.5 w-[2.5px] rounded-full bg-sky-500"
                        />
                      )}
                      <button
                        type="button"
                        onClick={() => void switchSession(s.id)}
                        title={s.title || '未命名会话'}
                        className="flex-1 min-w-0 pl-2.5 pr-1.5 py-1.5 text-left flex items-center gap-1.5 cursor-pointer"
                      >
                        <MessageSquare
                          className={`w-3.5 h-3.5 shrink-0 ${
                            isBusy
                              ? 'text-emerald-500 animate-pulse'
                              : isActive
                                ? 'text-ao-accent'
                                : 'text-ao-muted'
                          }`}
                        />
                        <span
                          className={`text-ao-title truncate flex-1 ${
                            isActive ? 'font-semibold text-ao-primary' : 'font-normal'
                          }`}
                        >
                          {s.title || '未命名会话'}
                        </span>
                        <span className="text-ao-caption font-mono-tabular text-ao-muted shrink-0 group-hover:hidden">
                          {formatRelativeTime(s.updatedAt)}
                        </span>
                      </button>

                      {sessions.length > 1 && (
                        <button
                          type="button"
                          aria-label={`删除会话 ${s.title}`}
                          title="删除会话"
                          onClick={(e) => {
                            e.stopPropagation();
                            void deleteSession(s.id);
                          }}
                          className="hidden group-hover:flex w-6 h-6 mr-1 rounded items-center justify-center text-ao-muted hover:text-red-500 hover:bg-red-500/10 transition-colors cursor-pointer shrink-0"
                        >
                          <Trash2 className="w-3 h-3" />
                        </button>
                      )}
                    </div>
                  );
                })}
              </div>
            </section>

            {/* 区块 2：在岗智能体（默认仅展示已安装与已配置成员） */}
            <section className="flex flex-col flex-1 min-h-0">
              <div className="px-1.5 pb-1 flex items-center justify-between text-ao-body font-medium text-ao-muted shrink-0">
                <span>在岗智能体 ({visibleAgents.length})</span>
                {uninstalledCliCount > 0 ? (
                  <button
                    type="button"
                    onClick={() => openSettings('cli')}
                    title={`另有 ${uninstalledCliCount} 款主流 CLI 可在设置中一键安装`}
                    className="text-ao-caption text-ao-muted hover:text-ao-primary font-mono-tabular transition-colors cursor-pointer"
                  >
                    + 更多 ({uninstalledCliCount})
                  </button>
                ) : (
                  <span className="text-ao-caption text-ao-muted font-mono-tabular">点击 @点名</span>
                )}
              </div>

              <div
                data-testid="rail-cli-slots"
                className="flex-1 min-h-0 overflow-y-auto space-y-0.5 pr-0.5"
              >
                {visibleAgents.length === 0 ? (
                  <button
                    type="button"
                    onClick={() => openSettings('cli')}
                    className="w-full p-3 rounded-lg border border-dashed border-ao-hairline hover:border-ao-strong text-left text-ao-body text-ao-muted hover:text-ao-primary transition-colors cursor-pointer space-y-1"
                  >
                    <div className="font-medium text-ao-secondary">暂无已就绪工位</div>
                    <div>点击前往安装 CLI 或配置 DeepSeek 等 API 成员 →</div>
                  </button>
                ) : (
                  visibleAgents.map((agent) => {
                  const cliTheme = getCliTheme(agent.id || agent.name, agent.kind);
                  const statusMeta = getAgentStatusMeta(agent.status);
                  const isSupervisor = agent.id === supervisorId;
                  const isSpinning =
                    agent.status === 'RUNNING' ||
                    agent.status === 'PLANNING' ||
                    agent.status === 'AWAITING_PLAN_APPROVAL';
                  const isReworking = agent.status === 'REWORKING';
                  const dotColor = isReworking
                    ? '#F97316'
                    : agent.installed && agent.status !== 'OFFLINE'
                      ? '#10B981'
                      : '#64748B';

                  const activeModelId = agent.quota?.modelId || agent.modelId || 'default';
                  const shortModel = formatShortModelName(activeModelId);
                  const usedTokLabel = formatUsedTokensLabel(agent.quota?.usedTokens);

                  return (
                    <button
                      key={agent.id}
                      type="button"
                      data-testid={`rail-cli-slot-${agent.id}`}
                      aria-label={`点击插入 @${agent.name}`}
                      onClick={() => requestInsertMention(agent.name)}
                      className={`w-full px-2 py-1.5 rounded-lg text-left flex items-center gap-2 transition-colors cursor-pointer hover:bg-ao-hover ${
                        !agent.installed ? 'opacity-45' : ''
                      }`}
                    >
                      <div
                        className="relative w-6 h-6 rounded-[6px] flex items-center justify-center shrink-0"
                        style={getCliTileStyle(cliTheme)}
                      >
                        <CliBrandIcon
                          agentIdOrName={agent.id || agent.name}
                          kind={agent.kind}
                          size={14}
                          onTile
                        />
                        <span
                          className="absolute -top-0.5 -right-0.5 w-2.5 h-2.5 rounded-full bg-ao-rail flex items-center justify-center"
                          aria-hidden="true"
                        >
                          {isSpinning ? (
                            <Loader2
                              className="w-2 h-2 animate-spin"
                              style={{ color: statusMeta.color }}
                            />
                          ) : (
                            <span
                              className="w-1.5 h-1.5 rounded-full"
                              style={{ backgroundColor: dotColor }}
                            />
                          )}
                        </span>
                      </div>

                      <div className="min-w-0 flex-1 leading-tight">
                        <div className="flex items-center justify-between gap-1">
                          <span className="flex items-center gap-1 min-w-0">
                            <span className="text-ao-title font-medium text-ao-primary truncate">
                              {agent.displayName}
                            </span>
                            {isSupervisor && (
                              <Crown className="w-3.5 h-3.5 text-ao-muted shrink-0" />
                            )}
                          </span>
                          <span
                            className="text-ao-caption font-medium whitespace-nowrap shrink-0"
                            style={{ color: agent.installed ? statusMeta.color : '#64748B' }}
                          >
                            {agent.installed ? statusMeta.label : '未安装'}
                          </span>
                        </div>
                        <div className="mt-0.5 flex items-center justify-between gap-1 text-ao-caption font-mono-tabular text-ao-muted">
                          <span className="truncate">{shortModel}</span>
                          <span className="whitespace-nowrap shrink-0">{usedTokLabel}</span>
                        </div>
                      </div>
                    </button>
                  );
                }))}
              </div>
            </section>
          </div>

          {/* 展开态底部单行紧凑工具栏 */}
          <div className="h-9 pt-1.5 border-t border-ao-hairline flex items-center justify-between gap-1 shrink-0">
            <button
              type="button"
              data-testid="rail-cmd-palette-button"
              aria-label="打开全局快捷指令面板 (⌘K)"
              onClick={toggleCommandPalette}
              title="快捷指令面板 (⌘K)"
              className={`w-8 h-7 rounded-md flex items-center justify-center transition-colors cursor-pointer ${
                commandPaletteOpen
                  ? 'bg-ao-active text-ao-accent'
                  : 'text-ao-muted hover:text-ao-primary hover:bg-ao-hover'
              }`}
            >
              <Command className="w-3.5 h-3.5" />
            </button>

            <button
              type="button"
              data-testid="rail-relays-button"
              aria-label="打开本地中转网关配置"
              onClick={() => openSettings('relays')}
              title="本地中转网关 (Magpie / CC Switch)"
              className="w-8 h-7 rounded-md text-ao-muted hover:text-ao-primary hover:bg-ao-hover flex items-center justify-center transition-colors cursor-pointer"
            >
              <Network className="w-3.5 h-3.5" />
            </button>

            <button
              type="button"
              data-testid="rail-skills-button"
              aria-label="打开 Skill 技能库管理"
              onClick={() => openSettings('skills')}
              title="Skill 技能库管理"
              className="w-8 h-7 rounded-md text-ao-muted hover:text-ao-primary hover:bg-ao-hover flex items-center justify-center transition-colors cursor-pointer"
            >
              <Puzzle className="w-3.5 h-3.5" />
            </button>

            <button
              type="button"
              data-testid="rail-theme-button"
              aria-label="切换外观主题亮度"
              onClick={() => setThemeMode(NEXT_THEME[themeMode])}
              title={`${themeLabel} (${THEME_SHORT_LABEL[themeMode]})`}
              className="w-8 h-7 rounded-md text-ao-muted hover:text-ao-primary hover:bg-ao-hover flex items-center justify-center transition-colors cursor-pointer"
            >
              <ThemeIcon className="w-3.5 h-3.5" />
            </button>

            <button
              type="button"
              data-testid="rail-settings-button"
              aria-label="打开系统设置"
              onClick={() => openSettings('cli')}
              title="系统设置 (⌘,)"
              className="w-8 h-7 rounded-md text-ao-muted hover:text-ao-primary hover:bg-ao-hover flex items-center justify-center transition-colors cursor-pointer"
            >
              <Settings className="w-3.5 h-3.5" />
            </button>
          </div>
        </>
      ) : (
        <>
          {/* 收起态 (52px) 极窄原生图标导轨 */}
          <div className="flex flex-col gap-1.5 min-h-0 flex-1 w-full items-center">
            {/* 折叠态：展开入口置于新建会话正上方 */}
            {railExpandToggle}

            <button
              type="button"
              onClick={() => void createSession()}
              title="新建会话 (⌘⇧N)"
              aria-label="新建会话"
              className="w-8 h-8 rounded-lg bg-ao-surface hover:bg-ao-elevated border border-ao-hairline hover:border-ao-strong text-ao-primary flex items-center justify-center transition-colors cursor-pointer shrink-0"
            >
              <Plus className="w-4 h-4 text-ao-accent" />
            </button>

            <button
              type="button"
              data-testid="rail-history-button"
              aria-label="展开或收起历史会话与项目记忆"
              aria-expanded={historyDrawerOpen}
              onClick={() => setHistoryDrawerOpen(!historyDrawerOpen)}
              title={`历史会话 (${sessions.length}) 与项目记忆 (${memories.length})`}
              className={`w-8 h-8 rounded-lg flex items-center justify-center transition-colors cursor-pointer shrink-0 ${
                historyDrawerOpen
                  ? 'bg-ao-active text-ao-accent'
                  : 'text-ao-muted hover:text-ao-primary hover:bg-ao-hover'
              }`}
            >
              <History className="w-4 h-4" />
            </button>

            <div className="h-[1px] bg-ao-hairline shrink-0 w-6 my-0.5" />

            <span className="text-ao-caption font-medium text-ao-muted tracking-wide shrink-0">
              在岗
            </span>

            {/* 在岗智能体原生瓷砖列表（仅显示已安装/已配置成员） */}
            <div
              data-testid="rail-cli-slots"
              className="flex flex-col w-full min-h-0 flex-1 gap-2.5 items-center overflow-visible"
            >
              {visibleAgents.map((agent) => {
                const cliTheme = getCliTheme(agent.id || agent.name, agent.kind);
                const statusMeta = getAgentStatusMeta(agent.status);
                const isSupervisor = agent.id === supervisorId;
                const isSpinning =
                  agent.status === 'RUNNING' ||
                  agent.status === 'PLANNING' ||
                  agent.status === 'AWAITING_PLAN_APPROVAL';
                const isReworking = agent.status === 'REWORKING';
                const dotColor = isReworking
                  ? '#F97316'
                  : agent.installed && agent.status !== 'OFFLINE'
                    ? '#10B981'
                    : '#64748B';

                const activeModelId = agent.quota?.modelId || agent.modelId || 'default';
                const shortModel = formatShortModelName(activeModelId);
                const usedTokLabel = formatUsedTokensLabel(agent.quota?.usedTokens);

                return (
                  <div key={agent.id} className="relative group/slot">
                    <button
                      type="button"
                      data-testid={`rail-cli-slot-${agent.id}`}
                      aria-label={`点击插入 @${agent.name}`}
                      onClick={() => requestInsertMention(agent.name)}
                      className={`relative w-9 h-9 rounded-[10px] flex items-center justify-center transition-all duration-150 cursor-pointer hover:-translate-y-[1px] ${
                        !agent.installed ? 'opacity-45' : ''
                      }`}
                      style={getCliTileStyle(cliTheme, {
                        isSupervisor,
                        supervisorGapBg: 'var(--ao-bg-rail)',
                      })}
                    >
                      <CliBrandIcon
                        agentIdOrName={agent.id || agent.name}
                        kind={agent.kind}
                        size={20}
                        onTile
                      />

                      {/* 右上角实时状态呼吸灯 */}
                      <span
                        className="absolute -top-1 -right-1 w-3 h-3 rounded-full bg-ao-rail flex items-center justify-center"
                        aria-hidden="true"
                      >
                        {isSpinning ? (
                          <Loader2
                            className="w-2.5 h-2.5 animate-spin"
                            style={{ color: statusMeta.color }}
                          />
                        ) : (
                          <span
                            className="w-2 h-2 rounded-full"
                            style={{ backgroundColor: dotColor }}
                          />
                        )}
                      </span>
                    </button>

                    {/* Hover 右侧悬浮名片 */}
                    <div
                      role="tooltip"
                      className="pointer-events-none opacity-0 translate-x-1 group-hover/slot:opacity-100 group-hover/slot:translate-x-0 transition-all duration-150 absolute left-[46px] top-1/2 -translate-y-1/2 z-50 w-max max-w-[250px] px-3 py-2 rounded-lg bg-ao-surface border border-ao-strong shadow-ao-modal"
                    >
                      <div className="flex items-center gap-1.5">
                        <span className="text-ao-title font-semibold text-ao-primary whitespace-nowrap">
                          {agent.displayName}
                        </span>
                        {isSupervisor && <Crown className="w-3.5 h-3.5 text-ao-muted shrink-0" />}
                        <span className="text-ao-caption px-1 py-0.2 rounded font-mono-tabular uppercase bg-ao-hover text-ao-muted">
                          {cliTheme.badgeLabel}
                        </span>
                      </div>
                      <div className="mt-1 flex items-center gap-2 text-ao-body text-ao-muted whitespace-nowrap">
                        <span style={{ color: statusMeta.color }} className="font-medium">
                          ● {agent.installed ? statusMeta.label : '未安装'}
                        </span>
                        <span>·</span>
                        <span className="font-mono-tabular">{shortModel}</span>
                        <span>·</span>
                        <span className="font-mono-tabular">已用 {usedTokLabel}</span>
                      </div>
                      <div className="mt-0.5 text-ao-caption text-ao-muted font-mono-tabular">
                        点击插入 @{agent.name}
                      </div>
                    </div>
                  </div>
                );
              })}

              {uninstalledCliCount > 0 && (
                <button
                  type="button"
                  onClick={() => openSettings('cli')}
                  title={`另有 ${uninstalledCliCount} 款 CLI 可在设置中安装`}
                  aria-label="安装或管理更多 CLI"
                  className="w-8 h-8 rounded-[9px] border border-dashed border-ao-hairline hover:border-ao-strong text-ao-muted hover:text-ao-primary flex items-center justify-center transition-colors cursor-pointer"
                >
                  <Plus className="w-3.5 h-3.5" />
                </button>
              )}
            </div>
          </div>

          {/* 收起态底部轻量幽灵工具栏 */}
          <div className="flex flex-col gap-1 w-full shrink-0 pt-1.5 border-t border-ao-hairline items-center">
            <button
              type="button"
              data-testid="rail-cmd-palette-button"
              aria-label="打开全局快捷指令面板 (⌘K)"
              onClick={toggleCommandPalette}
              title="快捷指令面板 (⌘K)"
              className={`w-8 h-8 rounded-lg flex flex-col items-center justify-center transition-colors cursor-pointer ${
                commandPaletteOpen
                  ? 'bg-ao-active text-ao-accent'
                  : 'text-ao-muted hover:text-ao-primary hover:bg-ao-hover'
              }`}
            >
              <Command className="w-3.5 h-3.5" />
              <span className="text-ao-caption font-mono-tabular leading-none mt-0.5">⌘K</span>
            </button>

            <button
              type="button"
              data-testid="rail-relays-button"
              aria-label="打开本地中转网关配置"
              onClick={() => openSettings('relays')}
              title="本地中转网关 (Magpie / CC Switch)"
              className="w-8 h-8 rounded-lg text-ao-muted hover:text-ao-primary hover:bg-ao-hover flex items-center justify-center transition-colors cursor-pointer"
            >
              <Network className="w-4 h-4" />
            </button>

            <button
              type="button"
              data-testid="rail-skills-button"
              aria-label="打开 Skill 技能库管理"
              onClick={() => openSettings('skills')}
              title="Skill 技能库管理"
              className="w-8 h-8 rounded-lg text-ao-muted hover:text-ao-primary hover:bg-ao-hover flex items-center justify-center transition-colors cursor-pointer"
            >
              <Puzzle className="w-4 h-4" />
            </button>

            <button
              type="button"
              data-testid="rail-theme-button"
              aria-label="切换外观主题亮度"
              onClick={() => setThemeMode(NEXT_THEME[themeMode])}
              title={themeLabel}
              className="w-8 h-8 rounded-lg text-ao-muted hover:text-ao-primary hover:bg-ao-hover flex items-center justify-center transition-colors cursor-pointer"
            >
              <ThemeIcon className="w-4 h-4" />
            </button>

            <button
              type="button"
              data-testid="rail-settings-button"
              aria-label="打开系统设置"
              onClick={() => openSettings('cli')}
              title="系统设置 (⌘,)"
              className="w-8 h-8 rounded-lg text-ao-muted hover:text-ao-primary hover:bg-ao-hover flex items-center justify-center transition-colors cursor-pointer"
            >
              <Settings className="w-4 h-4" />
            </button>
          </div>
        </>
      )}
    </aside>
  );
};
