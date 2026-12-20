// Pure layout bounds & rules for U-P4b:
// 1. Floating workspace playfield & clamping (never covers the conversation header, stays inside workspace)
// 2. DeskInbox available width beside an open 3D side panel
// 3. Left rail auto-collapse to keep chat column >= 440px when stage is docked
// 4. Floating window heading & aria-label (小窗 vs 铺满)
// 5. Split-view flowchart height by node count (with user drag override)

export interface Rect {
  top: number;
  left: number;
  width: number;
  height: number;
}

export const FLOAT_HEADER_GAP = 8;
export const FLOAT_EDGE_MARGIN = 16;
export const FLOAT_MIN_WIDTH = 480;
export const FLOAT_MIN_HEIGHT = 360;

/**
 * Playfield for the non-maximized floating workspace window:
 * top edge sits at least `FLOAT_HEADER_GAP` (8px) below the conversation header's bottom edge,
 * and left/right/bottom keep `FLOAT_EDGE_MARGIN` (16px) inside the workspace.
 */
export function floatingPlayfield(workspace: Rect, headerBottom?: number | null): Rect {
  const minTop = workspace.top + FLOAT_EDGE_MARGIN;
  const headerClearTop =
    headerBottom != null && Number.isFinite(headerBottom) ? Math.ceil(headerBottom) + FLOAT_HEADER_GAP : minTop;
  const top = Math.max(minTop, headerClearTop);
  const left = workspace.left + FLOAT_EDGE_MARGIN;
  const right = workspace.left + workspace.width - FLOAT_EDGE_MARGIN;
  const bottom = workspace.top + workspace.height - FLOAT_EDGE_MARGIN;
  return {
    top,
    left,
    width: Math.max(0, Math.floor(right - left)),
    height: Math.max(0, Math.floor(bottom - top)),
  };
}

/** Default centered floating window rectangle inside `playfield`. */
export function defaultFloatRect(playfield: Rect): Rect {
  const maxW = Math.max(0, playfield.width);
  const maxH = Math.max(0, playfield.height);
  const minW = Math.min(FLOAT_MIN_WIDTH, maxW);
  const minH = Math.min(FLOAT_MIN_HEIGHT, maxH);
  const width = Math.max(minW, Math.min(1040, Math.round(playfield.width * 0.88), maxW));
  const height = Math.max(minH, Math.min(680, Math.round(playfield.height * 0.85), maxH));
  const left = playfield.left + Math.round((playfield.width - width) / 2);
  const top = playfield.top + Math.round((playfield.height - height) / 2);
  return { top, left, width, height };
}

/** Clamps a floating window rectangle (after drag, resize or viewport shrink) strictly inside `playfield`. */
export function clampFloatRect(rect: Rect, playfield: Rect): Rect {
  const maxW = Math.max(0, playfield.width);
  const maxH = Math.max(0, playfield.height);
  const minW = Math.min(FLOAT_MIN_WIDTH, maxW);
  const minH = Math.min(FLOAT_MIN_HEIGHT, maxH);
  const width = Math.max(minW, Math.min(maxW, Math.round(rect.width)));
  const height = Math.max(minH, Math.min(maxH, Math.round(rect.height)));
  const maxLeft = playfield.left + Math.max(0, playfield.width - width);
  const maxTop = playfield.top + Math.max(0, playfield.height - height);
  const left = Math.max(playfield.left, Math.min(maxLeft, Math.round(rect.left)));
  const top = Math.max(playfield.top, Math.min(maxTop, Math.round(rect.top)));
  return { top, left, width, height };
}

/** Heading and aria-label for the floating workspace window (小窗 vs 铺满). */
export function floatingWindowTitle(maximized: boolean, viewName: string): { heading: string; ariaLabel: string } {
  return maximized
    ? { heading: '工作台 · 铺满', ariaLabel: `工作台（铺满）：${viewName}` }
    : { heading: '工作台 · 小窗', ariaLabel: `工作台小窗：${viewName}` };
}

export const INBOX_EDGE_MARGIN = 12;
export const INBOX_PANEL_GAP = 8;

export interface InboxBounds {
  /** CSS `right` offset inside the `.o3d` container, px. */
  rightInset: number;
  /** Resulting usable width of the inbox strip, px. */
  availableWidth: number;
}

/**
 * Available width & right inset of the 3D office's 「等你处理」 strip.
 * When a right-hand side panel (arrange / shop / wardrobe) is open, stops 8px left of the panel.
 */
export function deskInboxBounds(
  containerWidth: number,
  containerRight: number,
  panelLeft: number | null,
): InboxBounds {
  if (panelLeft === null || !Number.isFinite(panelLeft)) {
    return {
      rightInset: INBOX_EDGE_MARGIN,
      availableWidth: Math.max(0, Math.round(containerWidth - INBOX_EDGE_MARGIN * 2)),
    };
  }
  const rawRightInset = Math.ceil(containerRight - panelLeft) + INBOX_PANEL_GAP;
  const maxInset = Math.max(INBOX_EDGE_MARGIN, Math.floor(containerWidth - INBOX_EDGE_MARGIN));
  const rightInset = Math.max(INBOX_EDGE_MARGIN, Math.min(maxInset, rawRightInset));
  const availableWidth = Math.max(0, Math.round(containerWidth - INBOX_EDGE_MARGIN - rightInset));
  return { rightInset, availableWidth };
}

export const INBOX_COMPACT_MAX_WIDTH = 240;

/**
 * Whether the 3D office's 「等你处理」 strip should switch to compact styling so 「等你处理 · N」
 * never truncates to 「等你处…」 when a wide side panel (shop / wardrobe) or inspector drawer is open.
 */
export function deskInboxLayoutMode(availableWidth: number): 'full' | 'compact' {
  return availableWidth <= INBOX_COMPACT_MAX_WIDTH ? 'compact' : 'full';
}

export const TOP_BAR_HEIGHT = 40;
export const DOCKED_STAGE_HEADER_HEIGHT = 42;
export const INSPECTOR_DRAWER_MIN_WIDTH = 320;
export const INSPECTOR_STAGE_MIN_VISIBLE_WIDTH = 220;

export interface InspectorDrawerLayout {
  /** Top offset in px: below TopBar (40px), or below TopBar + docked workspace header (82px). */
  topOffset: number;
  /** Drawer width in px. */
  drawerWidth: number;
  /** Right-side width in px reserved inside DockedWorkspacePanel body so 3D toolbar, canvas and DeskInbox yield. */
  stageYieldWidth: number;
}

/** Docked workspace panel width in px (mirrors `width: pct%; min-w-[340px]; max-w-[74%]`). */
export function dockedStageWidthPx(viewportWidth: number, dockedWidthPercent: number): number {
  const maxW = Math.round(viewportWidth * 0.74);
  const rawW = Math.round((viewportWidth * dockedWidthPercent) / 100);
  return Math.max(DOCKED_STAGE_MIN_WIDTH, Math.min(maxW, rawW));
}

/**
 * Layout for the right-hand 「执行过程与代码改动」 drawer when it cannot dock as a third column:
 * - When the workspace stage is docked, anchors below the docked workspace header (82px) so
 *   「小窗 / 关闭」 are never covered, and yields horizontal space inside the stage body so the
 *   3D toolbar and bottom 「等你处理」 strip stay uncovered.
 * - Otherwise anchors below TopBar (40px) with no stage yield.
 */
export function inspectorDrawerLayout(opts: {
  viewportWidth: number;
  inspectorWidthPx: number;
  stageDocked: boolean;
  stageWidthPx?: number | null;
}): InspectorDrawerLayout {
  const { viewportWidth, inspectorWidthPx, stageDocked, stageWidthPx } = opts;
  const maxForViewport = Math.max(INSPECTOR_DRAWER_MIN_WIDTH, viewportWidth - 48);
  if (!stageDocked) {
    return {
      topOffset: TOP_BAR_HEIGHT,
      drawerWidth: Math.min(inspectorWidthPx, maxForViewport),
      stageYieldWidth: 0,
    };
  }
  const topOffset = TOP_BAR_HEIGHT + DOCKED_STAGE_HEADER_HEIGHT;
  if (stageWidthPx != null && Number.isFinite(stageWidthPx) && stageWidthPx > 0) {
    const maxForStage = Math.max(INSPECTOR_DRAWER_MIN_WIDTH, Math.floor(stageWidthPx - INSPECTOR_STAGE_MIN_VISIBLE_WIDTH));
    const drawerWidth = Math.min(inspectorWidthPx, maxForViewport, maxForStage);
    const stageYieldWidth = Math.max(0, Math.min(drawerWidth, Math.floor(stageWidthPx - INSPECTOR_STAGE_MIN_VISIBLE_WIDTH)));
    return { topOffset, drawerWidth, stageYieldWidth };
  }
  const drawerWidth = Math.min(inspectorWidthPx, maxForViewport);
  return { topOffset, drawerWidth, stageYieldWidth: drawerWidth };
}

export const LEFT_RAIL_AUTO_COLLAPSE_WIDTH = 1280;
export const LEFT_RAIL_EXPANDED_WIDTH = 260;
export const DOCKED_STAGE_MIN_WIDTH = 340;
export const MIN_CHAT_WIDTH_WITH_STAGE = 440;

/**
 * Whether the left rail should auto-collapse:
 * - Always below `LEFT_RAIL_AUTO_COLLAPSE_WIDTH` (1280px).
 * - Whenever the workspace stage is docked and keeping the left rail expanded (260px) would leave
 *   the center chat column narrower than `MIN_CHAT_WIDTH_WITH_STAGE` (440px).
 */
export function shouldAutoCollapseLeftRail(
  viewportWidth: number,
  stageDocked: boolean,
  dockedWidthPercent: number,
): boolean {
  if (viewportWidth < LEFT_RAIL_AUTO_COLLAPSE_WIDTH) return true;
  if (!stageDocked) return false;
  const stageWidth = Math.max(DOCKED_STAGE_MIN_WIDTH, Math.round((viewportWidth * dockedWidthPercent) / 100));
  const chatWidthWithExpandedRail = viewportWidth - LEFT_RAIL_EXPANDED_WIDTH - stageWidth;
  return chatWidthWithExpandedRail < MIN_CHAT_WIDTH_WITH_STAGE;
}

export const SPLIT_FLOW_MIN_PERCENT = 20;
export const SPLIT_FLOW_MAX_PERCENT = 75;

/**
 * Flowchart height percentage in split view:
 * - <= 3 nodes: 30%
 * - 4–8 nodes: 40%
 * - > 8 nodes: 50%
 * If the user has dragged the splitter, their chosen percentage takes precedence (clamped to [20, 75]).
 */
export function splitFlowHeightPercent(nodeCount: number, userOverridePercent?: number | null): number {
  if (userOverridePercent != null && Number.isFinite(userOverridePercent)) {
    return Math.min(SPLIT_FLOW_MAX_PERCENT, Math.max(SPLIT_FLOW_MIN_PERCENT, Math.round(userOverridePercent * 10) / 10));
  }
  if (nodeCount <= 3) return 30;
  if (nodeCount <= 8) return 40;
  return 50;
}
