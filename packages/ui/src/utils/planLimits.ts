// Pure conversion from kernel PlanCardShown.limits into colorblind-safe display items.
// Reasons always come verbatim from the kernel; when absent or blank, fall back to 「受职位限制」 without guessing.
import type { OrgAssignmentRefusal, OrgRefusalRule, PlanLimits } from '@agent-office/shared';

export type PlanLimitCategory = 'cannot_take' | 'narrow_scope' | 'stricter_cap' | 'quota_full';
export type PlanLimitBorder = 'solid' | 'dashed' | 'dotted' | 'double';

export interface PlanLimitItem {
  key: string;
  taskId: string;
  taskTitle: string;
  source: 'refused' | 'nobody';
  agentId?: string;
  rule?: OrgRefusalRule;
  ruleLabel: string;
  category: PlanLimitCategory;
  categoryLabel: string;
  borderStyle: PlanLimitBorder;
  /** Exact kernel reason, or FALLBACK_LIMIT_REASON when the kernel gave none. */
  reason: string;
  ariaLabel: string;
}

export const FALLBACK_LIMIT_REASON = '受职位限制';
export const PLAN_LIMITS_COLLAPSE_THRESHOLD = 3;

const CATEGORY_META: Record<PlanLimitCategory, { label: string; borderStyle: PlanLimitBorder }> = {
  cannot_take: { label: '不能接', borderStyle: 'solid' },
  narrow_scope: { label: '范围受限', borderStyle: 'dashed' },
  stricter_cap: { label: '上限更严', borderStyle: 'dotted' },
  quota_full: { label: '名额不够', borderStyle: 'double' },
};

const RULE_LABELS: Record<OrgRefusalRule, string> = {
  P1: 'P1 · 允许当主控',
  P2: 'P2 · 允许复核',
  P3: 'P3 · 允许接改文件任务',
  P4: 'P4 · 可接任务类型',
  P5: 'P5 · 允许自动派工',
  P6: 'P6 · 允许派工建议',
  P7: 'P7 · 允许 @ 直接派活',
  P8: 'P8 · 允许主控工具派活',
  P9: 'P9 · 允许出错时接手',
  P10: 'P10 · 写入文件夹范围',
  P11: 'P11 · 单任务时限',
  P12: 'P12 · 每轮任务上限',
  P13: 'P13 · 单任务返工上限',
  P14: 'P14 · 可用技能范围',
  P15: 'P15 · 可用 MCP 工具范围',
  G1: 'G1 · 主控只能派给下属',
  G2: 'G2 · 复核人职级需更高',
};

export function classifyLimitRule(rule?: OrgRefusalRule): PlanLimitCategory {
  if (rule === 'P12') return 'quota_full';
  if (rule === 'P10' || rule === 'P14' || rule === 'P15') return 'narrow_scope';
  if (rule === 'P11' || rule === 'P13') return 'stricter_cap';
  return 'cannot_take';
}

export function ruleLabelOf(rule?: OrgRefusalRule): string {
  return rule ? (RULE_LABELS[rule] ?? rule) : '职位限制';
}

function kernelReason(message: string | null | undefined): string {
  const trimmed = typeof message === 'string' ? message.trim() : '';
  return trimmed || FALLBACK_LIMIT_REASON;
}

export function formatRefusalLimit(refusal: OrgAssignmentRefusal, taskTitle = refusal.taskId): PlanLimitItem {
  const category = classifyLimitRule(refusal.rule);
  const meta = CATEGORY_META[category];
  const ruleLabel = ruleLabelOf(refusal.rule);
  const reason = kernelReason(refusal.message);
  return {
    key: `refused:${refusal.taskId}:${refusal.agentId}:${refusal.rule}`,
    taskId: refusal.taskId,
    taskTitle,
    source: 'refused',
    agentId: refusal.agentId,
    rule: refusal.rule,
    ruleLabel,
    category,
    categoryLabel: meta.label,
    borderStyle: meta.borderStyle,
    reason,
    ariaLabel: `${meta.label}（${ruleLabel}）：${reason}`,
  };
}

export function formatPlanLimits(
  limits: PlanLimits | null | undefined,
  tasks: readonly { id: string; title: string }[],
): {
  items: PlanLimitItem[];
  byTask: Map<string, PlanLimitItem[]>;
  refusedByTask: Map<string, OrgAssignmentRefusal>;
} {
  const items: PlanLimitItem[] = [];
  const byTask = new Map<string, PlanLimitItem[]>();
  const refusedByTask = new Map<string, OrgAssignmentRefusal>();
  if (!limits) return { items, byTask, refusedByTask };

  const titleOf = (id: string) => tasks.find((t) => t.id === id)?.title ?? id;
  const push = (item: PlanLimitItem) => {
    items.push(item);
    const list = byTask.get(item.taskId);
    if (list) list.push(item);
    else byTask.set(item.taskId, [item]);
  };

  for (const refusal of limits.refused ?? []) {
    if (!refusedByTask.has(refusal.taskId)) refusedByTask.set(refusal.taskId, refusal);
    push(formatRefusalLimit(refusal, titleOf(refusal.taskId)));
  }

  for (const entry of limits.nobody ?? []) {
    const meta = CATEGORY_META.cannot_take;
    const reason = kernelReason(entry.message);
    push({
      key: `nobody:${entry.taskId}`,
      taskId: entry.taskId,
      taskTitle: titleOf(entry.taskId),
      source: 'nobody',
      ruleLabel: '职位限制',
      category: 'cannot_take',
      categoryLabel: meta.label,
      borderStyle: meta.borderStyle,
      reason,
      ariaLabel: `${meta.label}（职位限制）：${reason}`,
    });
  }

  return { items, byTask, refusedByTask };
}
