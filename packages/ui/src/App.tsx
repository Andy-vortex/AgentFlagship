import React, { useEffect, useRef, useState } from 'react';
import { RefreshCw } from 'lucide-react';
import { useAppShortcuts } from './components/appShortcuts.ts';
import { GroupChat } from './components/GroupChat';
import { Dialog } from './components/Dialog';
import { ErrorBanner } from './components/ErrorBanner';
import { UndoDeleteToast } from './components/UndoDeleteToast';
import { DeleteConversationDialog } from './components/DeleteConversationDialog';
import { deferredPanel } from './components/DeferredPanel';
import { LeftRail } from './components/LeftRail';
import { hasOpenDialog } from './components/dialogLogic.ts';
import { isNewPress } from './components/heldKeys.ts';
import { separatorWidthForKey, type SeparatorRange } from './components/separatorKeys.ts';
import { useProfilePanel } from './components/world/memberProfileEntry.ts';
import { PayrollToasts } from './components/world/PayrollToasts';

import { TopBar } from './components/TopBar';
import { useOfficeStore } from './store/useOfficeStore';
import {
  initDesktopEnvironment,
  pickWorkspaceDirectory,
} from './utils/desktop';
import {
  dockedStageWidthPx,
  inspectorDrawerLayout,
  shouldAutoCollapseLeftRail as computeAutoCollapseLeftRail,
} from './utils/layoutBounds.ts';
import { useWorldSync } from './world/hooks';
import { useLocalFolders } from './localFolder';

const InspectorPane = deferredPanel('过程', () => import('./components/InspectorPane').then(m=>m.InspectorPane));
const SettingsModal = deferredPanel('设置', () => import('./components/SettingsModal').then(m=>m.SettingsModal));
const CommandPaletteModal = deferredPanel('指令面板', () => import('./components/CommandPaletteModal').then(m=>m.CommandPaletteModal));
const HistoryDrawer = deferredPanel('历史记录', () => import('./components/HistoryDrawer').then(m=>m.HistoryDrawer));
const LocalFolderDialog = deferredPanel('本地文件夹', () => import('./components/LocalFolderDialog').then(m=>m.LocalFolderDialog));
const AttachmentPreviewModal = deferredPanel('附件预览', () => import('./components/AttachmentPreviewModal').then(m=>m.AttachmentPreviewModal));
const MemberProfileHost = deferredPanel('成员资料', () => import('./components/world/MemberProfilePanel').then(m=>m.MemberProfileHost));
const DockedWorkspacePanel = deferredPanel('工作台', () => import('./components/FloatingWorkspaceWindow').then(m=>m.DockedWorkspacePanel));
const FloatingWorkspaceWindow = deferredPanel('工作台', () => import('./components/FloatingWorkspaceWindow').then(m=>m.FloatingWorkspaceWindow));

// Keep deferred dialog shells mounted after first use so exit animations and focus restoration survive.
function OnDemandSettings() {
  const open = useOfficeStore(s=>s.settingsModalOpen);
  const [requested,setRequested] = useState(false);
  if (open && !requested) setRequested(true);
  return open || requested ? <SettingsModal /> : null;
}

function OnDemandCommandPalette() {
  const open = useOfficeStore(s => s.commandPaletteOpen);
  const [requested, setRequested] = useState(false);
  if (open && !requested) setRequested(true);
  return open || requested ? <CommandPaletteModal /> : null;
}

function OnDemandHistoryDrawer() {
  const open = useOfficeStore(s => s.historyDrawerOpen);
  const [requested, setRequested] = useState(false);
  if (open && !requested) setRequested(true);
  return open || requested ? <HistoryDrawer /> : null;
}

function OnDemandLocalFolderDialog() {
  const flow = useLocalFolders(s => s.flow);
  const connected = useOfficeStore(s => s.wsStatus === 'connected');
  const [requested, setRequested] = useState(false);
  useEffect(() => {
    // Keep the project list fresh across reconnects even before the folder dialog is opened.
    if (connected) void useLocalFolders.getState().load().catch(() => {});
  }, [connected]);
  if (flow && !requested) setRequested(true);
  return flow || requested ? <LocalFolderDialog /> : null;
}

function OnDemandAttachmentPreview() {
  const open = useOfficeStore(s => Boolean(s.previewAttachment));
  const [requested, setRequested] = useState(false);
  if (open && !requested) setRequested(true);
  return open || requested ? <AttachmentPreviewModal /> : null;
}

function OnDemandMemberProfile() {
  const open = useProfilePanel(s => Boolean(s.agentId));
  const [requested, setRequested] = useState(false);
  if (open && !requested) setRequested(true);
  return open || requested ? <MemberProfileHost /> : null;
}

function OnDemandDockedWorkspace() {
  const open = useOfficeStore(s => s.stageFloatOpen && s.stageDisplayMode === 'docked');
  const [requested, setRequested] = useState(false);
  if (open && !requested) setRequested(true);
  return open || requested ? <DockedWorkspacePanel /> : null;
}

function OnDemandFloatingWorkspace() {
  const open = useOfficeStore(s => s.stageFloatOpen && s.stageDisplayMode === 'floating');
  const [requested, setRequested] = useState(false);
  if (open && !requested) setRequested(true);
  return open || requested ? <FloatingWorkspaceWindow /> : null;
}

/**
 * 主界面布局：
 * - TopBar：标题栏，只放项目
 * - 左侧栏：你的团队（每人一句话说在干什么）+ 对话列表，⌘B 收起
 * - 中间：和团队的对话（标题、消息、此刻在做的事、输入框）
 * - 右侧：看过程（终端输出与改动的代码），⌘J 打开；窄窗口时变成抽屉
 * - 流程、办公室、名单、分屏可以铺在侧边或变成小窗
 */
const INSPECTOR_DOCK_MIN_WIDTH = 1440;
const MIN_CENTER_CHAT_WIDTH = 560;
/** The docked inspector's width limits (the store clamps to the same range) and the width Enter restores. */
const INSPECTOR_RESIZE: SeparatorRange = { min: 360, max: 620, reset: 460, panel: 'right' };

/** The desktop's folder picker, then the same check as everywhere a folder is picked. */
const openWorkspace = async () => {
  const dir = await pickWorkspaceDirectory();
  if (!dir) return;
  await useLocalFolders.getState().pick(dir);
};

export const App: React.FC = () => {
  const activeId = useOfficeStore(s => s.activeSession?.id);
  const bootstrapped = useOfficeStore((s) => s.bootstrapped);
  const loading = useOfficeStore((s) => s.loading);
  const inspectorOpen = useOfficeStore((s) => s.inspectorOpen);
  const inspectorWidthPx = useOfficeStore((s) => s.inspectorWidthPx);
  const leftRailExpanded = useOfficeStore((s) => s.leftRailExpanded);
  const stageFloatOpen = useOfficeStore((s) => s.stageFloatOpen);
  const stageDisplayMode = useOfficeStore((s) => s.stageDisplayMode);
  const stageDockedWidthPercent = useOfficeStore((s) => s.stageDockedWidthPercent);
  const wsStatus = useOfficeStore((s) => s.wsStatus);

  const bootstrap = useOfficeStore((s) => s.bootstrap);
  const syncSystemTheme = useOfficeStore((s) => s.syncSystemTheme);
  const closeStageFloat = useOfficeStore((s) => s.closeStageFloat);
  const setInspectorOpen = useOfficeStore((s) => s.setInspectorOpen);
  const setInspectorWidthPx = useOfficeStore((s) => s.setInspectorWidthPx);
  const setLeftRailExpanded = useOfficeStore((s) => s.setLeftRailExpanded);

  // The small world's data: loaded here once for the whole app (main.tsx mounts App only after the
  // kernel session is set) and fetched again after a WebSocket reconnect. The only place that calls
  // it; the world panels (profile, wallet, ledger, shop) read the store. test/world-name.test.ts checks.
  useWorldSync();

  const [resizingInspector, setResizingInspector] = useState(false);
  const [viewportWidth, setViewportWidth] = useState<number>(() =>
    typeof window !== 'undefined' ? window.innerWidth : 1440,
  );
  const autoCollapsedLeftRailRef = useRef(false);
  const prevShouldAutoCollapseRef = useRef<boolean | null>(null);

  const isStageDocked = stageFloatOpen && stageDisplayMode === 'docked';
  const shouldAutoCollapseLeftRail = computeAutoCollapseLeftRail(
    viewportWidth,
    isStageDocked,
    stageDockedWidthPercent,
  );

  // 右侧监视栏停靠预算：仅在超宽屏、未开启侧边停靠工作台且中央聊天列至少保留 560px 时停靠，其余情况自动降级为滑出抽屉
  const leftRailOccupiedPx = leftRailExpanded && viewportWidth >= 768 ? 260 : 52;
  const canDockInspector =
    viewportWidth >= INSPECTOR_DOCK_MIN_WIDTH &&
    !isStageDocked &&
    viewportWidth - leftRailOccupiedPx - inspectorWidthPx >= MIN_CENTER_CHAT_WIDTH;
  const drawerLayout = inspectorDrawerLayout({
    viewportWidth,
    inspectorWidthPx,
    stageDocked: isStageDocked,
    stageWidthPx: isStageDocked ? dockedStageWidthPx(viewportWidth, stageDockedWidthPercent) : null,
  });
  const isMobileLeftRailOverlay = viewportWidth < 768 && leftRailExpanded;

  useEffect(() => {
    initDesktopEnvironment();
  }, []);

  useAppShortcuts(() => void openWorkspace());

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

  // Esc 收起浮层，按一下收一层；其余全局快捷键在 components/appShortcuts.ts
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.isComposing || e.key !== 'Escape' || !isNewPress(e)) return;
      // A card or panel that closes itself on Escape (3D office) keeps the workspace open.
      if (e.target instanceof Element && e.target.closest('[data-handles-escape]')) return;
      // A dialog or drawer is open (command palette, settings, history, attachment preview): Escape is
      // its to take, and it closes only that one (components/Dialog.tsx). The floating workspace and
      // the side panel underneath stay as they are.
      if (hasOpenDialog()) return;
      const { stageFloatOpen, inspectorOpen: isOpen } = useOfficeStore.getState();

      if (stageFloatOpen) {
        e.stopPropagation();
        closeStageFloat();
        return;
      }
      if (isOpen) {
        setInspectorOpen(false);
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [closeStageFloat, setInspectorOpen]);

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
    // data-kernel-status：与内核的连接状态，供端到端脚本判断「已连上」，不依赖界面文案
    <div data-testid="app-shell" data-kernel-status={wsStatus} className="h-screen w-screen flex flex-col bg-ao-canvas text-ao-primary overflow-hidden">
      <TopBar />

      {/* 错误提示：哪个操作没成、为什么、能做什么；可展开原始信息、复制、关闭 */}
      <ErrorBanner />

      {/* 主工作区 */}
      {!bootstrapped && loading ? (
        <div className="flex-1 flex items-center justify-center ao-canvas">
          <div role="status" className="flex items-center gap-2 text-ao-body text-ao-muted">
            <RefreshCw className="w-3.5 h-3.5 animate-spin" aria-hidden="true" />
            <span>正在连上本地服务，马上就好</span>
          </div>
        </div>
      ) : (
        <main className="relative flex-1 min-h-0 flex overflow-hidden">
          {/* 1. 左侧可折叠空间导轨（极窄屏展开时作为浮层抽屉覆盖，避免挤压主聊天窗） */}
          {isMobileLeftRailOverlay && (
            <div
              aria-hidden="true"
              onClick={() => setLeftRailExpanded(false, false)}
              className="absolute inset-0 z-30 ao-dim"
            />
          )}
          <LeftRail />

          {/* 2. 中央主作业区：全高纯净主聊天窗（主 Agent 对话与工作任务反馈） */}
          <div
            data-testid="center-cockpit-column"
            className="flex-1 min-w-0 flex flex-col overflow-hidden ao-canvas"
          >
            <GroupChat key={activeId} />
          </div>

          {/* 2.5. 按需侧边铺满工作台（首次点击顶栏视图时在此自适应铺满，二次点击可拉出为独立浮窗） */}
          <OnDemandDockedWorkspace />

          {/* 3. 右侧停靠式遥测与代码监视栏（超宽屏且空间充足时停靠；中小屏或空间不足时自动降级为滑出抽屉） */}
          {canDockInspector ? (
            inspectorOpen && (
              <aside
                data-testid="docked-telemetry-inspector"
                data-mode="docked"
                style={{ width: `${inspectorWidthPx}px` }}
                className={`relative shrink-0 h-full bg-ao-surface border-l border-ao-hairline flex flex-col min-h-0 ${
                  resizingInspector ? '' : 'transition-[width] duration-ao-base ease-ao'
                }`}
              >
                {/* 左侧宽度拖拽条：鼠标拖动，或者聚焦后用 ← → 调（Shift 走得快），Home/End 到最窄/最宽，回车恢复默认 */}
                {/* A focusable separator is a widget in ARIA (the window-splitter pattern); jsx-a11y still counts
                    separator as non-interactive, so its tabindex rule is switched off for this one element. */}
                <div
                  role="separator"
                  // eslint-disable-next-line jsx-a11y/no-noninteractive-tabindex
                  tabIndex={0}
                  aria-orientation="vertical"
                  aria-label="调整右侧过程栏的宽度"
                  aria-valuemin={INSPECTOR_RESIZE.min}
                  aria-valuemax={INSPECTOR_RESIZE.max}
                  aria-valuenow={inspectorWidthPx}
                  aria-valuetext={`${inspectorWidthPx} 像素宽`}
                  data-testid="inspector-resize-handle"
                  onPointerDown={handleStartResizeInspector}
                  onDoubleClick={() => setInspectorWidthPx(INSPECTOR_RESIZE.reset)}
                  onKeyDown={(e) => {
                    const next = separatorWidthForKey(e.key, e.shiftKey, inspectorWidthPx, INSPECTOR_RESIZE);
                    if (next === null) return;
                    e.preventDefault();
                    setInspectorWidthPx(next);
                  }}
                  title="左右拖动调整宽度（双击恢复 460px）；聚焦后也可以用 ← → 调整，回车恢复"
                  className="absolute top-0 bottom-0 -left-[3px] w-[6px] cursor-col-resize z-20 hover:bg-ao-active focus-visible:bg-ao-active transition-colors"
                />
                <InspectorPane />
              </aside>
            )
          ) : (
            // Narrow windows: the process pane is a drawer over the page, a real dialog (components/Dialog.tsx):
            // focus moves in, Tab stays inside, Esc, Ctrl+J, the pane's own close button or a click outside
            // close it, and focus goes back to the control that opened it (the header's 「过程」 button).
            <Dialog
              open={inspectorOpen}
              onClose={() => setInspectorOpen(false)}
              title="过程：终端输出和改动的代码"
              placement="right"
              as="aside"
              testId="docked-telemetry-inspector"
              layerClassName={isStageDocked ? 'z-40 top-[82px]' : 'z-40 top-10'}
              backdropClassName="ao-dim"
              className="h-full max-w-[94vw] bg-ao-surface border-l border-ao-hairline shadow-ao-drawer flex flex-col min-h-0"
            >
              <div data-mode="drawer" style={{ width: `${drawerLayout.drawerWidth}px` }} className="max-w-full h-full flex flex-col min-h-0">
                <InspectorPane />
              </div>
            </Dialog>
          )}
        </main>
      )}

      {/* 按需弹出浮窗：2D 拓扑路由 / 3D 办公室 / 完整办公列表 / 分屏协同 */}
      <OnDemandFloatingWorkspace />

      {/* 全局指令面板、抽屉与精密模态框 */}
      <OnDemandCommandPalette />
      <OnDemandHistoryDrawer />
      <OnDemandLocalFolderDialog />
      <OnDemandMemberProfile />
      <OnDemandSettings />
      <OnDemandAttachmentPreview />
      <UndoDeleteToast />
      <DeleteConversationDialog />
      <PayrollToasts />
    </div>
  );
};

export default App;
