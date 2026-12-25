import type { AgentStatus, PlanStatus } from '@agent-office/shared';
import { ENDED_WORD, type ShownStatus } from './shownStatus.ts';

/** 信号灯色彩常量（严格遵循 Design Tokens） */
export const SIGNAL_COLORS = {
  idle: '#52525B',
  running: '#10B981',
  thinking: '#F59E0B',
  error: '#EF4444',
} as const;

export interface StatusMeta {
  color: string;
  label: string;
  isActive: boolean;
}

/** 映射子线程状态至信号灯色与极简中文标签 */
export function getThreadStatusMeta(status: ShownStatus): StatusMeta {
  switch (status) {
    case 'PAUSED':
      // Read as text: the grey of the signals is too dark for that on the dark theme.
      return { color: 'var(--ao-text-secondary)', label: '已暂停', isActive: true };
    case 'RUNNING':
      return { color: SIGNAL_COLORS.running, label: '执行中', isActive: true };
    case 'DISPATCHING':
      return { color: SIGNAL_COLORS.thinking, label: '派发中', isActive: true };
    case 'REVIEWING':
      return { color: SIGNAL_COLORS.thinking, label: '验收中', isActive: true };
    case 'REWORKING':
      return { color: SIGNAL_COLORS.error, label: '返工中', isActive: true };
    case 'DONE':
      return { color: SIGNAL_COLORS.running, label: '已落地', isActive: false };
    case 'ENDED':
      return { color: 'var(--ao-text-secondary)', label: ENDED_WORD, isActive: false };
    case 'FAILED':
      return { color: SIGNAL_COLORS.error, label: '已失败', isActive: false };
    case 'PENDING':
    default:
      return { color: SIGNAL_COLORS.idle, label: '队列中', isActive: false };
  }
}

/** 映射智能体状态至信号灯色与极简中文标签 */
export function getAgentStatusMeta(status: AgentStatus): StatusMeta {
  switch (status) {
    case 'RUNNING':
      return { color: SIGNAL_COLORS.running, label: '执行中', isActive: true };
    case 'PLANNING':
      return { color: SIGNAL_COLORS.thinking, label: '规划中', isActive: true };
    case 'AWAITING_PLAN_APPROVAL':
      return { color: SIGNAL_COLORS.thinking, label: '待确认', isActive: true };
    case 'REWORKING':
      return { color: SIGNAL_COLORS.error, label: '返工中', isActive: true };
    case 'OFFLINE':
      return { color: SIGNAL_COLORS.idle, label: '未就绪', isActive: false };
    case 'IDLE':
    default:
      return { color: SIGNAL_COLORS.idle, label: '闲置', isActive: false };
  }
}

/** 映射全局会话方案状态 */
export function getPlanStatusMeta(status: PlanStatus): StatusMeta {
  switch (status) {
    case 'PLANNING':
      return { color: SIGNAL_COLORS.thinking, label: '方案规划中', isActive: true };
    case 'AWAITING_PLAN_APPROVAL':
      return { color: SIGNAL_COLORS.thinking, label: '方案待确认', isActive: true };
    case 'EXECUTING':
      return { color: SIGNAL_COLORS.running, label: '并发执行中', isActive: true };
    case 'COMPLETED':
      return { color: SIGNAL_COLORS.running, label: '已收官', isActive: false };
    case 'IDLE':
    default:
      return { color: SIGNAL_COLORS.idle, label: '就绪', isActive: false };
  }
}

/** 格式化毫秒耗时，例如 18200 -> 18.2s */
export function formatDuration(ms?: number): string {
  if (ms === undefined || ms === null || Number.isNaN(ms)) return '--';
  if (ms < 1000) return `${Math.round(ms)}ms`;
  const sec = ms / 1000;
  if (sec < 60) return `${sec.toFixed(1)}s`;
  const min = Math.floor(sec / 60);
  const rem = Math.round(sec % 60);
  return `${min}m${rem.toString().padStart(2, '0')}s`;
}

/** 格式化文件字节大小 */
export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return '0 B';
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/** 格式化时间戳为精确时分秒 HH:mm:ss */
export function formatTimeHms(ts: number): string {
  const d = new Date(ts);
  const hh = d.getHours().toString().padStart(2, '0');
  const mm = d.getMinutes().toString().padStart(2, '0');
  const ss = d.getSeconds().toString().padStart(2, '0');
  return `${hh}:${mm}:${ss}`;
}

/** 格式化相对时间（用于历史会话列表） */
export function formatRelativeTime(ts: number): string {
  const diff = Date.now() - ts;
  if (diff < 60_000) return '刚刚';
  if (diff < 3_600_000) return `${Math.floor(diff / 60_000)}m 前`;
  if (diff < 86_400_000) return `${Math.floor(diff / 3_600_000)}h 前`;
  const d = new Date(ts);
  return `${(d.getMonth() + 1).toString().padStart(2, '0')}-${d
    .getDate()
    .toString()
    .padStart(2, '0')}`;
}

/** 精简工作区路径为面包屑片段（保留最后两到三级路径） */
export function formatWorkspaceSegments(fullPath: string): string[] {
  if (!fullPath) return ['~'];
  const normalized = fullPath.replace(/\\/g, '/');
  // 将 macOS /Users/<name> 或 Linux /home/<name> 简写为 ~
  const homeShortened = normalized
    .replace(/^\/Users\/[^/]+/, '~')
    .replace(/^\/home\/[^/]+/, '~');
  const parts = homeShortened.split('/').filter(Boolean);
  if (parts.length <= 3) return parts;
  return [parts[0], '…', ...parts.slice(-2)];
}

/** 提取智能体简短代号（用于 24px 头像徽章） */
export function getAgentMonogram(displayName: string): string {
  const clean = displayName.trim();
  if (!clean) return 'AG';
  const words = clean.split(/[\s-_]+/).filter(Boolean);
  if (words.length >= 2) {
    return `${words[0][0]}${words[1][0]}`.toUpperCase();
  }
  return clean.slice(0, 2).toUpperCase();
}
