import { shownStatus, type ShownStatus } from './shownStatus.ts';
import type { ChatMessage, DeliveryReason, DeliveryReceipt, ThreadNode } from '@agent-office/shared';

type Destination =
  | { type: 'approval'; messageId: string }
  | { type: 'thread'; threadId: string }
  | { type: 'receipt'; runId: string };
export type DeskAction = Destination & { sessionId: string; key: string; label: string; detail: string };
interface Signal { label: string; action?: DeskAction }
const states: Record<ShownStatus, string> = {
  PAUSED: '已暂停',
  PENDING: '排队中', DISPATCHING: '派发中', RUNNING: '执行中', REVIEWING: '复核中',
  REWORKING: '返工中', DONE: '已回传', FAILED: '执行异常',
};
const reasons: Record<DeliveryReason, string> = {
  ACTIVE: '进行中', RETURNED: '已回传', WORK_INCOMPLETE: '任务未完成', CHECK_PERMISSION: '待授权验证',
  REVIEW_UNAVAILABLE: '复核不可用', REVIEW_NOT_PERMITTED: '职位不允许复核', REVIEW_RANK: '复核职级不够', MISSING_DEPENDENCY: '缺少依赖', INCOMPLETE_DIFF: '差异不完整',
  INSUFFICIENT_EVIDENCE: '验收证据不足', REWORK: '待返工', TARGET_CHANGED: '目标需重验', AWAITING_MERGE: '待合入',
  MERGED: '已合入', NO_CODE: '无代码变更', INTERRUPTED: '已中断', CANCELLED: '已取消',
  TASK_ENDED: '有任务被你中止',
};

/** Whether the user ended this task (the reason the kernel writes then): not an error to look into. */
export function endedByUser(t: Pick<ThreadNode, 'status' | 'reworkReason'>): boolean {
  return t.status === 'FAILED' && t.reworkReason === '用户手动终止';
}

/** Read-only projection. A thread exiting successfully never implies that its batch was merged. */
export function deskSignals(sessionId: string | undefined, messages: ChatMessage[], threads: ThreadNode[],
  deliveries: DeliveryReceipt[], connected: boolean) {
  const actions: DeskAction[] = [];
  const byThread = new Map<string, Signal>();
  if (!sessionId) return {actions, byThread};
  const own = threads.filter(t=>t.sessionId === sessionId);
  if (!connected) {
    for (const t of own) byThread.set(t.id, {label:'离线快照'});
    return {actions, byThread};
  }
  const plans = new Map<string, ChatMessage>();
  for (const m of messages) {
    if (m.sessionId !== sessionId || !m.planPayload?.planId ||
      (m.type !== 'PLAN_APPROVAL_CARD' && m.type !== 'SUPERVISOR_PLAN')) continue;
    plans.set(m.planPayload.planId, m);
  }
  for (const m of plans.values()) {
    const plan = m.planPayload;
    if (plan?.status !== 'PENDING') continue;
    actions.push({type:'approval', sessionId, messageId:m.id, key:'plan:'+m.id+':'+plan.revisionCount,
      label:'待审批', detail:plan.proposedTasks[0]?.title || '主控方案'});
  }
  const latest = new Map<string, DeliveryReceipt>();
  for (const d of deliveries) {
    if (d.sessionId === sessionId && (latest.get(d.runId)?.revision ?? -1) <= d.revision) latest.set(d.runId,d);
  }
  const receipts = new Map<string, DeskAction>();
  for (const d of latest.values()) {
    if (!d.attention) continue;
    const action: DeskAction = {type:'receipt', sessionId, runId:d.runId, key:'run:'+d.runId+':'+d.revision,
      label:reasons[d.reason], detail:'批次 '+d.runId.slice(-8)};
    actions.push(action);
    receipts.set(d.runId, action);
  }
  for (const t of own) {
    const d = t.runId ? latest.get(t.runId) : undefined;
    const receipt = d && receipts.get(d.runId);
    if (endedByUser(t)) {
      byThread.set(t.id, {label:'已中止'});
    } else if (t.status === 'FAILED') {
      const action: DeskAction = {type:'thread', sessionId, threadId:t.id, key:'log:'+t.id,
        label:states.FAILED, detail:t.agentName+' · '+t.title};
      actions.push(action);
      byThread.set(t.id, {label:action.label, action});
    } else if (receipt) {
      byThread.set(t.id, {label:receipt.label, action:receipt});
    } else {
      const settled = d && ['MERGED','NO_CODE','CANCELLED','INTERRUPTED'].includes(d.reason);
      byThread.set(t.id, {label:settled ? reasons[d.reason] : states[shownStatus(t)]});
    }
  }
  return {actions, byThread};
}
