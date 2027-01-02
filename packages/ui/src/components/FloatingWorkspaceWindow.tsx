import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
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
import { groupThreadsIntoRuns, newestRun } from '../utils/threadBatches';
import { deferredPanel } from './DeferredPanel';
import { cornerSizeForKey, separatorWidthForKey, type SeparatorRange } from './separatorKeys.ts';
import { tabList } from './tabList.ts';
import { VIEW_NAMES, VIEW_ORDER, workspaceActiveBadge } from './uiNames.ts';
import { countAtWork } from '../utils/memberState.ts';
import { useSignals } from './useSignals';
import { isPaused, partlyAmong } from '../utils/shownStatus.ts';
import {
  FLOAT_MIN_HEIGHT,
  FLOAT_MIN_WIDTH,
  SPLIT_FLOW_MAX_PERCENT,
  SPLIT_FLOW_MIN_PERCENT,
  clampFloatRect,
  defaultFloatRect,
  dockedStageWidthPx,
  floatingPlayfield,
  floatingWindowTitle,
  inspectorDrawerLayout,
  splitFlowHeightPercent,
  type Rect,
} from '../utils/layoutBounds.ts';

const OfficeDirectoryView = deferredPanel(VIEW_NAMES['list'], () => import('./OfficeDirectoryView').then(m=>m.OfficeDirectoryView));
const Flow2DView = deferredPanel(VIEW_NAMES['2d'], () => import('./Flow2DView').then(m=>m.Flow2DView));
const Office3DView = deferredPanel(VIEW_NAMES['3d'], () => import('../office3d/Office3DView').then(m=>m.Office3DView));

const FLOAT_VIEW_ICONS: Record<ViewMode, React.ComponentType<{ className?: string }>> = { '2d': LayoutGrid, '3d': Box, list: Users, split: Rows2 };
/** The window's view tabs: the same names as the conversation header's buttons (uiNames.ts). */
const FLOAT_VIEW_TABS = VIEW_ORDER.map((key) => ({ key, label: VIEW_NAMES[key], icon: FLOAT_VIEW_ICONS[key] }));

const FLOAT_TAB_KEYS: readonly ViewMode[] = FLOAT_VIEW_TABS.map((t) => t.key);
const FLOAT_TABS_PREFIX = 'float-view';

/** The docked panel's width in percent of the row (the store clamps to the same range). */
const DOCK_RESIZE: SeparatorRange = { min: 32, max: 74, reset: 56, step: 2, panel: 'right' };
/**
 * The workspace: the main area below the top bar, right of the left rail (when the rail takes room; a rail
 * that floats over a narrow window does not count). The window opens inside it, and maximized it covers
 * exactly this, edge to edge (block P3c: no gap showing the top bar's tabs, nothing over the rail's text).
 */
type Area = Rect;

interface WorkspaceMetrics {
  area: Area;
  headerBottom: number | null;
}

function measureWorkspace(): WorkspaceMetrics {
  if (typeof window === 'undefined') return { area: { top: 0, left: 0, width: 1280, height: 800 }, headerBottom: null };
  const main = document.querySelector('main');
  if (!main) return { area: { top: 0, left: 0, width: window.innerWidth, height: window.innerHeight }, headerBottom: null };
  const box = main.getBoundingClientRect();
  let left = box.left;
  const rail = main.querySelector('[data-testid="left-space-rail"]');
  if (rail && getComputedStyle(rail).position !== 'absolute') left = Math.max(left, rail.getBoundingClientRect().right);
  const header = main.querySelector('[data-testid="conversation-header"]');
  const headerBottom = header ? header.getBoundingClientRect().bottom : null;
  return {
    area: { top: box.top, left, width: Math.max(0, box.right - left), height: Math.max(0, box.bottom - box.top) },
    headerBottom,
  };
}

/** The workspace area and conversation header bottom, kept up to date while `active`. */
function useWorkspaceMetrics(active: boolean): WorkspaceMetrics {
  const [metrics, setMetrics] = useState<WorkspaceMetrics>(measureWorkspace);
  useLayoutEffect(() => {
    if (!active) return;
    const update = () => setMetrics((prev) => {
      const next = measureWorkspace();
      return prev.area.top === next.area.top &&
        prev.area.left === next.area.left &&
        prev.area.width === next.area.width &&
        prev.area.height === next.area.height &&
        prev.headerBottom === next.headerBottom
        ? prev
        : next;
    });
    update();
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(update);
    const main = document.querySelector('main');
    if (main && observer) {
      observer.observe(main);
      const rail = main.querySelector('[data-testid="left-space-rail"]');
      if (rail) observer.observe(rail);
      const header = main.querySelector('[data-testid="conversation-header"]');
      if (header) observer.observe(header);
    }
    window.addEventListener('resize', update);
    return () => {
      observer?.disconnect();
      window.removeEventListener('resize', update);
    };
  }, [active]);
  return metrics;
}

/** The floating window's keyboard resize limits inside the safe playfield. */
const floatLimits = (playfield: Rect) => {
  const def = defaultFloatRect(playfield);
  return {
    width: { min: Math.min(FLOAT_MIN_WIDTH, playfield.width), max: Math.max(0, playfield.width), reset: def.width, step: 16 },
    height: { min: Math.min(FLOAT_MIN_HEIGHT, playfield.height), max: Math.max(0, playfield.height), reset: def.height, step: 16 },
  };
};

/** What the chart shows. */
function useCurrentRunThreads() {
  const threads = useOfficeStore((s) => s.threads);
  const selectedRunId = useOfficeStore((s) => s.selectedRunId);
  return useMemo(() => {
    if (selectedRunId === 'all') return threads;
    return (selectedRunId !== 'latest' && groupThreadsIntoRuns(threads).find((b) => b.runId === selectedRunId)?.threads) || newestRun(threads);
  }, [selectedRunId, threads]);
}

/** What is being done now, so of the newest run, whichever one the chart shows. */
function useActiveThreadCount(): { active: number; paused: number; partly: ReturnType<typeof partlyAmong> } {
  const threads = useOfficeStore((s) => s.threads);
  const signals = useSignals();
  return useMemo(() => {
    const now = newestRun(threads);
    return { active: countAtWork(now, signals), paused: now.filter(isPaused).length, partly: partlyAmong(now) };
  }, [threads, signals]);
}

const SplitStageContent: React.FC = () => {
  const currentThreads = useCurrentRunThreads();
  const nodeCount = 1 + currentThreads.length;
  const [userSplitPercent, setUserSplitPercent] = useState<number | null>(null);
  const containerRef = useRef<HTMLDivElement | null>(null);
  const dragCleanupRef = useRef<(() => void) | null>(null);
  const flowHeightPct = splitFlowHeightPercent(nodeCount, userSplitPercent);

  useEffect(() => () => { dragCleanupRef.current?.(); }, []);

  const handleStartResize = (e: React.PointerEvent<HTMLButtonElement>) => {
    e.preventDefault();
    const container = containerRef.current;
    if (!container) return;
    const startY = e.clientY;
    const startPct = flowHeightPct;
    const totalH = Math.max(160, container.getBoundingClientRect().height);

    const onMove = (moveEvt: PointerEvent) => {
      const deltaPct = ((moveEvt.clientY - startY) / totalH) * 100;
      setUserSplitPercent(splitFlowHeightPercent(nodeCount, startPct + deltaPct));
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

  return (
    <div
      ref={containerRef}
      data-testid="split-stage-container"
      className="w-full h-full flex flex-col overflow-hidden"
    >
      <div
        data-testid="split-stage-top"
        style={{ height: `${flowHeightPct}%` }}
        className="w-full shrink-0 min-h-0"
      >
        <Flow2DView />
      </div>
      <button
        type="button"
        aria-label={`调整流程图与办公室的高度比例，当前流程图占 ${Math.round(flowHeightPct)}%。方向键上下调整，回车恢复自动`}
        data-testid="split-stage-resizer"
        data-percent={Math.round(flowHeightPct)}
        title="上下拖动调整流程图高度（双击恢复自动高度）；聚焦后也可用 ↑ ↓ 调整，回车恢复"
        onPointerDown={handleStartResize}
        onDoubleClick={() => setUserSplitPercent(null)}
        onKeyDown={(e) => {
          const step = e.shiftKey ? 10 : 2;
          if (e.key === 'ArrowUp') {
            e.preventDefault();
            setUserSplitPercent(splitFlowHeightPercent(nodeCount, flowHeightPct - step));
          } else if (e.key === 'ArrowDown') {
            e.preventDefault();
            setUserSplitPercent(splitFlowHeightPercent(nodeCount, flowHeightPct + step));
          } else if (e.key === 'Home') {
            e.preventDefault();
            setUserSplitPercent(SPLIT_FLOW_MIN_PERCENT);
          } else if (e.key === 'End') {
            e.preventDefault();
            setUserSplitPercent(SPLIT_FLOW_MAX_PERCENT);
          } else if (e.key === 'Enter') {
            e.preventDefault();
            setUserSplitPercent(null);
          }
        }}
        className="h-[5px] shrink-0 w-full block p-0 cursor-row-resize border-y border-ao-hairline bg-ao-rail/60 hover:bg-ao-active focus-visible:bg-ao-active transition-colors"
      />
      <div data-testid="split-stage-bottom" className="w-full flex-1 min-h-0">
        <Office3DView />
      </div>
    </div>
  );
};

const WorkspaceStageContent: React.FC<{ viewMode: ViewMode; panelProps?: React.HTMLAttributes<HTMLDivElement> }> = ({ viewMode, panelProps }) => (
  <div {...panelProps} className="flex-1 min-h-0 w-full relative overflow-hidden bg-ao-canvas">
    {viewMode === '2d' && <Flow2DView />}
    {viewMode === '3d' && <Office3DView />}
    {viewMode === 'list' && <OfficeDirectoryView />}
    {viewMode === 'split' && <SplitStageContent />}
  </div>
);

// Only the floating window has its own view switch: a maximized float covers the view tabs in the
// conversation header. The docked panel leaves those tabs on screen, so a second switch there would only repeat them.
const StageViewSwitcher: React.FC = () => {
  const viewMode = useOfficeStore((s) => s.viewMode);
  const setViewMode = useOfficeStore((s) => s.setViewMode);
  const tabs = tabList({ keys: FLOAT_TAB_KEYS, active: viewMode, onSelect: setViewMode, idPrefix: FLOAT_TABS_PREFIX, label: '换视图' });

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
            title={`换到「${tab.label}」`}
            onClick={() => tabs.select(tab.key)}
            className={`relative px-2 h-full rounded text-ao-caption font-medium flex items-center gap-1 transition-colors cursor-pointer whitespace-nowrap border ${
              active
                ? 'bg-ao-elevated border-ao-strong text-ao-primary'
                : 'border-transparent text-ao-secondary hover:text-ao-primary'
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
  const inspectorOpen = useOfficeStore((s) => s.inspectorOpen);
  const inspectorWidthPx = useOfficeStore((s) => s.inspectorWidthPx);

  const setStageDisplayMode = useOfficeStore((s) => s.setStageDisplayMode);
  const setStageDockedWidthPercent = useOfficeStore((s) => s.setStageDockedWidthPercent);
  const closeStageFloat = useOfficeStore((s) => s.closeStageFloat);

  const activeCount = useActiveThreadCount();
  const wsStatus = useOfficeStore((s) => s.wsStatus);
  const activeBadge = workspaceActiveBadge(activeCount.active, wsStatus, activeCount.paused, activeCount.partly);
  const [resizing, setResizing] = useState(false);
  const [viewportWidth, setViewportWidth] = useState<number>(() =>
    typeof window !== 'undefined' ? window.innerWidth : 1440,
  );

  useEffect(() => {
    const onResize = () => setViewportWidth(window.innerWidth);
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, []);

  const inspectorYieldPx = inspectorOpen
    ? inspectorDrawerLayout({
        viewportWidth,
        inspectorWidthPx,
        stageDocked: true,
        stageWidthPx: dockedStageWidthPx(viewportWidth, stageDockedWidthPercent),
      }).stageYieldWidth
    : 0;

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
            工作台 · 侧边
          </span>
          {activeBadge && (
            <span
              data-testid="docked-active-badge"
              className={`px-1 py-0.5 rounded-full border text-ao-caption font-mono-tabular shrink-0 ${
                activeBadge.live
                  ? 'bg-ao-canvas border-[var(--ao-diff-added)] text-[var(--ao-diff-added)]'
                  : 'bg-ao-canvas border-ao-strong text-ao-secondary'
              }`}
            >
              {activeBadge.text}
            </span>
          )}
        </div>

        <div className="flex items-center gap-1 shrink-0">
          <button
            type="button"
            data-testid="stage-detach-float-btn"
            aria-label="变成小窗"
            title="变成可以拖动、改大小的小窗"
            onClick={() => setStageDisplayMode('floating')}
            className="h-6 px-2 rounded-md text-ao-secondary hover:text-ao-primary text-ao-caption flex items-center gap-1 transition-colors cursor-pointer ao-btn"
          >
            <PictureInPicture2 className="w-3 h-3" />
            <span className="hidden xl:inline">小窗</span>
          </button>

          <button
            type="button"
            data-testid="float-close-btn"
            aria-label="收起工作台"
            title="收起工作台（Esc）"
            onClick={closeStageFloat}
            className="h-6 px-2 rounded-md hover:bg-red-500/15 hover:border-red-500/40 text-ao-secondary hover:text-red-500 text-ao-caption flex items-center gap-1 transition-colors cursor-pointer ao-btn"
          >
            <X className="w-3 h-3" />
            <span className="hidden xl:inline">关闭</span>
          </button>
        </div>
      </div>

      <div className="flex-1 min-h-0 w-full flex overflow-hidden">
        <WorkspaceStageContent viewMode={viewMode} />
        {inspectorYieldPx > 0 && (
          <div
            aria-hidden="true"
            data-testid="docked-stage-inspector-yield"
            style={{ width: `${inspectorYieldPx}px` }}
            className="shrink-0 h-full pointer-events-none"
          />
        )}
      </div>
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
  const wsStatus = useOfficeStore((s) => s.wsStatus);
  const activeBadge = workspaceActiveBadge(activeCount.active, wsStatus, activeCount.paused, activeCount.partly);
  const [dragOffset, setDragOffset] = useState<{ x: number; y: number }>({ x: 0, y: 0 });
  const { area, headerBottom } = useWorkspaceMetrics(stageFloatOpen && stageDisplayMode === 'floating');
  const [floatSize, setFloatSize] = useState<{ width: number; height: number } | null>(null);
  const viewTabs = tabList({ keys: FLOAT_TAB_KEYS, active: viewMode, onSelect: () => {}, idPrefix: FLOAT_TABS_PREFIX, label: '换视图' });

  const dragCleanupRef = useRef<(() => void) | null>(null);
  const resizeCleanupRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    if (!stageFloatOpen || stageDisplayMode !== 'floating' || stageFloatMaximized) {
      setDragOffset({ x: 0, y: 0 });
    }
  }, [stageFloatOpen, stageDisplayMode, stageFloatMaximized]);

  const playfield = floatingPlayfield(area, headerBottom);
  const defaultRect = defaultFloatRect(playfield);
  // Clamped rectangle as shown: always below the conversation header + 8px and strictly inside the workspace.
  const shownRect = clampFloatRect(
    {
      left: defaultRect.left + dragOffset.x,
      top: defaultRect.top + dragOffset.y,
      width: floatSize?.width ?? defaultRect.width,
      height: floatSize?.height ?? defaultRect.height,
    },
    playfield,
  );
  const size = { width: shownRect.width, height: shownRect.height };
  const winTitle = floatingWindowTitle(stageFloatMaximized, VIEW_NAMES[viewMode]);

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
    const originRect = { ...shownRect };

    const onMove = (moveEvt: PointerEvent) => {
      const next = clampFloatRect(
        {
          left: originRect.left + (moveEvt.clientX - startX),
          top: originRect.top + (moveEvt.clientY - startY),
          width: originRect.width,
          height: originRect.height,
        },
        playfield,
      );
      setDragOffset({ x: next.left - defaultRect.left, y: next.top - defaultRect.top });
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
    const originRect = { ...shownRect };

    const onMove = (moveEvt: PointerEvent) => {
      const next = clampFloatRect(
        {
          left: originRect.left,
          top: originRect.top,
          width: originRect.width + (moveEvt.clientX - startX),
          height: originRect.height + (moveEvt.clientY - startY),
        },
        playfield,
      );
      setFloatSize({ width: next.width, height: next.height });
      setDragOffset({ x: next.left - defaultRect.left, y: next.top - defaultRect.top });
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
      data-testid="floating-workspace-area"
      style={{ top: area.top, left: area.left, width: area.width, height: area.height }}
      className="fixed z-40 pointer-events-none"
    >
      <section
        id="stage-floating-window"
        data-testid="floating-workspace-window"
        data-maximized={stageFloatMaximized ? 'true' : 'false'}
        role="dialog"
        aria-label={winTitle.ariaLabel}
        style={
          stageFloatMaximized
            ? undefined
            : {
                position: 'absolute',
                left: `${shownRect.left - area.left}px`,
                top: `${shownRect.top - area.top}px`,
                width: `${shownRect.width}px`,
                height: `${shownRect.height}px`,
              }
        }
        className={
          stageFloatMaximized
            ? 'pointer-events-auto relative w-full h-full bg-ao-surface flex flex-col overflow-hidden'
            : 'pointer-events-auto rounded-xl bg-ao-surface border border-ao-hairline shadow-ao-modal flex flex-col overflow-hidden'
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
              {winTitle.heading}
            </span>
            {activeBadge && (
              <span
                data-testid="float-active-badge"
                className={`px-1 py-0.5 rounded-full border text-ao-caption font-mono-tabular shrink-0 ${
                  activeBadge.live
                    ? 'bg-ao-canvas border-[var(--ao-diff-added)] text-[var(--ao-diff-added)]'
                    : 'bg-ao-canvas border-ao-strong text-ao-secondary'
                }`}
              >
                {activeBadge.text}
              </span>
            )}
          </div>

          <StageViewSwitcher />

          {/* 右侧：回停靠侧边 + 最大化 / 还原 + 关闭浮窗 */}
          <div data-no-drag="true" className="flex items-center gap-1 shrink-0">
            <button
              type="button"
              data-testid="stage-dock-side-btn"
              aria-label="放回侧边"
              title="放回对话右边"
              onClick={() => setStageDisplayMode('docked')}
              className="h-6 px-2 rounded-md text-ao-secondary hover:text-ao-primary text-ao-caption flex items-center gap-1 transition-colors cursor-pointer ao-btn"
            >
              <PanelRight className="w-3 h-3" />
              <span className="hidden sm:inline">放回侧边</span>
            </button>

            <button
              type="button"
              data-testid="float-maximize-btn"
              aria-label={stageFloatMaximized ? '还原小窗大小' : '铺满工作区'}
              title={stageFloatMaximized ? '还原小窗大小（也可以双击标题栏）' : '铺满工作区（也可以双击标题栏）'}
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
              aria-label="收起工作台"
              title="收起工作台（Esc）"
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
            aria-label={`调整小窗大小，现在 ${size.width} × ${size.height}。方向键改宽高，回车恢复默认`}
            data-width={size.width}
            data-height={size.height}
            title="按住拖动改小窗大小；聚焦后也可以用方向键调整，回车恢复"
            onPointerDown={handleCornerResizeDown}
            onKeyDown={(e) => {
              const limits = floatLimits(playfield);
              const next = cornerSizeForKey(e.key, e.shiftKey, size, limits.width, limits.height);
              if (next === null) return;
              e.preventDefault();
              const clamped = clampFloatRect(
                { left: shownRect.left, top: shownRect.top, width: next.width, height: next.height },
                playfield,
              );
              setFloatSize({ width: clamped.width, height: clamped.height });
              setDragOffset({ x: clamped.left - defaultRect.left, y: clamped.top - defaultRect.top });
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
