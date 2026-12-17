import { openProject } from './ProjectWorkbench';
import React, { useEffect, useMemo, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'framer-motion';
import {
  Box,
  ChevronDown,
  Columns2,
  Command,
  Crown,
  FolderGit2,
  FolderOpen,
  Network,
  PanelRightClose,
  PanelRightOpen,
  PictureInPicture2,
  RefreshCw,
  ShieldCheck,
  Square,
  Users,
} from 'lucide-react';
import { type ViewMode, useOfficeStore } from '../store/useOfficeStore';
import { SPRING_CONFIG, formatWorkspaceSegments, getAgentStatusMeta } from '../utils/format';
import { CliBrandIcon, getCliTheme, getCliTileStyle } from '../utils/cliTheme';
import { isElectronDesktop, pickWorkspaceDirectory } from '../utils/desktop';
import { groupThreadsIntoRuns } from '../utils/threadBatches';

const VIEW_MODE_TABS: ReadonlyArray<{
  key: ViewMode;
  label: string;
  Icon: React.ComponentType<{ className?: string }>;
}> = [
  { key: '2d', label: '2D 拓扑', Icon: Network },
  { key: '3d', label: '3D 办公室', Icon: Box },
  { key: 'list', label: '办公列表', Icon: Users },
  { key: 'split', label: '分屏', Icon: Columns2 },
];

/**
 * 顶部 40px 沉浸式桌面标题栏（预留 Electron 拖拽区与 macOS 交通灯安全区）：
 * - 左区：品牌图标 + 工作区上下文微胶囊 + 扫描刷新
 * - 中区：26px 精密工作台视图分段器（2D 拓扑 | 3D 办公室 | 办公列表 | 分屏）
 * - 右区：皇冠主控切换 + 方案确认开关 + 进度微轨 + 急停 + ⌘K + 监视栏开关(⌘J)
 */
export const TopBar: React.FC = () => {
  const activeSession = useOfficeStore((s) => s.activeSession);
  const agents = useOfficeStore((s) => s.agents);
  const threads = useOfficeStore((s) => s.threads);
  const workspacePath = useOfficeStore((s) => s.workspacePath);
  const viewMode = useOfficeStore((s) => s.viewMode);
  const stageFloatOpen = useOfficeStore((s) => s.stageFloatOpen);
  const stageDisplayMode = useOfficeStore((s) => s.stageDisplayMode);
  const inspectorOpen = useOfficeStore((s) => s.inspectorOpen);
  const scanningAgents = useOfficeStore((s) => s.scanningAgents);

  const toggleInspector = useOfficeStore((s) => s.toggleInspector);
  const toggleCommandPalette = useOfficeStore((s) => s.toggleCommandPalette);
  const setHistoryDrawerOpen = useOfficeStore((s) => s.setHistoryDrawerOpen);
  const scanAgents = useOfficeStore((s) => s.scanAgents);
  const stopAll = useOfficeStore((s) => s.stopAll);
  const toggleStageFloat = useOfficeStore((s) => s.toggleStageFloat);
  const updateActiveSession = useOfficeStore((s) => s.updateActiveSession);

  const inElectron = isElectronDesktop();
  const handlePickWorkspace = async () => {
    const dir = await pickWorkspaceDirectory();
    if (!dir) return;
    await openProject(dir);
  };

  // 皇冠主控 Command Palette 状态（向下弹出）
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [paletteHighlight, setPaletteHighlight] = useState(0);
  const paletteRef = useRef<HTMLDivElement | null>(null);

  const supervisorAgent = useMemo(() => {
    if (!activeSession) return agents.find((a) => a.isSupervisor) ?? agents[0];
    return (
      agents.find((a) => a.id === activeSession.supervisorAgentId) ??
      agents.find((a) => a.isSupervisor) ??
      agents[0]
    );
  }, [agents, activeSession]);

  const sortedAgents = useMemo(() => {
    return [...agents].sort((a, b) => Number(b.installed) - Number(a.installed));
  }, [agents]);

  useEffect(() => {
    if (!paletteOpen) return;
    const currentIdx = sortedAgents.findIndex((a) => a.id === supervisorAgent?.id);
    setPaletteHighlight(currentIdx >= 0 ? currentIdx : 0);

    const onPointerDown = (e: MouseEvent) => {
      if (paletteRef.current && !paletteRef.current.contains(e.target as Node)) {
        setPaletteOpen(false);
      }
    };
    window.addEventListener('mousedown', onPointerDown);
    return () => window.removeEventListener('mousedown', onPointerDown);
  }, [paletteOpen, sortedAgents, supervisorAgent?.id]);

  const handleSelectSupervisor = async (agentId: string) => {
    setPaletteOpen(false);
    if (!activeSession || activeSession.supervisorAgentId === agentId) return;
    await updateActiveSession({ supervisorAgentId: agentId });
  };

  const handlePaletteKeyDown = (e: React.KeyboardEvent) => {
    if (!paletteOpen || sortedAgents.length === 0) return;
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      setPaletteHighlight((i) => (i + 1) % sortedAgents.length);
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      setPaletteHighlight((i) => (i - 1 + sortedAgents.length) % sortedAgents.length);
    } else if (e.key === 'Enter') {
      e.preventDefault();
      const target = sortedAgents[paletteHighlight];
      if (target && target.installed) {
        void handleSelectSupervisor(target.id);
      }
    } else if (e.key === 'Escape') {
      e.preventDefault();
      setPaletteOpen(false);
    }
  };

  const currentBatchThreads = useMemo(() => {
    const batches = groupThreadsIntoRuns(threads);
    return batches[0]?.threads ?? [];
  }, [threads]);

  const receipt = useOfficeStore(s => s.deliveries.find(d => d.runId === currentBatchThreads[0]?.runId));
  const totalThreads = currentBatchThreads.length;
  const doneThreads = currentBatchThreads.filter((t) => t.status === 'DONE').length;
  const runningThreads = currentBatchThreads.filter((t) =>
    ['RUNNING', 'DISPATCHING', 'REVIEWING', 'REWORKING'].includes(t.status),
  ).length;

  const globalProgress = useMemo(() => {
    if (totalThreads === 0) return Math.round(activeSession?.progress ?? 0);
    const sum = currentBatchThreads.reduce(
      (acc, t) => acc + (t.status === 'DONE' ? 100 : t.progress),
      0,
    );
    return Math.round(sum / totalThreads);
  }, [activeSession?.progress, currentBatchThreads, totalThreads]);

  const fullPath = activeSession?.workspacePath || workspacePath || '当前工作区';
  const pathSegments = useMemo(() => formatWorkspaceSegments(fullPath), [fullPath]);
  const shortWorkspace =
    pathSegments.length >= 2
      ? `${pathSegments[pathSegments.length - 2]}/${pathSegments[pathSegments.length - 1]}`
      : pathSegments[0] || 'workspace';

  const showProgressRail =
    totalThreads > 0 || (activeSession && activeSession.planStatus !== 'IDLE');

  const requireApproval = activeSession?.requirePlanApproval ?? true;


  return (
    <header className="h-[44px] shrink-0 bg-ao-rail border-b border-ao-hairline ao-drag-region ao-macos-traffic-inset px-3 flex items-center justify-between gap-2 select-none relative z-40">
      {/* 左侧：几何品牌 Logo + 工作区路径微胶囊 + 扫描刷新 */}
      <div className="flex items-center gap-1.5 min-w-0 flex-1">
        <div className="ao-no-drag flex items-center gap-1.5 min-w-0">
          {/* AgentFlagship 旗舰工作站品牌 Logo */}
          <img
            src="/agentflagship-icon.png"
            alt="AgentFlagship"
            className="w-[21px] h-[21px] rounded-[5px] object-cover shrink-0"
          />
          <span className="text-ao-title font-semibold tracking-tight text-ao-primary shrink-0 hidden sm:inline">
            AgentFlagship
          </span>

          <button
            type="button"
            onClick={() => setHistoryDrawerOpen(true)}
            title={`${fullPath}（点击查看会话与项目记忆）`}
            className="hidden md:inline-flex items-center gap-1.5 h-[28px] px-2.5 ml-0.5 rounded-md  hover:bg-ao-hover border border-ao-hairline text-ao-body text-ao-secondary hover:text-ao-primary font-mono-tabular transition-colors min-w-0 max-w-[200px] xl:max-w-[240px] cursor-pointer"
          >
            <FolderGit2 className="w-3.5 h-3.5 text-ao-muted shrink-0" />
            <span className="truncate">{shortWorkspace}</span>
          </button>

          {inElectron && (
            <button
              type="button"
              data-testid="topbar-open-workspace-button"
              aria-label="打开本地项目目录"
              onClick={() => void handlePickWorkspace()}
              title="打开本地项目目录 (⌘O)"
              className="hidden md:inline-flex h-[28px] w-[28px] items-center justify-center rounded-md text-ao-muted hover:text-ao-primary hover:bg-ao-hover transition-colors shrink-0 cursor-pointer"
            >
              <FolderOpen className="w-3.5 h-3.5" />
            </button>
          )}
        </div>

        <button
          type="button"
          aria-label="重新扫描本地 CLI 智能体"
          onClick={() => void scanAgents()}
          disabled={scanningAgents}
          title="重新扫描本地 CLI 智能体"
          className="ao-no-drag h-[28px] w-[28px] shrink-0 flex items-center justify-center rounded-md text-ao-muted hover:text-ao-primary hover:bg-ao-hover transition-colors disabled:opacity-50 cursor-pointer"
        >
          <RefreshCw
            className={`w-3.5 h-3.5 ${scanningAgents ? 'animate-spin text-emerald-500' : ''}`}
          />
        </button>
      </div>

      {/* 中央：28px 精密工作台视图分段器 */}
      <div className="ao-no-drag flex items-center justify-center shrink-0">
        <div
          role="tablist"
          aria-label="工作台浮窗视图入口"
          className="h-[28px] p-0.5 rounded-lg bg-ao-canvas border border-ao-hairline flex items-center relative"
        >
          {VIEW_MODE_TABS.map((item) => {
            const active = stageFloatOpen && viewMode === item.key;
            const isFloating = active && stageDisplayMode === 'floating';
            const titleText = !stageFloatOpen
              ? `点击在侧边铺满显示「${item.label}」`
              : !active
                ? `切换至「${item.label}」`
                : isFloating
                  ? `再次点击关闭「${item.label}」浮窗`
                  : `再次点击将「${item.label}」弹出为可拉动浮窗`;
            return (
              <button
                key={item.key}
                role="tab"
                data-testid={`view-tab-${item.key}`}
                aria-selected={active}
                type="button"
                title={titleText}
                onClick={() => toggleStageFloat(item.key)}
                className={`relative px-2.5 h-full rounded-[5px] text-ao-body font-medium transition-colors z-10 cursor-pointer whitespace-nowrap flex items-center gap-1 ${
                  active ? 'text-ao-primary' : 'text-ao-muted hover:text-ao-secondary'
                }`}
              >
                {active && (
                  <motion.span
                    layoutId="view-mode-pill"
                    transition={SPRING_CONFIG}
                    className="absolute inset-0 bg-ao-surface border border-ao-hairline rounded-[5px] -z-10"
                  />
                )}
                <item.Icon className="w-3 h-3 shrink-0 opacity-80" />
                <span className="hidden lg:inline">{item.label}</span>
                {isFloating && (
                  <PictureInPicture2
                    className="w-2.5 h-2.5 text-sky-500 shrink-0"
                    aria-hidden="true"
                  />
                )}
              </button>
            );
          })}
        </div>
      </div>

      {/* 右侧：皇冠主控 + 方案确认 + 进度遥测 + 急停 + ⌘K + 停靠监视器 */}
      <div className="ao-no-drag flex items-center justify-end gap-1.5 flex-1 min-w-0">
        {/* 皇冠主控切换器 */}
        <div className="relative shrink-0" ref={paletteRef} onKeyDown={handlePaletteKeyDown}>
          <button
            type="button"
            data-testid="topbar-supervisor-trigger"
            aria-label="切换皇冠主控大脑"
            aria-expanded={paletteOpen}
            onClick={() => setPaletteOpen((v) => !v)}
            title="切换皇冠主控大脑 (MCP)"
            className={`h-[28px] px-2.5 rounded-md border flex items-center gap-1.5 text-ao-body transition-colors cursor-pointer ${
              paletteOpen
                ? 'bg-ao-active border-ao-strong text-ao-primary'
                : 'bg-ao-surface border-ao-hairline hover:border-ao-strong text-ao-primary'
            }`}
          >
            <Crown className="w-3.5 h-3.5 text-ao-muted shrink-0" />
            <CliBrandIcon
              agentIdOrName={supervisorAgent?.id || supervisorAgent?.name}
              kind={supervisorAgent?.kind}
              size={13}
              className="shrink-0"
            />
            <span className="font-medium truncate max-w-[96px] hidden md:inline">
              {supervisorAgent?.displayName ?? '未选择主控'}
            </span>
            <ChevronDown className="w-3.5 h-3.5 text-ao-muted shrink-0" />
          </button>

          <AnimatePresence>
            {paletteOpen && (
              <motion.div
                initial={{ opacity: 0, y: -4, scale: 0.98 }}
                animate={{ opacity: 1, y: 0, scale: 1 }}
                exit={{ opacity: 0, y: -4, scale: 0.98 }}
                transition={{ duration: 0.14 }}
                role="menu"
                aria-label="选择皇冠主控大脑"
                className="absolute right-0 top-[34px] w-[304px] bg-ao-surface border border-ao-hairline rounded-xl shadow-ao-modal overflow-hidden z-50"
              >
                <div className="px-3 py-2 border-b border-ao-hairline flex items-center justify-between text-ao-body text-ao-muted">
                  <span>皇冠主控大脑 (MCP 编排核心)</span>
                  <span className="font-mono-tabular">↑↓ ⏎</span>
                </div>

                <div className="max-h-[280px] overflow-y-auto py-1">
                  {sortedAgents.length === 0 ? (
                    <div className="px-3 py-4 text-center text-ao-body text-ao-muted">
                      未检测到可用 CLI 工具
                    </div>
                  ) : (
                    sortedAgents.map((agent, idx) => {
                      const statusMeta = getAgentStatusMeta(agent.status);
                      const cliMeta = getCliTheme(agent.id || agent.name, agent.kind);
                      const isCurrent = agent.id === supervisorAgent?.id;
                      const isHighlighted = idx === paletteHighlight;
                      return (
                        <button
                          key={agent.id}
                          type="button"
                          role="menuitemradio"
                          aria-checked={isCurrent}
                          disabled={!agent.installed}
                          onMouseEnter={() => setPaletteHighlight(idx)}
                          onClick={() => void handleSelectSupervisor(agent.id)}
                          className={`w-full px-3 py-2 flex items-center justify-between text-left text-ao-body transition-colors ${
                            isHighlighted ? 'bg-ao-active' : 'hover:bg-ao-hover'
                          } ${!agent.installed ? 'opacity-40 cursor-not-allowed' : 'cursor-pointer'}`}
                        >
                          <div className="flex items-center gap-2 min-w-0">
                            <span
                              className="w-5 h-5 rounded-[5px] flex items-center justify-center shrink-0"
                              style={getCliTileStyle(cliMeta)}
                            >
                              <CliBrandIcon
                                agentIdOrName={agent.id || agent.name}
                                kind={agent.kind}
                                size={12}
                                onTile
                              />
                            </span>
                            <span className="text-ao-primary truncate font-medium">
                              {agent.displayName}
                            </span>
                            {isCurrent && <Crown className="w-3 h-3 text-ao-muted shrink-0" />}
                          </div>
                          <div className="flex items-center gap-1.5 shrink-0">
                            <span
                              className="w-1.5 h-1.5 rounded-full"
                              title={statusMeta.label}
                              style={{ backgroundColor: statusMeta.color }}
                            />
                            {!agent.installed && (
                              <span className="text-ao-caption text-ao-muted">未安装</span>
                            )}
                          </div>
                        </button>
                      );
                    })
                  )}
                </div>
              </motion.div>
            )}
          </AnimatePresence>
        </div>

        {/* 方案确认门禁开关 */}
        <button
          type="button"
          data-testid="topbar-plan-approval-toggle"
          aria-label="切换方案确认门禁开关"
          aria-pressed={requireApproval}
          onClick={() => void updateActiveSession({ requirePlanApproval: !requireApproval })}
          title="切换主控规划后是否暂停等待人工确认"
          className="h-[28px] px-2.5 rounded-md bg-ao-surface hover:bg-ao-hover border border-ao-hairline flex items-center gap-1 text-ao-body transition-colors shrink-0 cursor-pointer"
        >
          <ShieldCheck className="w-3.5 h-3.5 shrink-0 text-ao-muted" />
          <span className="text-ao-muted hidden xl:inline">确认</span>
          <span
            className={
              requireApproval
                ? 'text-amber-600 dark:text-amber-300 font-medium font-mono-tabular'
                : 'text-emerald-600 dark:text-emerald-400 font-medium font-mono-tabular'
            }
          >
            {requireApproval ? 'ON' : 'OFF'}
          </span>
        </button>

        {/* 全局进度遥测与急停 */}
        {showProgressRail && (
          <div className="hidden xl:flex items-center gap-1.5 pl-0.5">
            <div className="w-[54px] h-[4px] bg-ao-elevated rounded-full overflow-hidden">
              <motion.div
                className="h-full rounded-full"
                style={{ backgroundColor: 'var(--ao-accent)' }}
                initial={false}
                animate={{ width: `${Math.min(100, Math.max(0, globalProgress))}%` }}
                transition={SPRING_CONFIG}
              />
            </div>
            <span className="text-ao-caption text-ao-secondary font-mono-tabular whitespace-nowrap">
              {receipt?.attention
                ? (receipt.integration === 'pending' ? '待合入' : '等我处理')
                : receipt?.review === 'waiting' && receipt.execution === 'returned' ? '待验收' : `${globalProgress}%`}
              {totalThreads > 0 && (
                <span className="text-ao-muted ml-0.5">
                  ({doneThreads}/{totalThreads})
                </span>
              )}
            </span>

            {(runningThreads > 0 || activeSession?.planStatus === 'EXECUTING') && (
              <button
                type="button"
                aria-label="终止当前会话运行中任务"
                onClick={() => void stopAll()}
                title="终止当前会话运行中任务"
                className="h-[24px] w-[24px] rounded bg-red-500/15 hover:bg-red-500/25 border border-red-500/35 text-red-600 dark:text-red-400 flex items-center justify-center transition-colors cursor-pointer"
              >
                <Square className="w-2.5 h-2.5 fill-current" />
              </button>
            )}
          </div>
        )}

        {/* ⌘K 全局指令快捷键幽灵胶囊 */}
        <button
          type="button"
          data-testid="topbar-cmd-palette-button"
          aria-label="打开全局快捷指令面板 (⌘K)"
          onClick={toggleCommandPalette}
          title="全局快捷指令面板 (⌘K)"
          className="hidden sm:flex h-[28px] px-2 rounded-md hover:bg-ao-hover border border-transparent hover:border-ao-hairline text-ao-body text-ao-muted hover:text-ao-primary items-center gap-1 font-mono-tabular transition-colors shrink-0 cursor-pointer"
        >
          <Command className="w-3.5 h-3.5" />
          <span>⌘K</span>
        </button>

        {/* 右侧工作栏展开/折叠按钮（实时终端与代码工作树） */}
        <button
          type="button"
          data-testid="topbar-inspector-toggle"
          aria-label="展开或折叠右侧工作栏（实时终端与代码工作树）"
          aria-expanded={inspectorOpen}
          onClick={toggleInspector}
          title={
            inspectorOpen
              ? '收起终端与监视栏 (⌘J)'
              : '展开终端与监视栏 (⌘J)'
          }
          className={`h-[28px] px-2 rounded-md flex items-center gap-1 text-ao-body transition-colors border cursor-pointer shrink-0 ${
            inspectorOpen
              ? 'bg-ao-active border-ao-hairline text-ao-primary'
              : 'bg-ao-surface border-ao-hairline text-ao-secondary hover:text-ao-primary hover:border-ao-strong'
          }`}
        >
          {runningThreads > 0 && (
            <span className="w-1.5 h-1.5 rounded-full bg-emerald-500 animate-pulse shrink-0" />
          )}
          {inspectorOpen ? (
            <PanelRightClose className="w-3.5 h-3.5" />
          ) : (
            <PanelRightOpen className="w-3.5 h-3.5 text-ao-muted" />
          )}
          {totalThreads > 0 && (
            <span className="text-ao-caption font-mono-tabular text-ao-muted">
              {totalThreads}
            </span>
          )}
        </button>
      </div>
    </header>
  );
};
