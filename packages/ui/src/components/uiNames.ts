// The words the whole app uses for the same things (block P3c), in one place so the conversation header,
// the workspace window, the command palette and the screen-reader labels cannot drift apart again.
// Pure, so the unit tests check it under node.
import type { PlanStatus, ProjectCard } from '@agent-office/shared';
import type { ViewMode, WsConnectionStatus } from '../store/useOfficeStore';
import { TONE_NAMES, type MemberNow } from '../utils/memberState.ts';
import { shownStatus, stateNamed, type MemberState, type ShownStatus } from '../utils/shownStatus.ts';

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

/** Unified Chinese names for concepts shared across the left rail, roster, settings, and inspector. */
export const UI_TERMS = Object.freeze({
  /** Ready/installed member state (was variously 「可用」「在岗」「已就绪」). */
  memberReady: '可用',
  /** Team lead role (was variously 「带队拆任务」「主控」). */
  leaderRole: '主控',
  /** Right inspector drawer title (opened by the 「过程」 button; was 「实时终端与代码工作树」). */
  processDrawerTitle: '执行过程与代码改动',
  /** Inspector tab labels (was 「实时终端」「代码工作树」「任务指令」). */
  processTabTerminal: '实时输出',
  processTabFiles: '代码改动',
  processTabSpec: '任务说明',
  /** The center conversation area (was 「主聊天窗」). */
  conversationArea: '对话区',
  /** Settings tabs (was 「CLI 工具」「模型与 API」「Skill / MCP」). */
  settingsCli: '本地工具',
  settingsProviders: '在线模型',
  settingsSkills: '技能与扩展',
  /** Fallback display name when a model id is empty or an internal placeholder like `default-model`. */
  defaultModel: '默认模型',
  /** Chinese unit for token usage (was 「Token」). */
  usageUnit: '词元',
  /** Composer footer hint phrases (kept as segments so narrow columns wrap between phrases, never mid-word). */
  composerHintNoLeader: '还没有能带队的成员，先去添加一位',
  composerHintApprovalLead: '动手前，',
  composerHintApprovalAction: '先出方案，',
  composerHintApprovalConfirm: '你点头再做',
  composerHintDirectLead: '动手前不出方案，',
  composerHintDirectAction: '直接分派',
  /** Two-character Chinese status labels for flowchart nodes (supervisor & task nodes). */
  flowStatusIdle: '就绪',
  flowStatusPlanning: '规划',
  flowStatusWaiting: TONE_NAMES.waiting,
  flowStatusAbsent: '不在',
  flowStatusWorking: stateNamed('RUNNING').node,
  flowStatusDone: stateNamed('DONE').node,
  flowStatusPending: stateNamed('PENDING').node,
  flowStatusDispatching: stateNamed('DISPATCHING').node,
  flowStatusReviewing: stateNamed('REVIEWING').node,
  flowStatusReworking: stateNamed('REWORKING').node,
  flowStatusFailed: stateNamed('FAILED').node,
});

/** The leader's node in the flowchart: what memberNow says; only where that has no name does the plan add whether all is done. */
export function flowLeaderLabel({ why, tone, name }: Pick<MemberNow, 'why' | 'tone' | 'name'>, planStatus: PlanStatus): string {
  if (why === 'planning') return UI_TERMS.flowStatusPlanning;
  if (tone === 'absent') return UI_TERMS.flowStatusAbsent;
  return name ?? (tone === 'done' || planStatus === 'COMPLETED' ? UI_TERMS.flowStatusDone : UI_TERMS.flowStatusIdle);
}

/** The leader in the chart of a run that is not the newest: what its own task there came to, or that it led it. */
export function flowLeaderThen({ name, thread, why }: Pick<MemberNow, 'name' | 'thread' | 'why'>): string {
  return name ?? (thread && why !== 'idle' ? flowThreadStatusLabel(shownStatus(thread)) : '带队');
}

/** Before whatever was so when the kernel was last there. */
export const BEFORE = '断开前：';

/** Over the output of a task: what comes, or why nothing does. Without the kernel nothing does, so it is only what the task was at. */
export function inspectorOutput({ why, action }: Pick<MemberNow, 'why' | 'action'>, state: MemberState, connected: boolean): string {
  const words = why === 'receipt' ? `等你处理：${action!.label}` : connected ? state.output : state.chat;
  return connected ? words : BEFORE + words;
}

/** What waits for the user in the overview of projects: a plan, or a due sentence, which is none. */
export function approvalLabel(item: ProjectCard['approvals'][number], title: string): string {
  return item.held ? `等你点开始 → ${title}` : `待确认 → ${title} · ${item.planId.slice(-8)}`;
}

/** Two-character Chinese status label for a task node in the 2D flowchart. */
export function flowThreadStatusLabel(status: ShownStatus): string {
  return stateNamed(status).node;
}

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
  pausedCount = 0,
  partly: Pick<MemberState, 'list'> & { count: number } | null = null,
): { text: string; live: boolean } | null {
  if (activeCount <= 0 && pausedCount <= 0 && !partly) return null;
  const live = isWsConnected(wsStatus);
  const parts: string[] = [];
  if (activeCount > 0) parts.push(live ? `${activeCount} 件在做` : `${activeCount} 个在跑`);
  if (pausedCount > 0) parts.push(`${pausedCount} 件${stateNamed('PAUSED').list}`);
  if (partly) parts.push(`${partly.count} 件${partly.list}`);
  return { text: `${live ? '' : '断开前 '}${parts.join(' · ')}`, live: live && activeCount > 0 };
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
    text: busyCount > 0 ? `${BEFORE}${busyCount} 人在忙` : `${BEFORE}${readyCount} 人可用`,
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

/** 验收环境里的锁文件和脚本。git 没回应时读到的空列表不等于“没有”。 */
export function preflightWords(p: { locks: string[]; scripts: string[]; unread?: boolean }): { locks: string; scripts: string } {
  return {
    locks: p.locks.join('、') || (p.unread ? '锁文件没能读到' : '无锁文件'),
    scripts: p.scripts.join('、') || (p.unread ? '没能读到' : '无可用脚本'),
  };
}
