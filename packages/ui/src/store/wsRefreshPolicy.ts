import type { ChatMessage, WsServerEvent } from '@agent-office/shared';

/**
 * 普通聊天文字或纯流式中间态消息，不会改变恢复区 / 交付面板 / 工作台待批项。
 * 凡涉及方案卡、系统事件、线程卡片、执行反馈落盘（非流式或关联线程）以及任何未识别类型，
 * 均返回 false（保守保持触发重拉）。
 */
export function isPlainChatMessage(msg: ChatMessage): boolean {
  if (msg.type === 'USER_TEXT') return true;
  if (msg.streaming && !msg.planPayload) {
    if (msg.type === 'EXECUTION_FEEDBACK' && !msg.linkedThreadId) return true;
    if (msg.type === 'SUPERVISOR_PLAN') return true;
  }
  return false;
}

/** 该 WebSocket 事件是否可能改变工作台（待批方案 / 运行轮次 / 交付状态 / 会话摘要），需触发 refreshBoardSoon()。 */
export function shouldRefreshWorkbenchForWsEvent(event: WsServerEvent): boolean {
  switch (event.type) {
    case 'SESSION_RESUMED':
    case 'SESSION_UPDATED':
    case 'THREAD_UPDATED':
    case 'BATCH_REVIEW_UPDATED':
      return true;
    case 'MESSAGE_ADDED':
    case 'MESSAGE_UPDATED':
      return !isPlainChatMessage(event.message);
    default:
      return false;
  }
}

export interface RecoveryRefreshContext {
  activeSessionId?: string;
  threadStatusChanged?: boolean;
  duplicateMessage?: boolean;
}

/** 该 WebSocket 事件是否可能改变当前会话的恢复区 / 交付面板，需触发 scheduleRecoveryRefresh()。 */
export function shouldRefreshRecoveryForWsEvent(
  event: WsServerEvent,
  ctx: RecoveryRefreshContext = {},
): boolean {
  const { activeSessionId, threadStatusChanged, duplicateMessage } = ctx;
  switch (event.type) {
    case 'SESSION_UPDATED':
      return Boolean(activeSessionId && event.session.id === activeSessionId);
    case 'THREAD_HANDOFF':
    case 'BATCH_REVIEW_UPDATED':
      return Boolean(activeSessionId && event.sessionId === activeSessionId);
    case 'THREAD_UPDATED':
      return Boolean(
        activeSessionId &&
          event.thread.sessionId === activeSessionId &&
          threadStatusChanged,
      );
    case 'MESSAGE_ADDED':
      if (!activeSessionId || event.message.sessionId !== activeSessionId || duplicateMessage) {
        return false;
      }
      return !isPlainChatMessage(event.message);
    case 'MESSAGE_UPDATED': {
      if (!activeSessionId || event.message.sessionId !== activeSessionId) return false;
      const msg = event.message;
      if (isPlainChatMessage(msg)) return false;
      if (msg.type === 'PLAN_APPROVAL_CARD' || Boolean(msg.planPayload)) return true;
      if (msg.type === 'EXECUTION_FEEDBACK' && !msg.streaming && Boolean(msg.linkedThreadId)) {
        return true;
      }
      return false;
    }
    default:
      return false;
  }
}
