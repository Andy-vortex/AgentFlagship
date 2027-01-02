import { beingAccepted } from './memberState.ts';
import { endedByUser, stateOf } from './shownStatus.ts';
import type { ChatMessage, DeliveryReason, DeliveryReceipt, ThreadNode } from '@agent-office/shared';

type Destination =
  /** `held`: a due sentence that waits to be started, not a plan. */
  | { type: 'approval'; messageId: string; held?: true }
  | { type: 'thread'; threadId: string }
  | { type: 'receipt'; runId: string };
export type DeskAction = Destination & { sessionId: string; key: string; label: string; detail: string };
interface Signal { label: string; action?: DeskAction }
const reasons: Record<DeliveryReason, string> = {
  ACTIVE: '进行中', RETURNED: '已回传', WORK_INCOMPLETE: '任务未完成', CHECK_PERMISSION: '待授权验证',
  REVIEW_UNAVAILABLE: '复核不可用', REVIEW_NOT_PERMITTED: '职位不允许复核', REVIEW_RANK: '复核职级不够', MISSING_DEPENDENCY: '缺少依赖', INCOMPLETE_DIFF: '差异不完整',
  INSUFFICIENT_EVIDENCE: '验收证据不足', REVIEW_GIT_SILENT: 'Git 没回应', REVIEW_GIT_FAILED: 'Git 没给结果', REWORK: '待返工', TARGET_CHANGED: '目标需重验', TARGET_UNKNOWN: '没能核对目标', AWAITING_MERGE: '待合入', PASSED_NOT_MERGED: '通过，没自动合入',
  MERGED: '已合入', NO_CODE: '无代码变更', INTERRUPTED: '已中断', CANCELLED: '已取消',
  TASK_ENDED: '有任务被你中止',
};

/** Read-only projection. A thread exiting successfully never implies that its batch was merged. */
export function deskSignals(sessionId: string | undefined, messages: ChatMessage[], threads: ThreadNode[],
  deliveries: DeliveryReceipt[], connected: boolean) {
  const actions: DeskAction[] = [];
  const byThread = new Map<string, Signal>();
  const accepting = new Set<string>();
  if (!sessionId) return {actions, byThread, accepting};
  const own = threads.filter(t=>t.sessionId === sessionId);
  const latest = new Map<string, DeliveryReceipt>();
  for (const d of deliveries) {
    if (d.sessionId === sessionId && (latest.get(d.runId)?.revision ?? -1) <= d.revision) latest.set(d.runId,d);
  }
  for (const d of latest.values()) if (beingAccepted(d)) accepting.add(d.runId);
  if (!connected) {
    for (const t of own) byThread.set(t.id, {label:'离线快照'});
    return {actions, byThread, accepting};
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
      ...(plan.heldTurn ? {held:true as const, label:'等你开始', detail:plan.originalGoal || '定时任务'} : {label:'待审批', detail:plan.proposedTasks[0]?.title || '主控方案'})});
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
      // Not an error to look into.
      byThread.set(t.id, {label:stateOf(t).desk});
    } else if (t.status === 'FAILED') {
      const action: DeskAction = {type:'thread', sessionId, threadId:t.id, key:'log:'+t.id,
        label:stateOf(t).desk, detail:t.agentName+' · '+t.title};
      actions.push(action);
      byThread.set(t.id, {label:action.label, action});
    } else if (stateOf(t).kind === 'ASKING') {
      const action: DeskAction = {type:'thread', sessionId, threadId:t.id, key:'ask:'+t.id,
        label:stateOf(t).desk, detail:t.title};
      actions.push(action);
      byThread.set(t.id, {label:action.label, action});
    } else if (receipt) {
      byThread.set(t.id, {label:receipt.label, action:receipt});
    } else {
      const settled = d && ['MERGED','NO_CODE','CANCELLED','INTERRUPTED'].includes(d.reason);
      byThread.set(t.id, {label:settled ? reasons[d.reason] : stateOf(t).desk});
    }
  }
  return {actions, byThread, accepting};
}
