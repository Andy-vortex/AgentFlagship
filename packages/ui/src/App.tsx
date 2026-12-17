import { openProject, ProjectWorkbench } from './components/ProjectWorkbench';
import React, { useEffect, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'framer-motion';
import { AlertCircle, RefreshCw, X } from 'lucide-react';
import { AttachmentPreviewModal } from './components/AttachmentPreviewModal';
import { CommandPaletteModal } from './components/CommandPaletteModal';
import {
  DockedWorkspacePanel,
  FloatingWorkspaceWindow,
} from './components/FloatingWorkspaceWindow';
import { GroupChat } from './components/GroupChat';
import { HistoryDrawer } from './components/HistoryDrawer';
import { deferredPanel } from './components/DeferredPanel';
import { LeftRail } from './components/LeftRail';

import { TopBar } from './components/TopBar';
import { WorkStatusFooter } from './components/WorkStatusFooter';
import { useOfficeStore } from './store/useOfficeStore';
import {
  initDesktopEnvironment,
  isElectronDesktop,
  pickWorkspaceDirectory,
} from './utils/desktop';

const InspectorPane = deferredPanel('监视栏', () => import('./components/InspectorPane').then(m=>m.InspectorPane));
const SettingsModal = deferredPanel('设置', () => import('./components/SettingsModal').then(m=>m.SettingsModal));

// Keep the settings shell mounted after first use so its exit animation and state survive.
function OnDemandSettings() {
  const open = useOfficeStore(s=>s.settingsModalOpen);
  const [requested,setRequested] = useState(false);
  useEffect(()=>{ if (open) setRequested(true); },[open]);
  return open || requested ? <SettingsModal /> : null;
}

/**
 * AgentOffice 桌面驾驶舱主布局：
 * - TopBar (40px)：沉浸式桌面标题栏（安全区 + 拖拽区）+ 按需浮窗入口 + 皇冠主控 + ⌘K + 监视栏
 * - 主工作区：
 *   1. LeftRail (52px / 244px)：⌘B 可折叠 IDE 双模式侧栏（会话切换 + 在岗 CLI 原生瓷砖 + 紧凑工具底条）
 *   2. CenterCockpitColumn：纯净全高主聊天窗口（主 Agent 对话与工作任务反馈）
 *   3. DockedTelemetryInspector：按需停靠右侧实时终端与代码监视栏（⌘J，支持调宽）
 * - FloatingWorkspaceWindow：可拖动、随时关闭的工作台与办公室多视图浮窗
 * - WorkStatusFooter (26px)：极简 IDE 底部状态栏（MCP 心跳 + 各 Agent 模型与用量遥测）
 */
const LEFT_RAIL_AUTO_COLLAPSE_WIDTH = 1280;
const LEFT_RAIL_DOCKED_STAGE_COLLAPSE_WIDTH = 1440;
const INSPECTOR_DOCK_MIN_WIDTH = 1440;
const MIN_CENTER_CHAT_WIDTH = 560;

export const App: React.FC = () => {
  const activeId = useOfficeStore(s => s.activeSession?.id);
  const bootstrapped = useOfficeStore((s) => s.bootstrapped);
  const loading = useOfficeStore((s) => s.loading);
  const inspectorOpen = useOfficeStore((s) => s.inspectorOpen);
  const inspectorWidthPx = useOfficeStore((s) => s.inspectorWidthPx);
  const leftRailExpanded = useOfficeStore((s) => s.leftRailExpanded);
  const stageFloatOpen = useOfficeStore((s) => s.stageFloatOpen);
  const stageDisplayMode = useOfficeStore((s) => s.stageDisplayMode);
  const errorBanner = useOfficeStore((s) => s.errorBanner);

  const bootstrap = useOfficeStore((s) => s.bootstrap);
  const clearError = useOfficeStore((s) => s.clearError);
  const syncSystemTheme = useOfficeStore((s) => s.syncSystemTheme);
  const closeStageFloat = useOfficeStore((s) => s.closeStageFloat);
  const setInspectorOpen = useOfficeStore((s) => s.setInspectorOpen);
  const setInspectorWidthPx = useOfficeStore((s) => s.setInspectorWidthPx);
  const setLeftRailExpanded = useOfficeStore((s) => s.setLeftRailExpanded);
  const setCommandPaletteOpen = useOfficeStore((s) => s.setCommandPaletteOpen);
  const toggleCommandPalette = useOfficeStore((s) => s.toggleCommandPalette);
  const toggleLeftRail = useOfficeStore((s) => s.toggleLeftRail);
  const toggleInspector = useOfficeStore((s) => s.toggleInspector);
  const openSettings = useOfficeStore((s) => s.openSettings);
  const createSession = useOfficeStore((s) => s.createSession);

  const [resizingInspector, setResizingInspector] = useState(false);
  const [viewportWidth, setViewportWidth] = useState<number>(() =>
    typeof window !== 'undefined' ? window.innerWidth : 1440,
  );
  const autoCollapsedLeftRailRef = useRef(false);
  const prevShouldAutoCollapseRef = useRef<boolean | null>(null);

  const isStageDocked = stageFloatOpen && stageDisplayMode === 'docked';
  const shouldAutoCollapseLeftRail =
    viewportWidth < LEFT_RAIL_AUTO_COLLAPSE_WIDTH ||
    (isStageDocked && viewportWidth < LEFT_RAIL_DOCKED_STAGE_COLLAPSE_WIDTH);

  // 右侧监视栏停靠预算：仅在超宽屏、未开启侧边停靠工作台且中央聊天列至少保留 560px 时停靠，其余情况自动降级为滑出抽屉
  const leftRailOccupiedPx = leftRailExpanded && viewportWidth >= 768 ? 260 : 52;
  const canDockInspector =
    viewportWidth >= INSPECTOR_DOCK_MIN_WIDTH &&
    !isStageDocked &&
    viewportWidth - leftRailOccupiedPx - inspectorWidthPx >= MIN_CENTER_CHAT_WIDTH;
  const isMobileLeftRailOverlay = viewportWidth < 768 && leftRailExpanded;

  useEffect(() => {
    initDesktopEnvironment();
  }, []);

  useEffect(() => {
    const unsubscribe = window.agentOfficeDesktop?.onMenuAction?.((action) => {
      if (action === 'new-session') {
        void createSession();
      } else if (action === 'open-workspace') {
        void (async () => {
          const dir = await pickWorkspaceDirectory();
          if (!dir) return;
          await openProject(dir);
        })();
      } else if (action === 'open-settings') {
        openSettings('cli');
      } else if (action === 'toggle-sidebar') {
        toggleLeftRail();
      } else if (action === 'toggle-inspector') {
        toggleInspector();
      } else if (action === 'command-palette') {
        toggleCommandPalette();
      }
    });
    return () => {
      unsubscribe?.();
    };
  }, [
    createSession,
    openSettings,
    toggleCommandPalette,
    toggleInspector,
    toggleLeftRail,
  ]);

  useEffect(() => {
    void bootstrap();
  }, [bootstrap]);

  // 实时监听窗口尺寸，用于驱动左侧栏自动收起与右侧监视栏抽屉降级
  useEffect(() => {
    const onResize = () => setViewportWidth(window.innerWidth);
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, []);

  // 自适应收起/恢复左侧栏：进入中小视口或停靠工作台挤压区时自动收起，不覆盖用户宽屏偏好；拉宽后自动恢复
  useEffect(() => {
    const prev = prevShouldAutoCollapseRef.current;
    prevShouldAutoCollapseRef.current = shouldAutoCollapseLeftRail;

    if (shouldAutoCollapseLeftRail) {
      if (prev !== true && useOfficeStore.getState().leftRailExpanded) {
        autoCollapsedLeftRailRef.current = true;
        setLeftRailExpanded(false, false);
      }
      return;
    }

    if (prev === true && autoCollapsedLeftRailRef.current) {
      autoCollapsedLeftRailRef.current = false;
      let savedPref: string | null;
      try {
        savedPref = window.localStorage.getItem('ao.leftRail.expanded');
      } catch {
        savedPref = null;
      }
      if (savedPref !== 'false') {
        setLeftRailExpanded(true, false);
      }
    }
  }, [shouldAutoCollapseLeftRail, setLeftRailExpanded]);

  // 实时监听系统深浅色切换（跟随系统模式）
  useEffect(() => {
    syncSystemTheme();
    if (!window.matchMedia) return;
    const media = window.matchMedia('(prefers-color-scheme: dark)');
    const onChange = () => syncSystemTheme();
    media.addEventListener('change', onChange);
    return () => media.removeEventListener('change', onChange);
  }, [syncSystemTheme]);

  // 全局 IDE 快捷键：⌘K 指令面板、⌘B 左侧栏、⌘J 右侧监视栏、⌘, 设置、⌘⇧N (或桌面端 ⌘N) 新建会话、Esc 收起浮层
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.isComposing) return;
      const mod = e.metaKey || e.ctrlKey;
      const keyLower = e.key.toLowerCase();

      if (mod && !e.altKey) {
        if (keyLower === 'k') {
          e.preventDefault();
          toggleCommandPalette();
          return;
        }
        if (keyLower === 'b' && !e.shiftKey) {
          e.preventDefault();
          toggleLeftRail();
          return;
        }
        if (keyLower === 'j' && !e.shiftKey) {
          e.preventDefault();
          toggleInspector();
          return;
        }
        if (e.key === ',') {
          e.preventDefault();
          openSettings('cli');
          return;
        }
        if (keyLower === 'n' && (e.shiftKey || isElectronDesktop())) {
          e.preventDefault();
          void createSession();
          return;
        }
      }

      if (e.key !== 'Escape') return;
      // A card or panel that closes itself on Escape (3D office) keeps the workspace open.
      if (e.target instanceof Element && e.target.closest('[data-handles-escape]')) return;
      const {
        commandPaletteOpen,
        previewAttachment,
        settingsModalOpen,
        stageFloatOpen,
        historyDrawerOpen,
        inspectorOpen: isOpen,
      } = useOfficeStore.getState();

      if (commandPaletteOpen) {
        e.stopPropagation();
        setCommandPaletteOpen(false);
        return;
      }
      if (stageFloatOpen && !previewAttachment && !settingsModalOpen) {
        e.stopPropagation();
        closeStageFloat();
        return;
      }
      if (!previewAttachment && !settingsModalOpen && !historyDrawerOpen && isOpen) {
        setInspectorOpen(false);
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [
    closeStageFloat,
    createSession,
    openSettings,
    setCommandPaletteOpen,
    setInspectorOpen,
    toggleCommandPalette,
    toggleInspector,
    toggleLeftRail,
  ]);

  // 左右拖拽调整右侧停靠监视栏宽度
  const handleStartResizeInspector = (e: React.PointerEvent<HTMLDivElement>) => {
    e.preventDefault();
    const startX = e.clientX;
    const startW = useOfficeStore.getState().inspectorWidthPx;
    setResizingInspector(true);

    const onPointerMove = (moveEvent: PointerEvent) => {
      const delta = startX - moveEvent.clientX;
      setInspectorWidthPx(startW + delta);
    };

    const onPointerUp = () => {
      setResizingInspector(false);
      window.removeEventListener('pointermove', onPointerMove);
      window.removeEventListener('pointerup', onPointerUp);
    };

    window.addEventListener('pointermove', onPointerMove);
    window.addEventListener('pointerup', onPointerUp);
  };

  return (
    <div className="h-screen w-screen flex flex-col bg-ao-canvas text-ao-primary overflow-hidden">
      {/* 顶部 52px 精密遥测指挥栏 */}
      <TopBar />
      {bootstrapped && <ProjectWorkbench />}

      {/* 极简系统错误 / 连接提示横幅 */}
      {errorBanner && (
        <div className="shrink-0 px-4 py-1.5 bg-red-500/10 border-b border-red-500/25 flex items-center justify-between gap-2 text-[12px] text-red-600 dark:text-red-300">
          <div className="flex items-center gap-2 min-w-0">
            <AlertCircle className="w-3.5 h-3.5 shrink-0" />
            <span className="truncate">{errorBanner}</span>
          </div>
          <div className="flex items-center gap-2 shrink-0">
            {!bootstrapped && (
              <button
                type="button"
                onClick={() => void bootstrap()}
                className="h-5 px-2 rounded bg-red-500/20 hover:bg-red-500/30 text-[11px] flex items-center gap-1 cursor-pointer"
              >
                <RefreshCw className="w-3 h-3" />
                <span>重连内核</span>
              </button>
            )}
            <button
              type="button"
              aria-label="关闭错误提示"
              onClick={clearError}
              className="p-0.5 text-red-500 hover:text-red-700 dark:text-red-400 dark:hover:text-red-200 cursor-pointer"
            >
              <X className="w-3.5 h-3.5" />
            </button>
          </div>
        </div>
      )}

      {/* 主工作区 */}
      {!bootstrapped && loading ? (
        <div className="flex-1 flex items-center justify-center bg-ao-canvas">
          <div className="flex items-center gap-2.5 px-4 py-2 rounded-md bg-ao-surface border border-ao-hairline text-[12px] text-ao-muted font-mono-tabular shadow-ao-card">
            <RefreshCw className="w-3.5 h-3.5 animate-spin text-emerald-500" />
            <span>正在连接 AgentFlagship 调度内核并恢复工作现场...</span>
          </div>
        </div>
      ) : (
        <main className="relative flex-1 min-h-0 flex overflow-hidden">
          {/* 1. 左侧可折叠空间导轨（极窄屏展开时作为浮层抽屉覆盖，避免挤压主聊天窗） */}
          {isMobileLeftRailOverlay && (
            <div
              aria-hidden="true"
              onClick={() => setLeftRailExpanded(false, false)}
              className="absolute inset-0 z-30 bg-black/25 dark:bg-black/40 backdrop-blur-[1px]"
            />
          )}
          <LeftRail />

          {/* 2. 中央主作业区：全高纯净主聊天窗（主 Agent 对话与工作任务反馈） */}
          <div
            data-testid="center-cockpit-column"
            className="flex-1 min-w-0 flex flex-col overflow-hidden bg-ao-canvas"
          >
            <GroupChat key={activeId} />
          </div>

          {/* 2.5. 按需侧边铺满工作台（首次点击顶栏视图时在此自适应铺满，二次点击可拉出为独立浮窗） */}
          <DockedWorkspacePanel />

          {/* 3. 右侧停靠式遥测与代码监视栏（超宽屏且空间充足时停靠；中小屏或空间不足时自动降级为滑出抽屉） */}
          {canDockInspector ? (
            inspectorOpen && (
              <aside
                data-testid="docked-telemetry-inspector"
                data-mode="docked"
                style={{ width: `${inspectorWidthPx}px` }}
                className={`relative shrink-0 h-full bg-ao-surface border-l border-ao-hairline flex flex-col min-h-0 ${
                  resizingInspector ? '' : 'transition-[width] duration-200 ease-out'
                }`}
              >
                {/* 左侧宽度拖拽条 */}
                <div
                  role="separator"
                  aria-orientation="vertical"
                  aria-label="拖动调整右侧监视停靠栏宽度"
                  onPointerDown={handleStartResizeInspector}
                  onDoubleClick={() => setInspectorWidthPx(460)}
                  title="左右拖动调整监视栏宽度（双击恢复 460px）"
                  className="absolute top-0 bottom-0 -left-[3px] w-[6px] cursor-col-resize z-20 hover:bg-ao-active transition-colors"
                />
                <InspectorPane />
              </aside>
            )
          ) : (
            <AnimatePresence>
              {inspectorOpen && (
                <>
                  <motion.div
                    key="inspector-drawer-backdrop"
                    data-testid="inspector-drawer-backdrop"
                    initial={{ opacity: 0 }}
                    animate={{ opacity: 1 }}
                    exit={{ opacity: 0 }}
                    transition={{ duration: 0.16 }}
                    onClick={() => setInspectorOpen(false)}
                    className="absolute inset-0 z-30 bg-black/20 dark:bg-black/35 backdrop-blur-[1px]"
                  />
                  <motion.aside
                    key="inspector-drawer"
                    data-testid="docked-telemetry-inspector"
                    data-mode="drawer"
                    initial={{ x: 540, opacity: 0.6 }}
                    animate={{ x: 0, opacity: 1 }}
                    exit={{ x: 540, opacity: 0 }}
                    transition={{ duration: 0.18, ease: [0.22, 1, 0.36, 1] }}
                    style={{
                      width: `${Math.min(inspectorWidthPx, Math.max(320, viewportWidth - 48))}px`,
                    }}
                    className="absolute top-0 right-0 bottom-0 z-40 max-w-[94vw] bg-ao-glass backdrop-blur-md border-l border-ao-hairline shadow-ao-drawer flex flex-col min-h-0"
                  >
                    <InspectorPane />
                  </motion.aside>
                </>
              )}
            </AnimatePresence>
          )}
        </main>
      )}

      {/* 工作窗口底部：各 Agent 当前使用模型与剩余额度精密状态栏 */}
      <WorkStatusFooter />

      {/* 按需弹出浮窗：2D 拓扑路由 / 3D 办公室 / 完整办公列表 / 分屏协同 */}
      <FloatingWorkspaceWindow />

      {/* 全局指令面板、抽屉与精密模态框 */}
      <CommandPaletteModal />
      <HistoryDrawer />
      <OnDemandSettings />
      <AttachmentPreviewModal />
    </div>
  );
};

export default App;
