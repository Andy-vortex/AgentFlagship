import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  Box,
  GripHorizontal,
  LayoutGrid,
  Maximize2,
  Minimize2,
  PanelRight,
  PictureInPicture2,
  Rows2,
  Users,
  X,
} from 'lucide-react';
import { type ViewMode, useOfficeStore } from '../store/useOfficeStore';
import { groupThreadsIntoRuns } from '../utils/threadBatches';
import { deferredPanel } from './DeferredPanel';
import { cornerSizeForKey, separatorWidthForKey, type SeparatorRange } from './separatorKeys.ts';
import { tabList } from './tabList.ts';

import { OfficeDirectoryView } from './OfficeDirectoryView';

const Flow2DView = deferredPanel('任务拓扑', () => import('./Flow2DView').then(m=>m.Flow2DView));
const Office3DView = deferredPanel('办公室', () => import('../office3d/Office3DView').then(m=>m.Office3DView));

const FLOAT_VIEW_TABS: ReadonlyArray<{
  key: ViewMode;
  label: string;
  icon: React.ComponentType<{ className?: string }>;
}> = [
  { key: '2d', label: '2D 编排拓扑', icon: LayoutGrid },
  { key: '3d', label: '3D 沙盘办公室', icon: Box },
  { key: 'list', label: '完整办公列表', icon: Users },
  { key: 'split', label: '分屏协同', icon: Rows2 },
];

/** The view names the conversation header's buttons use (流程 / 办公室 / 名单 / 分屏), for the panel's name. */
const VIEW_NAMES: Record<ViewMode, string> = { '2d': '流程', '3d': '办公室', list: '名单', split: '分屏' };

const FLOAT_TAB_KEYS: readonly ViewMode[] = FLOAT_VIEW_TABS.map((t) => t.key);
const FLOAT_TABS_PREFIX = 'float-view';

/** The docked panel's width in percent of the row (the store clamps to the same range). */
const DOCK_RESIZE: SeparatorRange = { min: 32, max: 74, reset: 56, step: 2, panel: 'right' };
/** The floating window's size limits: at least 480×360, at most the viewport less a 16px margin. */
const floatLimits = () => ({
  width: { min: 480, max: Math.max(520, window.innerWidth - 32), reset: defaultFloatSize().width, step: 16 },
  height: { min: 360, max: Math.max(400, window.innerHeight - 32), reset: defaultFloatSize().height, step: 16 },
});
function defaultFloatSize() {
  if (typeof window === 'undefined') return { width: 980, height: 640 };
  return {
    width: Math.min(1040, Math.max(520, Math.round(window.innerWidth * 0.82))),
    height: Math.min(680, Math.max(400, Math.round(window.innerHeight * 0.8))),
  };
}

const ACTIVE_STATUS_SET = new Set([
  'PENDING',
  'DISPATCHING',
  'RUNNING',
  'REVIEWING',
  'REWORKING',
]);

function useActiveThreadCount(): number {
  const threads = useOfficeStore((s) => s.threads);
  const selectedRunId = useOfficeStore((s) => s.selectedRunId);
  return useMemo(() => {
    const runBatches = groupThreadsIntoRuns(threads);
    const currentThreads =
      selectedRunId === 'all'
        ? threads
        : selectedRunId === 'latest'
          ? runBatches[0]?.threads ?? []
          : runBatches.find((b) => b.runId === selectedRunId)?.threads ?? runBatches[0]?.threads ?? [];
    return currentThreads.filter((t) => ACTIVE_STATUS_SET.has(t.status)).length;
  }, [selectedRunId, threads]);
}

const WorkspaceStageContent: React.FC<{ viewMode: ViewMode; panelProps?: React.HTMLAttributes<HTMLDivElement> }> = ({ viewMode, panelProps }) => (
  <div {...panelProps} className="flex-1 min-h-0 w-full relative overflow-hidden bg-ao-canvas">
    {viewMode === '2d' && <Flow2DView />}
    {viewMode === '3d' && <Office3DView />}
    {viewMode === 'list' && <OfficeDirectoryView />}
    {viewMode === 'split' && (
      <div
        data-testid="split-stage-container"
        className="w-full h-full flex flex-col overflow-hidden"
      >
        <div
          data-testid="split-stage-top"
          className="w-full h-1/2 min-h-0 border-b border-ao-hairline"
        >
          <Flow2DView />
        </div>
        <div data-testid="split-stage-bottom" className="w-full h-1/2 min-h-0">
          <Office3DView />
        </div>
      </div>
    )}
  </div>
);

// Only the floating window has its own view switch: a maximized float covers the view tabs in the
// conversation header. The docked panel leaves those tabs on screen, so a second switch there would only repeat them.
const StageViewSwitcher: React.FC = () => {
  const viewMode = useOfficeStore((s) => s.viewMode);
  const setViewMode = useOfficeStore((s) => s.setViewMode);
  const tabs = tabList({ keys: FLOAT_TAB_KEYS, active: viewMode, onSelect: setViewMode, idPrefix: FLOAT_TABS_PREFIX, label: '浮窗视图' });

  return (
    <div
      {...tabs.list}
      data-no-drag="true"
      className="h-6 p-0.5 rounded-md bg-ao-canvas border border-ao-hairline flex items-center gap-0.5 relative overflow-x-auto no-scrollbar"
    >
      {FLOAT_VIEW_TABS.map((tab) => {
        const Icon = tab.icon;
        const active = viewMode === tab.key;
        return (
          <button
            key={tab.key}
            {...tabs.tab(tab.key)}
            type="button"
            data-testid={`float-tab-${tab.key}`}
            title={`切换至「${tab.label}」`}
            onClick={() => tabs.select(tab.key)}
            className={`relative px-2 h-full rounded text-ao-caption font-medium flex items-center gap-1 transition-colors cursor-pointer whitespace-nowrap border ${
              active
                ? 'bg-ao-elevated border-ao-hairline text-ao-primary'
                : 'border-transparent text-ao-muted hover:text-ao-secondary'
            }`}
          >
            <Icon className="w-2.5 h-2.5 shrink-0" aria-hidden="true" />
            <span>{tab.label}</span>
          </button>
        );
      })}
    </div>
  );
};

/**
 * 侧边自适应铺满停靠工作台（首次点击顶栏视图按钮时默认显示，支持左右拉动调节占比并随窗口自适应缩放）
 */
export const DockedWorkspacePanel: React.FC = () => {
  const stageFloatOpen = useOfficeStore((s) => s.stageFloatOpen);
  const stageDisplayMode = useOfficeStore((s) => s.stageDisplayMode);
  const stageDockedWidthPercent = useOfficeStore((s) => s.stageDockedWidthPercent);
  const viewMode = useOfficeStore((s) => s.viewMode);

  const setStageDisplayMode = useOfficeStore((s) => s.setStageDisplayMode);
  const setStageDockedWidthPercent = useOfficeStore((s) => s.setStageDockedWidthPercent);
  const closeStageFloat = useOfficeStore((s) => s.closeStageFloat);

  const activeCount = useActiveThreadCount();
  const [resizing, setResizing] = useState(false);

  if (!stageFloatOpen || stageDisplayMode !== 'docked') {
    return null;
  }

  const handleStartResize = (e: React.PointerEvent<HTMLDivElement>) => {
    e.preventDefault();
    const startX = e.clientX;
    const startPct = useOfficeStore.getState().stageDockedWidthPercent;
    const parentWidth = Math.max(
      640,
      e.currentTarget.parentElement?.parentElement?.getBoundingClientRect().width ?? window.innerWidth,
    );
    setResizing(true);

    const onMove = (moveEvt: PointerEvent) => {
      const deltaPx = startX - moveEvt.clientX;
      const deltaPct = (deltaPx / parentWidth) * 100;
      setStageDockedWidthPercent(startPct + deltaPct);
    };

    const onUp = () => {
      setResizing(false);
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
    };

    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
  };

  return (
    <section
      id="stage-docked-panel"
      data-testid="docked-workspace-panel"
      aria-label={`侧边工作台：${VIEW_NAMES[viewMode]}`}
      style={{ width: `${stageDockedWidthPercent}%` }}
      className={`relative shrink-0 h-full min-h-0 min-w-[340px] max-w-[74%] bg-ao-surface border-l border-ao-hairline flex flex-col overflow-hidden ${
        resizing ? '' : 'transition-[width] duration-ao-fast ease-ao'
      }`}
    >
      {/* 左侧边缘宽度拉动条：鼠标拖动，或者聚焦后用 ← → 调（Shift 走得快），Home/End 到最窄/最宽，回车恢复默认 */}
      <div
        role="separator"
        // A focusable separator is a widget in ARIA (window-splitter pattern); jsx-a11y counts it as
        // non-interactive, so its tabindex rule is switched off for this element (as in App.tsx).
        // eslint-disable-next-line jsx-a11y/no-noninteractive-tabindex
        tabIndex={0}
        aria-orientation="vertical"
        aria-label="调整侧边工作台的宽度"
        aria-valuemin={DOCK_RESIZE.min}
        aria-valuemax={DOCK_RESIZE.max}
        aria-valuenow={stageDockedWidthPercent}
        aria-valuetext={`占这一行的 ${stageDockedWidthPercent}%`}
        data-testid="docked-stage-resizer"
        title="左右拖动调整停靠工作台宽度（双击恢复默认比例）；聚焦后也可以用 ← → 调整，回车恢复"
        onPointerDown={handleStartResize}
        onDoubleClick={() => setStageDockedWidthPercent(DOCK_RESIZE.reset)}
        onKeyDown={(e) => {
          const next = separatorWidthForKey(e.key, e.shiftKey, stageDockedWidthPercent, DOCK_RESIZE);
          if (next === null) return;
          e.preventDefault();
          setStageDockedWidthPercent(next);
        }}
        className="absolute top-0 bottom-0 -left-[3px] w-[6px] cursor-col-resize z-20 hover:bg-ao-active focus-visible:bg-ao-active transition-colors"
      />

      {/* 停靠工作台顶栏 */}
      <div className="h-[42px] shrink-0 px-3 bg-ao-rail border-b border-ao-hairline flex items-center justify-between gap-2 select-none">
        <div className="flex items-center gap-2 min-w-0">
          <PanelRight className="w-3 h-3 text-ao-muted shrink-0" />
          <span className="text-ao-body font-semibold text-ao-primary truncate">
            工作台 · 侧边铺满
          </span>
          {activeCount > 0 && (
            <span className="px-1 py-0.5 rounded-full bg-emerald-500/15 border border-emerald-500/35 text-ao-caption font-mono-tabular text-emerald-500 shrink-0">
              {activeCount} 运行中
            </span>
          )}
        </div>

        <div className="flex items-center gap-1 shrink-0">
          <button
            type="button"
            data-testid="stage-detach-float-btn"
            aria-label="弹出为可拉动独立浮窗"
            title="切换为可拖拽与自由缩放的独立浮窗"
            onClick={() => setStageDisplayMode('floating')}
            className="h-6 px-2 rounded-md text-ao-secondary hover:text-ao-primary text-ao-caption flex items-center gap-1 transition-colors cursor-pointer ao-btn"
          >
            <PictureInPicture2 className="w-3 h-3" />
            <span className="hidden xl:inline">弹出浮窗</span>
          </button>

          <button
            type="button"
            data-testid="float-close-btn"
            aria-label="关闭工作台浮窗"
            title="收起工作台 (Esc)"
            onClick={closeStageFloat}
            className="h-6 px-2 rounded-md hover:bg-red-500/15 hover:border-red-500/40 text-ao-secondary hover:text-red-500 text-ao-caption flex items-center gap-1 transition-colors cursor-pointer ao-btn"
          >
            <X className="w-3 h-3" />
            <span className="hidden xl:inline">关闭</span>
          </button>
        </div>
      </div>

      <WorkspaceStageContent viewMode={viewMode} />
    </section>
  );
};

/**
 * 独立可拖拽位移 + 右下角拉动缩放尺寸的工作台浮窗（二次点击顶栏当前视图或点击「弹出浮窗」时启用）
 */
export const FloatingWorkspaceWindow: React.FC = () => {
  const stageFloatOpen = useOfficeStore((s) => s.stageFloatOpen);
  const stageDisplayMode = useOfficeStore((s) => s.stageDisplayMode);
  const stageFloatMaximized = useOfficeStore((s) => s.stageFloatMaximized);
  const viewMode = useOfficeStore((s) => s.viewMode);

  const setStageDisplayMode = useOfficeStore((s) => s.setStageDisplayMode);
  const closeStageFloat = useOfficeStore((s) => s.closeStageFloat);
  const toggleStageFloatMaximized = useOfficeStore((s) => s.toggleStageFloatMaximized);

  const activeCount = useActiveThreadCount();
  const [dragOffset, setDragOffset] = useState<{ x: number; y: number }>({ x: 0, y: 0 });
  const [floatSize, setFloatSize] = useState<{ width: number; height: number }>(defaultFloatSize);
  const viewTabs = tabList({ keys: FLOAT_TAB_KEYS, active: viewMode, onSelect: () => {}, idPrefix: FLOAT_TABS_PREFIX, label: '浮窗视图' });

  const dragCleanupRef = useRef<(() => void) | null>(null);
  const resizeCleanupRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    if (!stageFloatOpen || stageDisplayMode !== 'floating' || stageFloatMaximized) {
      setDragOffset({ x: 0, y: 0 });
    }
  }, [stageFloatOpen, stageDisplayMode, stageFloatMaximized]);

  // 窗口变化时自动钳制浮窗宽高，保证始终处于视口范围内
  useEffect(() => {
    const clampToViewport = () => {
      setFloatSize((prev) => ({
        width: Math.min(Math.max(480, window.innerWidth - 32), Math.max(480, prev.width)),
        height: Math.min(Math.max(360, window.innerHeight - 32), Math.max(360, prev.height)),
      }));
    };
    window.addEventListener('resize', clampToViewport);
    return () => window.removeEventListener('resize', clampToViewport);
  }, []);

  useEffect(() => {
    return () => {
      dragCleanupRef.current?.();
      resizeCleanupRef.current?.();
    };
  }, []);

  const handleTitlePointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (stageFloatMaximized) return;
    if ((e.target as HTMLElement).closest('button, input, select, [data-no-drag="true"]')) {
      return;
    }
    e.preventDefault();
    const startX = e.clientX;
    const startY = e.clientY;
    const origin = { ...dragOffset };

    const maxOffsetX = Math.max(120, Math.round(window.innerWidth * 0.4));
    const maxOffsetY = Math.max(80, Math.round(window.innerHeight * 0.35));

    const onMove = (moveEvt: PointerEvent) => {
      const nextX = Math.max(
        -maxOffsetX,
        Math.min(maxOffsetX, origin.x + (moveEvt.clientX - startX)),
      );
      const nextY = Math.max(-72, Math.min(maxOffsetY, origin.y + (moveEvt.clientY - startY)));
      setDragOffset({ x: nextX, y: nextY });
    };

    const onUp = () => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      dragCleanupRef.current = null;
    };

    dragCleanupRef.current?.();
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    dragCleanupRef.current = onUp;
  };

  const handleCornerResizeDown = (e: React.PointerEvent<HTMLElement>) => {
    if (stageFloatMaximized) return;
    e.preventDefault();
    e.stopPropagation();
    const startX = e.clientX;
    const startY = e.clientY;
    const originSize = { ...floatSize };
    const maxW = Math.max(520, window.innerWidth - 32);
    const maxH = Math.max(400, window.innerHeight - 32);

    const onMove = (moveEvt: PointerEvent) => {
      const nextW = Math.max(480, Math.min(maxW, Math.round(originSize.width + (moveEvt.clientX - startX))));
      const nextH = Math.max(360, Math.min(maxH, Math.round(originSize.height + (moveEvt.clientY - startY))));
      setFloatSize({ width: nextW, height: nextH });
    };

    const onUp = () => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      resizeCleanupRef.current = null;
    };

    resizeCleanupRef.current?.();
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    resizeCleanupRef.current = onUp;
  };

  if (!stageFloatOpen || stageDisplayMode !== 'floating') return null;

  return (
    <div
      className={`fixed inset-0 z-40 pointer-events-none flex items-center justify-center ${
        stageFloatMaximized ? 'p-3' : 'p-4'
      }`}
    >
      <section
        id="stage-floating-window"
        data-testid="floating-workspace-window"
        role="dialog"
        aria-label="工作台与办公室浮窗"
        style={
          stageFloatMaximized
            ? undefined
            : {
                width: `${floatSize.width}px`,
                height: `${floatSize.height}px`,
                transform: `translate3d(${dragOffset.x}px, ${dragOffset.y}px, 0)`,
              }
        }
        className={
          stageFloatMaximized
            ? 'pointer-events-auto relative w-full h-full rounded-xl bg-ao-surface border border-ao-hairline shadow-ao-modal flex flex-col overflow-hidden'
            : 'pointer-events-auto relative rounded-xl bg-ao-surface border border-ao-hairline shadow-ao-modal flex flex-col overflow-hidden'
        }
      >
        {/* 浮窗可拖拽标题栏 + 四视图切换 */}
        <div
          data-testid="float-title-bar"
          onPointerDown={handleTitlePointerDown}
          onDoubleClick={toggleStageFloatMaximized}
          className={`h-11 shrink-0 px-3 bg-ao-rail border-b border-ao-hairline flex items-center justify-between gap-2 select-none ${
            stageFloatMaximized ? 'cursor-default' : 'cursor-grab active:cursor-grabbing'
          }`}
        >
          {/* 左侧标题与运行态指示 */}
          <div className="flex items-center gap-2 min-w-0">
            <GripHorizontal className="w-3.5 h-3.5 text-ao-muted shrink-0" />
            <span className="text-ao-body font-semibold text-ao-primary truncate">
              工作台 · 独立浮窗
            </span>
            {activeCount > 0 && (
              <span className="px-1 py-0.5 rounded-full bg-emerald-500/15 border border-emerald-500/35 text-ao-caption font-mono-tabular text-emerald-500 shrink-0">
                {activeCount} 线程执行中
              </span>
            )}
          </div>

          <StageViewSwitcher />

          {/* 右侧：回停靠侧边 + 最大化 / 还原 + 关闭浮窗 */}
          <div data-no-drag="true" className="flex items-center gap-1 shrink-0">
            <button
              type="button"
              data-testid="stage-dock-side-btn"
              aria-label="停靠回侧边铺满展示"
              title="收回到侧边自适应铺满展示"
              onClick={() => setStageDisplayMode('docked')}
              className="h-6 px-2 rounded-md text-ao-secondary hover:text-ao-primary text-ao-caption flex items-center gap-1 transition-colors cursor-pointer ao-btn"
            >
              <PanelRight className="w-3 h-3" />
              <span className="hidden sm:inline">停靠侧边</span>
            </button>

            <button
              type="button"
              data-testid="float-maximize-btn"
              aria-label={stageFloatMaximized ? '还原浮窗尺寸' : '最大化浮窗'}
              title={stageFloatMaximized ? '还原浮窗尺寸' : '最大化浮窗'}
              onClick={toggleStageFloatMaximized}
              className="h-6 w-6 rounded-md text-ao-muted hover:text-ao-primary flex items-center justify-center transition-colors cursor-pointer ao-btn"
            >
              {stageFloatMaximized ? (
                <Minimize2 className="w-3 h-3" />
              ) : (
                <Maximize2 className="w-3 h-3" />
              )}
            </button>

            <button
              type="button"
              data-testid="float-close-btn"
              aria-label="关闭工作台浮窗"
              title="关闭浮窗 (Esc)"
              onClick={closeStageFloat}
              className="h-6 px-2 rounded-md hover:bg-red-500/15 hover:border-red-500/40 text-ao-secondary hover:text-red-500 text-ao-caption flex items-center gap-1 transition-colors cursor-pointer ao-btn"
            >
              <X className="w-3 h-3" />
              <span className="hidden sm:inline">关闭</span>
            </button>
          </div>
        </div>

        <WorkspaceStageContent viewMode={viewMode} panelProps={viewTabs.panel()} />

        {/* 右下角自由拉动缩放手柄：鼠标拖动，或者聚焦后 ← → 改宽、↑ ↓ 改高（Shift 走得快），Home/End 最小/最大，回车恢复 */}
        {!stageFloatMaximized && (
          <button
            type="button"
            data-testid="float-resize-handle"
            aria-label={`调整浮窗大小，现在 ${floatSize.width} × ${floatSize.height}。方向键改宽高，回车恢复默认`}
            data-width={floatSize.width}
            data-height={floatSize.height}
            title="按住拖动缩放浮窗大小；聚焦后也可以用方向键调整，回车恢复"
            onPointerDown={handleCornerResizeDown}
            onKeyDown={(e) => {
              const limits = floatLimits();
              const next = cornerSizeForKey(e.key, e.shiftKey, floatSize, limits.width, limits.height);
              if (next === null) return;
              e.preventDefault();
              setFloatSize(next);
            }}
            className="absolute right-0 bottom-0 w-3.5 h-3.5 cursor-nwse-resize z-30 flex items-end justify-end p-0.5 text-ao-muted hover:text-ao-primary"
          >
            <svg width="10" height="10" viewBox="0 0 10 10" fill="none" aria-hidden="true">
              <path d="M9 1L1 9M9 5L5 9" stroke="currentColor" strokeWidth="1.25" strokeLinecap="round" />
            </svg>
          </button>
        )}
      </section>
    </div>
  );
};
