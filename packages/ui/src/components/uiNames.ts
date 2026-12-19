// The words the whole app uses for the same things (block P3c), in one place so the conversation header,
// the workspace window, the command palette and the screen-reader labels cannot drift apart again.
// Pure, so the unit tests check it under node.
import type { ViewMode, WsConnectionStatus } from '../store/useOfficeStore';

/** The four ways to look at a conversation. The conversation header's buttons set these names. */
export const VIEW_NAMES: Readonly<Record<ViewMode, string>> = { '2d': '流程', '3d': '办公室', list: '名单', split: '分屏' };

/** One line on what each view shows (tooltips, the command palette's second line). */
export const VIEW_HINTS: Readonly<Record<ViewMode, string>> = {
  '2d': '谁在做哪件事，画成一张图',
  '3d': '大家坐在办公室里的样子',
  list: '每个人在做什么，列成一张表',
  split: '流程和办公室上下一起看',
};

/** The views in the order every switch shows them. */
export const VIEW_ORDER: readonly ViewMode[] = ['2d', '3d', 'list', 'split'];

/** Shared connection check for live indicators across the rail, header and workspace bar. */
export function isWsConnected(wsStatus: WsConnectionStatus): boolean {
  return wsStatus === 'connected';
}

/**
 * The active-thread badge on the workspace title bar (DockedWorkspacePanel and FloatingWorkspaceWindow).
 * Hidden when 0; live green while connected; muted secondary text saying "before disconnect" otherwise.
 */
export function workspaceActiveBadge(
  activeCount: number,
  wsStatus: WsConnectionStatus,
): { text: string; live: boolean } | null {
  if (activeCount <= 0) return null;
  if (isWsConnected(wsStatus)) return { text: `${activeCount} 件在做`, live: true };
  return { text: `断开前 ${activeCount} 个在跑`, live: false };
}

/**
 * Summary text at the top of the left team rail (TeamUsage).
 * Connected: 「N 人在忙 · M 人可用」 (or 「M 人可用」 when 0 busy).
 * Disconnected: muted secondary 「断开前：N 人在忙」 (or 「断开前：M 人可用」 when 0 busy).
 */
export function teamUsageSummary(
  busyCount: number,
  readyCount: number,
  wsStatus: WsConnectionStatus,
): { text: string; live: boolean } {
  if (isWsConnected(wsStatus)) {
    return {
      text: busyCount > 0 ? `${busyCount} 人在忙 · ${readyCount} 人可用` : `${readyCount} 人可用`,
      live: true,
    };
  }
  return {
    text: busyCount > 0 ? `断开前：${busyCount} 人在忙` : `断开前：${readyCount} 人可用`,
    live: false,
  };
}

/** Blue active dot beside the inspector toggle in ConversationHeader: hidden while disconnected. */
export function showInspectorLiveDot(hasLiveThread: boolean, wsStatus: WsConnectionStatus): boolean {
  return hasLiveThread && isWsConnected(wsStatus);
}

const CJK = /[\u2E80-\u9FFF\uF900-\uFAFF]/u;
const LATIN = /[A-Za-z0-9]/;

function needsSpace(left: string, right: string): boolean {
  return (CJK.test(left) && LATIN.test(right)) || (LATIN.test(left) && CJK.test(right));
}

/**
 * Join the pieces of a sentence that holds a name, with a space wherever Chinese meets a Latin letter or a
 * digit at a seam: ['修改', 'Claude Code', '的资料'] → 「修改 Claude Code 的资料」, ['修改', '小林', '的资料'] →
 * 「修改小林的资料」. Only the seams are touched; the name itself stays as the user wrote it.
 */
export function joinWithName(parts: readonly string[]): string {
  let out = '';
  for (const part of parts) {
    if (!part) continue;
    if (out && needsSpace(out[out.length - 1], part[0])) out += ' ';
    out += part;
  }
  return out;
}
