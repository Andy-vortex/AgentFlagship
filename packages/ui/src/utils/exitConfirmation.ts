import type { ExecutionReceipt, ExitConfirmation, ThreadNode } from '@agent-office/shared';
import { SIGNAL_COLORS } from './format.ts';

export interface ExitConfirmationView {
  state: ExitConfirmation['state'];
  tone: 'warning' | 'error';
  color: string;
  shortLabel: string;
  /** 放入读屏 live region 的稳定状态播报文字：不随剩余秒数变化，仅在状态出现、切换或消失时变化 */
  announcement: string;
  /** 视觉可见的走动剩余秒数文案：放在 live region 外部并对读屏隐藏 */
  countdownText: string | null;
  pidsLine: string | null;
  outsidersLine: string | null;
  quarantinedPath: string | null;
  quarantineFailed: boolean;
  remainingSeconds: number | null;
  liveRole: 'status' | 'alert';
  ariaLive: 'polite' | 'assertive';
}

export interface ReceiptQuarantineView {
  title: string;
  reason: string;
  path: string | null;
  missingPathNotice: string | null;
  pidsLine: string | null;
}

function formatPidList(pids: readonly number[] | undefined): string | null {
  if (!Array.isArray(pids) || pids.length === 0) return null;
  const valid = pids.filter((n) => Number.isFinite(n));
  return valid.length > 0 ? valid.join('、') : null;
}

function formatTimeoutWindow(timeoutMs: number | undefined): string | null {
  if (typeof timeoutMs !== 'number' || !Number.isFinite(timeoutMs) || timeoutMs <= 0) {
    return null;
  }
  const totalSeconds = Math.max(1, Math.round(timeoutMs / 1000));
  if (totalSeconds >= 60 && totalSeconds % 60 === 0) {
    return `${totalSeconds / 60} 分钟`;
  }
  return `${totalSeconds} 秒`;
}

/**
 * 计算退出确认剩余等待秒数（向上取整，最低 0 秒）。
 * - 缺字段或非有限数值返回 null
 * - 时钟回拨（nowMs < since）按已过 0 毫秒夹紧，避免算出超过 timeoutMs 的剩余时间
 */
export function computeExitConfirmRemainingSeconds(
  confirmation: Partial<Pick<ExitConfirmation, 'since' | 'timeoutMs'>> | undefined,
  nowMs: number,
): number | null {
  if (!confirmation || !Number.isFinite(nowMs)) return null;
  const { since, timeoutMs } = confirmation;
  if (typeof since !== 'number' || !Number.isFinite(since)) return null;
  if (typeof timeoutMs !== 'number' || !Number.isFinite(timeoutMs) || timeoutMs < 0) return null;
  const elapsedMs = Math.max(0, nowMs - since);
  const remainingMs = Math.max(0, timeoutMs - elapsedMs);
  return Math.ceil(remainingMs / 1000);
}

/**
 * 将线程上的退出确认叠加层映射为可直接渲染的中文文案、色调与无障碍属性。
 * 叠加层不存在时返回 null，卡片恢复原样。
 */
export function describeExitConfirmation(
  confirmation: ExitConfirmation | undefined,
  nowMs: number = Date.now(),
): ExitConfirmationView | null {
  if (!confirmation) return null;

  const pidsText = formatPidList(confirmation.pids);
  const outsidersText = formatPidList(confirmation.outsiders);
  const outsidersLine = outsidersText
    ? `占用工作目录的外部程序进程号：${outsidersText}，这些是外部程序，不会被终止`
    : null;

  if (confirmation.state === 'abandoned') {
    const quarantinedPath = confirmation.quarantinedPath?.trim() || null;
    const quarantineFailed = quarantinedPath === null;
    return {
      state: 'abandoned',
      tone: 'error',
      color: SIGNAL_COLORS.error,
      shortLabel: quarantineFailed ? '隔离失败' : '工作区已隔离',
      announcement: quarantineFailed
        ? '已放弃等待，但工作区隔离没有成功'
        : '已放弃等待，工作区已隔离',
      countdownText: null,
      pidsLine: pidsText ? `仍未退出的进程号：${pidsText}` : null,
      outsidersLine,
      quarantinedPath,
      quarantineFailed,
      remainingSeconds: null,
      liveRole: 'alert',
      ariaLive: 'assertive',
    };
  }

  const remainingSeconds = computeExitConfirmRemainingSeconds(confirmation, nowMs);
  const retrySeconds =
    typeof confirmation.retryMs === 'number' &&
    Number.isFinite(confirmation.retryMs) &&
    confirmation.retryMs > 0
      ? Math.max(1, Math.round(confirmation.retryMs / 1000))
      : null;
  const timeoutWindow = formatTimeoutWindow(confirmation.timeoutMs);

  const retryClause =
    retrySeconds !== null
      ? `本地服务每 ${retrySeconds} 秒自动重试`
      : '本地服务正在自动重试';
  const timeoutClause =
    timeoutWindow !== null
      ? `约 ${timeoutWindow}内会放弃并隔离工作区`
      : '到期后会放弃并隔离工作区';
  const announcement = `进程尚未停干净，${retryClause}，${timeoutClause}`;

  const countdownText =
    remainingSeconds === null
      ? null
      : remainingSeconds === 0
        ? '即将隔离'
        : `还剩约 ${remainingSeconds} 秒`;

  return {
    state: 'unconfirmed',
    tone: 'warning',
    color: SIGNAL_COLORS.thinking,
    shortLabel: '退出未确认',
    announcement,
    countdownText,
    pidsLine: pidsText ? `仍在运行的进程号：${pidsText}` : null,
    outsidersLine,
    quarantinedPath: null,
    quarantineFailed: false,
    remainingSeconds,
    liveRole: 'status',
    ariaLive: 'polite',
  };
}

/**
 * 将回执里的隔离记录映射为中文展示模型。
 */
export function describeReceiptQuarantine(
  quarantine: ExecutionReceipt['quarantine'],
): ReceiptQuarantineView | null {
  if (!quarantine) return null;
  const path = quarantine.path?.trim() || null;
  const reason = quarantine.reason?.trim() || '退出未确认到期，本地服务已放弃等待';
  const pidsText = formatPidList(quarantine.pids);
  return {
    title: '工作区已隔离',
    reason,
    path,
    missingPathNotice: path ? null : '隔离路径未记录',
    pidsLine: pidsText ? `相关进程号：${pidsText}` : null,
  };
}

/**
 * 处理 THREAD_UPDATED 事件：按线程 ID 整体替换，不与旧对象浅合并，
 * 以确保退出确认完成后服务端去掉的 exitConfirmation 字段不会残留。
 */
export function applyThreadUpdated(
  threads: readonly ThreadNode[],
  incoming: ThreadNode,
): ThreadNode[] {
  const exists = threads.some((t) => t.id === incoming.id);
  return exists
    ? threads.map((t) => (t.id === incoming.id ? incoming : t))
    : [...threads, incoming];
}
