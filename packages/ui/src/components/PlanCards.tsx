import { TeamTemplates } from './TeamTemplates';
import React, { useMemo, useState } from 'react';
import ReactMarkdown from 'react-markdown';
import remarkGfm from 'remark-gfm';
import { Check, ChevronDown, Loader2, Pencil, Puzzle, ShieldCheck, Terminal, X } from 'lucide-react';
import { SUPERVISOR_STREAM_THREAD_ID, type ChatMessage, type PlanPayload } from '@agent-office/shared';
import { RouteStageBadge, ThinkingLevelBadge } from './ThinkingLevelBadge';
import { DispatchAdvice } from './DispatchAdvice';
import type { DispatchSelection, TeamPreview } from '@agent-office/shared';
import { RoutePreview } from './RunEconomics';
import { useOfficeStore } from '../store/useOfficeStore';
import { formatTimeHms } from '../utils/format';
import { CliBrandIcon, getCliTheme } from '../utils/cliTheme';
import { sanitizePlanMarkdownForDisplay } from './ChatFormatting';
import { useSmoothStreamText } from './ChatStreaming';

/** 方案流式编排中占位卡片（默认仅显示精简状态，按需展开中间思考文本） */
export const StreamingPlanCard: React.FC<{ message: ChatMessage }> = ({ message }) => {
  const selectThread = useOfficeStore((s) => s.selectThread);
  const [showThinking, setShowThinking] = useState(false);
  const smoothPlan = useSmoothStreamText(message.content, Boolean(message.streaming));

  return (
    <div className="bg-ao-surface border border-ao-hairline rounded-lg overflow-hidden">
      <div className="h-[2px] w-full bg-amber-500 animate-pulse" />
      <div className="px-3.5 py-2.5 flex flex-wrap items-center justify-between gap-x-2 gap-y-1.5 text-ao-title">
        <div className="flex items-center gap-2 min-w-0 flex-1">
          <Loader2 className="w-4 h-4 animate-spin text-amber-500 shrink-0" />
          <span className="font-medium text-ao-primary truncate">
            {message.senderName || '皇冠主控'} · 正在思考并拆解当前任务...
          </span>
        </div>
        <div className="flex flex-wrap items-center gap-1.5 shrink-0 ml-auto">
          <button
            type="button"
            onClick={() => setShowThinking((v) => !v)}
            className="h-7 px-2.5 rounded bg-ao-canvas hover:bg-ao-active border border-ao-hairline text-ao-body text-ao-secondary hover:text-ao-primary flex items-center gap-1 whitespace-nowrap cursor-pointer"
          >
            <span>{showThinking ? '隐藏思考过程' : '查看思考过程'}</span>
            <ChevronDown
              className={`w-3.5 h-3.5 transition-transform ${showThinking ? 'rotate-180' : ''}`}
            />
          </button>
          <button
            type="button"
            onClick={() => selectThread(SUPERVISOR_STREAM_THREAD_ID, true, true, 'terminal')}
            className="h-7 px-2.5 rounded bg-ao-canvas hover:bg-ao-active border border-ao-hairline text-ao-body text-ao-secondary hover:text-ao-primary flex items-center gap-1 whitespace-nowrap cursor-pointer"
          >
            <Terminal className="w-3.5 h-3.5 text-ao-accent" />
            <span>实时终端</span>
          </button>
        </div>
      </div>
      {showThinking && (
        <div className="px-3.5 py-2.5 border-t border-ao-hairline ao-markdown text-ao-body max-h-[260px] overflow-y-auto">
          <ReactMarkdown remarkPlugins={[remarkGfm]}>{smoothPlan}</ReactMarkdown>
          <span
            aria-hidden="true"
            className="inline-block w-1.5 h-3.5 ml-1 align-middle bg-amber-500 animate-pulse rounded-xs"
          />
        </div>
      )}
    </div>
  );
};

/** 方案确认单精密卡片子组件（默认突出展示当前任务拆解，思考与方案详情按需展开） */
export const PlanApprovalCard: React.FC<{
  message: ChatMessage;
  plan: PlanPayload;
}> = ({ message, plan }) => {
  const approvePlan = useOfficeStore((s) => s.approvePlan);
  const revisePlan = useOfficeStore((s) => s.revisePlan);
  const cancelPlan = useOfficeStore((s) => s.cancelPlan);

  const [reviseMode, setReviseMode] = useState(false);
  const [feedback, setFeedback] = useState('');
  const [submitting, setSubmitting] = useState(false);
  const [showDetails, setShowDetails] = useState(false);
  const [cardExpanded, setCardExpanded] = useState(false);
  const [selection,setSelection]=useState<DispatchSelection>();
  const [team,setTeam]=useState<TeamPreview>();
  const [checkingTeam,setCheckingTeam]=useState(false);
  const [editingTeam,setEditingTeam]=useState(false);
  const choices=team?.assignments ?? selection?.choices ?? [];
  const locks=Object.fromEntries(choices.flatMap(choice=>{
    const id=choice.member;
    return id ? [[choice.taskId,id]] : [];
  }));
  const [previewBudget,setPreviewBudget]=useState('');
  const overBudget=previewBudget!=='' && (!Number.isInteger(Number(previewBudget)) || Number(previewBudget)<plan.proposedTasks.length);

  const cleanedPlanMarkdown = useMemo(
    () => sanitizePlanMarkdownForDisplay(plan.planMarkdown),
    [plan.planMarkdown],
  );
  const hasDetails = cleanedPlanMarkdown.length > 0;
  const detailsVisible = plan.proposedTasks.length === 0 ? hasDetails : showDetails && hasDetails;

  const isPending = plan.status === 'PENDING';
  const topLineColor =
    plan.status === 'APPROVED'
      ? '#10B981'
      : plan.status === 'CANCELLED'
        ? '#EF4444'
        : '#F59E0B';

  const statusText =
    plan.status === 'APPROVED'
      ? '已批准'
      : plan.status === 'REVISION_REQUESTED'
        ? '已提交修订'
        : plan.status === 'CANCELLED'
          ? '已取消'
          : plan.proposedTasks.length ? '待确认' : '规划受阻';

  // 非待确认状态的方案书默认收起为单行极简胶囊，避免与下方正式回答形成双卡堆叠
  if (!isPending && !cardExpanded) {
    return (
      <div className="flex items-center justify-between gap-2 px-3 py-1.5 rounded-lg  border border-ao-hairline text-ao-body">
        <div className="flex items-center gap-2 min-w-0">
          <span
            className="w-1.5 h-1.5 rounded-full shrink-0"
            style={{ backgroundColor: topLineColor }}
          />
          <span className="text-ao-secondary font-medium truncate">
            {plan.planningInfo?.source === 'template' ? '本地模板方案' : plan.skillName ? `执行方案 [${plan.skillName}]` : '执行方案'}
            {plan.planningInfo && plan.planningInfo.stageCount > 1 && ` · 阶段 ${plan.planningInfo.stage}/${plan.planningInfo.stageCount}`}
          </span>
          <span style={{ color: topLineColor }} className="shrink-0 font-medium">
            · {statusText}
          </span>
          {plan.proposedTasks.length > 0 && (
            <span className="text-ao-muted font-mono-tabular shrink-0">
              ({plan.proposedTasks.length} 项任务)
            </span>
          )}
        </div>
        <div className="flex items-center gap-2 shrink-0">
          <button
            type="button"
            onClick={() => setCardExpanded(true)}
            className="text-ao-caption text-ao-muted hover:text-ao-primary flex items-center gap-0.5 cursor-pointer whitespace-nowrap"
          >
            <span>展开方案</span>
            <ChevronDown className="w-3 h-3" />
          </button>
          <span className="text-ao-caption text-ao-muted font-mono-tabular whitespace-nowrap">
            {formatTimeHms(message.timestamp)}
          </span>
        </div>
      </div>
    );
  }

  const handlePlanAction = async () => {
    if(overBudget || checkingTeam || editingTeam) return;
    setSubmitting(true);
    try {
      if (plan.proposedTasks.length === 0) {
        await revisePlan(plan.planId, '请保留原目标和附件，重新生成可执行方案。', message.id);
        return;
      }
      await approvePlan(plan.planId, message.id, undefined, plan.revisionCount, selection, team && {stamp:team.stamp,template:team.template});
    } finally {
      setSubmitting(false);
    }
  };

  const handleSubmitRevise = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!feedback.trim()) return;
    setSubmitting(true);
    try {
      await revisePlan(plan.planId, feedback.trim(), message.id);
      setFeedback('');
      setReviseMode(false);
    } finally {
      setSubmitting(false);
    }
  };

  const handleCancel = async () => {
    setSubmitting(true);
    try {
      await cancelPlan(plan.planId, message.id);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div data-pending-plan={isPending || undefined} className="bg-ao-surface border border-ao-hairline rounded-lg overflow-hidden">
      <div className="h-[2px] w-full" style={{ backgroundColor: topLineColor }} />

      {/* 卡片顶栏：采用弹性换行布局，避免多徽章与右侧操作区在窄宽下重叠或裁切 */}
      <div className="px-3.5 py-2.5 border-b border-ao-hairline flex flex-wrap items-center justify-between gap-x-2.5 gap-y-1.5">
        <div className="flex flex-wrap items-center gap-x-2 gap-y-1 min-w-0 flex-1 text-ao-title">
          <span className="inline-flex items-center gap-1.5 min-w-0 max-w-full">
            <Puzzle className="w-3.5 h-3.5 text-ao-muted shrink-0" />
            <span className="text-ao-primary font-medium truncate">
              {plan.skillName ? `已挂载 [${plan.skillName}]` : '主控执行方案书'}
            </span>
          </span>
          {plan.prerequisiteSkills && plan.prerequisiteSkills.length > 0 && (
            <span
              title={`本轮前置技能：${plan.prerequisiteSkills.join('、')}`}
              className="shrink-0 inline-flex items-center gap-1 px-1.5 py-0.5 rounded bg-amber-500/12 border border-amber-500/30 text-ao-caption text-amber-700 dark:text-amber-300 font-medium whitespace-nowrap"
            >
              <ShieldCheck className="w-3 h-3 shrink-0" />
              <span>
                前置: {plan.prerequisiteSkills[0]}
                {plan.prerequisiteSkills.length > 1
                  ? ` +${plan.prerequisiteSkills.length - 1}`
                  : ''}
              </span>
            </span>
          )}
          <span className="text-ao-muted shrink-0">·</span>
          <span style={{ color: topLineColor }} className="font-medium shrink-0 whitespace-nowrap">
            {statusText}
          </span>
          {plan.revisionCount > 0 && (
            <span className="text-ao-caption px-1.5 py-0.2 rounded bg-ao-elevated border border-ao-hairline text-ao-secondary font-mono-tabular shrink-0 whitespace-nowrap">
              v{plan.revisionCount + 1}
            </span>
          )}
          {plan.thinkingLevel && (
            <ThinkingLevelBadge
              level={plan.thinkingLevel}
              reason={plan.thinkingReason}
              testId="plan-thinking-badge"
            />
          )}
          {plan.workerRoutePreview && (
            <RouteStageBadge
              stage={plan.workerRoutePreview.stage}
              modelId={plan.workerRoutePreview.modelId}
              reason={plan.workerRoutePreview.reason}
              fallbackTrail={plan.workerRoutePreview.fallbackTrail}
              testId="plan-worker-route-badge"
            />
          )}
        </div>
        <div className="flex items-center gap-2 shrink-0 ml-auto whitespace-nowrap">
          {!isPending && (
            <button
              type="button"
              onClick={() => setCardExpanded(false)}
              className="text-ao-body text-ao-muted hover:text-ao-primary flex items-center gap-0.5 whitespace-nowrap cursor-pointer"
            >
              <span>收起方案</span>
              <ChevronDown className="w-3.5 h-3.5 rotate-180" />
            </button>
          )}
          {hasDetails && plan.proposedTasks.length > 0 && (
            <button
              type="button"
              onClick={() => setShowDetails((v) => !v)}
              className="text-ao-body text-ao-muted hover:text-ao-primary flex items-center gap-0.5 whitespace-nowrap cursor-pointer"
            >
              <span>{showDetails ? '收起思考详情' : '查看思考与方案详情'}</span>
              <ChevronDown
                className={`w-3.5 h-3.5 transition-transform ${showDetails ? 'rotate-180' : ''}`}
              />
            </button>
          )}
          <span className="text-ao-body text-ao-muted font-mono-tabular whitespace-nowrap">
            {formatTimeHms(message.timestamp)}
          </span>
        </div>
      </div>

      {/* 拟派发子任务列表（当前任务拆解主体，默认直观展示） */}
      {plan.planningInfo && (
        <div data-testid="plan-diagnostics" className="px-3.5 py-2 text-ao-body text-ao-secondary break-words border-b border-ao-hairline">
          <div>
            {{ api: 'API 规划', cli: 'CLI 规划', template: '本地模板（未调用模型）', blocked: '规划受阻' }[plan.planningInfo.source]}
            {plan.planningInfo.model && ` · ${plan.planningInfo.model}`} · {plan.planningInfo.elapsedMs} ms
            {plan.planningInfo.repaired && ' · 已修复结构'} · 第 {plan.planningInfo.stage}/{plan.planningInfo.stageCount} 阶段
            {plan.previousStageSha && ` · 上阶段 ${plan.previousStageSha.slice(0, 12)}`}
          </div>
          {!!plan.remainingStages?.length && (
            <details className="mt-1">
              <summary className="cursor-pointer">后续 {plan.remainingStages.flat().length} 项将在前一阶段成功后逐阶段请求确认</summary>
              {plan.remainingStages.map((stage, index) => <div key={index}>
                第 {plan.planningInfo!.stage + index + 1} 阶段 · {stage.map(t => t.title).join('、')}
              </div>)}
            </details>
          )}
          {(plan.planningInfo.attempts.length > 0 || !!plan.planningDiagnostics?.length) && (
            <details className="mt-1">
              <summary className="cursor-pointer">规划记录与诊断</summary>
              {plan.planningInfo.attempts.map((attempt, i) => <div key={i}>
                {attempt.source.toUpperCase()} · {attempt.model} · {attempt.repair ? '结构修复' : '生成'} · {attempt.elapsedMs} ms ·
                {{ ok: '成功', invalid: '结构无效', failed: '失败', timeout: '超时' }[attempt.result]}
              </div>)}
              {plan.planningDiagnostics?.map((reason, i) => <div key={i}>{reason}</div>)}
            </details>
          )}
        </div>
      )}

      {plan.proposedTasks.length > 0 && (
        <div className="px-3.5 py-3">
          {isPending && <RoutePreview key={plan.planId+':'+plan.revisionCount} plan={plan} budget={previewBudget} setBudget={setPreviewBudget} locks={locks}/>}
          {isPending && plan.proposedTasks.length>0 && <TeamTemplates sessionId={message.sessionId} planId={plan.planId}
            selected={team} onChange={next=>{setTeam(next); if(next)setSelection(undefined);}} onBusy={setCheckingTeam} onEditing={setEditingTeam} disabled={submitting}/>}
          {plan.team && <p className="text-ao-body text-ao-secondary">已使用 {plan.team.template.name} · {plan.team.reviewer} 独立复核 · {plan.team.required.join(' / ')}</p>}
          {isPending && !team && plan.proposedTasks.length>0 && <DispatchAdvice sessionId={message.sessionId} plan={plan}
            selection={selection} onChange={setSelection} disabled={submitting}/>}
          {isPending && selection && <div role="status" className="mt-2 text-ao-body font-medium text-emerald-700 dark:text-emerald-300">
            待确认：{selection.choices.map(c=>c.taskId+' → '+(c.action==='decline'?'不采纳，默认调度':'锁定 '+c.member)).join('；')}
            <button type="button" className="ml-2 underline" disabled={submitting} onClick={()=>setSelection(undefined)}>清空选择</button>
          </div>}
          {!isPending && plan.dispatchDecisions?.map(d=><p key={d.taskId} className="text-ao-body text-ao-secondary">
            {d.taskId} · 建议 {d.suggested}（一次回传 {d.first}/{d.tasks}） · {d.action==='accept'?'已采纳':d.action==='change'?'改选 '+d.member:'未采纳'}
          </p>)}
          <div className="text-ao-body text-ao-muted my-1.5 flex items-center justify-between">
            <span>当前任务拆解</span>
            <span className="font-mono-tabular">{plan.proposedTasks.length} 项</span>
          </div>
          <div className="border border-ao-hairline rounded-md divide-y divide-ao-hairline bg-ao-canvas">
            {plan.proposedTasks.map((task, index) => {
              const worker = isPending && locks[task.id] && typeof locks[task.id] === 'string' ? locks[task.id] : undefined;
              const cliTheme = getCliTheme(worker || task.agentId || task.agentName);
              return (
                <div key={task.id} className="px-3 py-2 flex items-start justify-between gap-2">
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap sm:flex-nowrap items-center gap-x-2 gap-y-1 text-ao-title">
                      <span className="text-ao-muted font-mono-tabular text-ao-body shrink-0">
                        #{index + 1}
                      </span>
                      <span
                        className="inline-flex items-center gap-1 px-1.5 py-0.2 rounded border text-ao-caption font-mono-tabular shrink-0 whitespace-nowrap"
                        style={{
                          color: cliTheme.brandColor,
                          backgroundColor: cliTheme.softBg,
                          borderColor: cliTheme.borderTint,
                        }}
                      >
                        <CliBrandIcon agentIdOrName={worker || task.agentId || task.agentName} size={11} />
                        <span>{worker ? '待锁定 '+worker : task.agentName || task.agentId}</span>
                      </span>
                      <span className="text-ao-primary font-medium min-w-0 flex-1 break-words">
                        {task.title}
                      </span>
                    </div>
                    {task.targetFiles.length > 0 && (
                      <div className="mt-1 flex flex-wrap gap-1 pl-6">
                        {task.targetFiles.map((file) => (
                          <span
                            key={file}
                            className="text-ao-caption text-ao-muted font-mono-tabular px-1.5 py-0.2 rounded bg-ao-hover"
                          >
                            {file}
                          </span>
                        ))}
                      </div>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      )}

      {/* Markdown 方案详情与思考说明（默认收起，点击按需展开） */}
      {detailsVisible && (
        <div className="px-3.5 py-2.5 border-t border-ao-hairline ao-markdown max-h-[420px] overflow-y-auto">
          <ReactMarkdown remarkPlugins={[remarkGfm]}>{cleanedPlanMarkdown}</ReactMarkdown>
        </div>
      )}

      {/* 历史修订意见 */}
      {plan.feedbackHistory && plan.feedbackHistory.length > 0 && (
        <div className="px-3.5 pb-2.5 space-y-1">
          {plan.feedbackHistory.map((fb, idx) => (
            <div
              key={idx}
              className="text-ao-caption text-ao-secondary bg-ao-canvas border-l-2 border-amber-500/60 px-2.5 py-1.5 rounded-r"
            >
              <span className="text-ao-muted font-mono-tabular mr-1.5">意见 #{idx + 1}:</span>
              {fb}
            </div>
          ))}
        </div>
      )}

      {/* 底部三按钮操作栏（仅待确认状态可用） */}
      {isPending && (
        <div className="px-3.5 py-2.5 bg-ao-elevated border-t border-ao-hairline">
          {reviseMode ? (
            <form onSubmit={handleSubmitRevise} className="space-y-2">
              <textarea
                value={feedback}
                onChange={(e) => setFeedback(e.target.value)}
                rows={2}
                placeholder="输入修改意见，例如：将鉴权模块拆分为独立测试线程..."
                className="w-full p-2.5 rounded-md bg-ao-surface border border-ao-strong focus:border-amber-500/60 outline-none text-ao-body text-ao-primary resize-none"
                autoFocus
              />
              <div className="flex items-center justify-end gap-2">
                <button
                  type="button"
                  onClick={() => setReviseMode(false)}
                  className="h-7 px-2.5 rounded-md border border-ao-hairline text-ao-caption text-ao-secondary hover:text-ao-primary cursor-pointer"
                >
                  取消编辑
                </button>
                <button
                  type="submit"
                  disabled={submitting || !feedback.trim()}
                  className="h-7 px-3 rounded-md bg-amber-500/15 border border-amber-500/40 text-amber-700 dark:text-amber-300 text-ao-caption font-medium hover:bg-amber-500/25 disabled:opacity-40 cursor-pointer"
                >
                  提交修改意见
                </button>
              </div>
            </form>
          ) : (
            <div className="flex flex-wrap items-center gap-2">
              {(selection || team) && <p className="w-full text-ao-body text-ao-primary">确认后生效：{choices.map(c=>c.taskId+' → '+(c.member ?? '默认调度')).join('；')}</p>}
              {editingTeam && <p role="status" className="w-full text-ao-body text-amber-700 dark:text-amber-300">请先校验并套用，或清除团队模板后按默认方案派发。</p>}
              {overBudget && <p role="status" className="w-full text-ao-body text-amber-700 dark:text-amber-300">试算上限不足。请修改方案，或调整、清空上限后再确认。</p>}
              <button
                type="button"
                disabled={submitting || overBudget || checkingTeam || editingTeam}
                onClick={() => void handlePlanAction()}
                className="h-7 px-3 rounded-md bg-emerald-500/15 hover:bg-emerald-500/25 border border-emerald-500/40 text-emerald-700 dark:text-emerald-300 text-ao-body font-medium flex items-center gap-1.5 transition-colors disabled:opacity-50 cursor-pointer"
              >
                {plan.proposedTasks.length > 0 && <Check className="w-3.5 h-3.5" />}
                <span>{plan.proposedTasks.length ? '确认方案，立即派发' : '重新规划'}</span>
              </button>
              <button
                type="button"
                disabled={submitting}
                onClick={() => setReviseMode(true)}
                className="h-7 px-3 rounded-md bg-ao-surface hover:bg-ao-hover border border-ao-hairline text-ao-secondary hover:text-ao-primary text-ao-body flex items-center gap-1.5 transition-colors disabled:opacity-50 cursor-pointer"
              >
                <Pencil className="w-3 h-3" />
                <span>提出修改意见</span>
              </button>
              <button
                type="button"
                disabled={submitting}
                onClick={() => void handleCancel()}
                className="h-7 px-2.5 rounded-md bg-transparent hover:bg-red-500/10 border border-transparent hover:border-red-500/30 text-ao-muted hover:text-red-600 dark:hover:text-red-300 text-ao-body flex items-center gap-1 transition-colors disabled:opacity-50 cursor-pointer"
              >
                <X className="w-3.5 h-3.5" />
                <span>取消</span>
              </button>
            </div>
          )}
        </div>
      )}
    </div>
  );
};
