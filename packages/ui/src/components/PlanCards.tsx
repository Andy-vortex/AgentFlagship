import { TeamTemplates } from './TeamTemplates';
import React, { useEffect, useId, useMemo, useRef, useState } from 'react';
import ReactMarkdown from 'react-markdown';
import remarkGfm from 'remark-gfm';
import { ChevronDown, CircleAlert, Pencil, RefreshCw, ShieldCheck, Terminal, X } from 'lucide-react';
import { SUPERVISOR_STREAM_THREAD_ID, type ChatMessage, type PlanPayload } from '@agent-office/shared';
import { ThinkingLevelBadge } from './ThinkingLevelBadge';
import { DispatchAdvice } from './DispatchAdvice';
import type { DispatchSelection, TeamPreview } from '@agent-office/shared';
import { RoutePreview } from './RunEconomics';
import { useOfficeStore } from '../store/useOfficeStore';
import { sanitizePlanMarkdownForDisplay } from './ChatFormatting';
import { useSmoothStreamText } from './ChatStreaming';
import { MemberAvatar } from './MemberAvatar';
import { LIMIT_BORDER_CLASS, LimitCategoryIcon, PlanMember } from './PlanMember';
import { ApproveButton, AskedAgain, FolderNotice, usePlanCard } from './PlanApproval';
import { cardKey, folderLookup, type Chosen } from '../store/folderLookup';
import { MemberMessage, messageAction } from './MemberMessage';
import { KernelGate, useKernelVersion } from './OtherKernel';
import { Lineup } from './Lineup';
import { CardUpdated, useCardNews } from './CardUpdated';
import { costBasis } from '../store/costBasis';
import { useOrgStore } from '../org/store';
import { formatPlanLimits, PLAN_LIMITS_COLLAPSE_THRESHOLD } from '../utils/planLimits';
import { oneClickPerBurst, useSamePress } from './oneClick';
import { HeldTurnCard } from './schedule/HeldTurnCard';
import { ScheduledPlanMark } from './schedule/ScheduledMark';
import { planLead } from '../utils/teamVoice';

/** 方案流式编排中占位卡片（默认仅显示精简状态，按需展开中间思考文本） */
export const StreamingPlanCard: React.FC<{ message: ChatMessage }> = React.memo(({ message }) => {
  const selectThread = useOfficeStore((s) => s.selectThread);
  const [showThinking, setShowThinking] = useState(false);
  const smoothPlan = useSmoothStreamText(message.content, Boolean(message.streaming));

  return (
    <MemberMessage
      senderId={message.senderId}
      name={message.senderName || '带队的成员'}
      timestamp={message.timestamp}
      status={<span className="text-ao-caption text-ao-accent">在想怎么拆这件事</span>}
      actions={
        <>
          <button type="button" aria-expanded={showThinking} onClick={() => setShowThinking((v) => !v)} className={messageAction}>
            <span>{showThinking ? '收起' : '看它在想什么'}</span>
            <ChevronDown className={`w-3 h-3 transition-transform duration-ao-fast ${showThinking ? 'rotate-180' : ''}`} aria-hidden="true" />
          </button>
          <button type="button" onClick={() => selectThread(SUPERVISOR_STREAM_THREAD_ID, true, true, 'terminal')} className={messageAction}>
            <Terminal className="w-3 h-3" aria-hidden="true" />
            <span>看终端输出</span>
          </button>
        </>
      }
    >
      {showThinking && (
        <div className="mt-1 rounded-2xl rounded-tl-md bg-ao-surface border border-ao-hairline px-4 py-3 ao-markdown text-ao-body max-h-[260px] overflow-y-auto">
          <ReactMarkdown remarkPlugins={[remarkGfm]}>{smoothPlan}</ReactMarkdown>
          <span aria-hidden="true" className="inline-block w-1.5 h-3 ml-1 align-middle bg-ao-accent-dot ao-breathe rounded-sm" />
        </div>
      )}
    </MemberMessage>
  );
});

/** 方案确认单精密卡片子组件（默认突出展示当前任务拆解，思考与方案详情按需展开） */
export const PlanApprovalCard: React.FC<{
  message: ChatMessage;
  plan: PlanPayload;
}> = React.memo((props) => (props.plan.heldTurn ? <HeldTurnCard {...props} /> : <PlanCard {...props} />));

const PlanCard: React.FC<{
  message: ChatMessage;
  plan: PlanPayload;
}> = ({ message, plan }) => {
  const approvePlan = useOfficeStore((s) => s.approvePlan);
  const revisePlan = useOfficeStore((s) => s.revisePlan);
  const cancelPlan = useOfficeStore((s) => s.cancelPlan);

  const [reviseMode, setReviseMode] = useState(false);
  const [feedback, setFeedback] = useState('');
  // How often the kernel did not take the feedback that stands in the form.
  const [refusals, setRefusals] = useState(0);
  const reviseForm = useRef<HTMLFormElement>(null);
  const [submitting, setSubmitting] = useState(false);
  // Why the kernel did not take the last yes; `n` tells two refusals apart that say the same.
  const [askedAgain, setAskedAgain] = useState<{ headline: string; why: string; n: number }>();
  const [notTaken, setNotTaken] = useState('');
  const [showDetails, setShowDetails] = useState(false);
  const [cardExpanded, setCardExpanded] = useState(false);
  const [limitsExpanded, setLimitsExpanded] = useState(false);
  const [selection,setSelection]=useState<DispatchSelection>();
  // The choice was cleared by the page, not by the user: what it was made on has changed.
  const [lapsed,setLapsed]=useState(false);
  const choose=(next?:DispatchSelection)=>{setSelection(next); setLapsed(false);};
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
  const count = plan.proposedTasks.length;
  const workspace = useOfficeStore((s) =>
    (s.activeSession?.id === message.sessionId ? s.activeSession : s.sessions.find((x) => x.id === message.sessionId))?.workspacePath);
  // Only a card that waits for the user's yes has something to tell.
  const asksForYes = isPending && count > 0;
  const chosen: Chosen | undefined = team ? { teamChoice: { stamp: team.stamp } } : selection && { dispatchSelection: selection };
  const key = asksForYes && workspace ? cardKey(workspace, message.sessionId, plan, message.id, chosen) : undefined;
  const orgBasis = useOrgStore((s) => JSON.stringify([s.org?.revision ?? null, s.org?.enforced ?? null, s.org?.updatedAt ?? null, s.unreadable]));
  const folder = usePlanCard(key, `${useOfficeStore(costBasis)}|${orgBasis}`);
  const askingFolder = asksForYes && folder.state === 'asking';
  const again = (told: { headline: string; why: string }) => setAskedAgain((last) => ({ ...told, n: (last?.n ?? 0) + 1 }));
  const version = useKernelVersion();
  const news = useCardNews(key, folder);
  const planLimits = useMemo(
    () => (asksForYes ? formatPlanLimits(news.limits, plan.proposedTasks) : formatPlanLimits(null, [])),
    [asksForYes, news.limits, plan.proposedTasks],
  );
  const hasLimits = planLimits.items.length > 0;
  // Nobody can do one of the tasks: a yes would be one to nothing, and the kernel refuses it too (shown.rs).
  // Tasks already explained by position limits are shown in the limits block instead of the generic nobody message.
  const nobody = asksForYes ? plan.proposedTasks.filter((t) => news.routes?.[t.id]?.length === 0 && !planLimits.byTask.has(t.id)) : [];
  const samePress = useSamePress(JSON.stringify([key, folder.shown ?? folder.state, version]), () =>
    again({ headline: '内容变了，请重新确认', why: '你按下的时候卡片上还是原来的内容，这一下没有算数，什么都没有做。请看过现在的内容，再按一次。' }));
  const noticeId = useId();
  const gateId = useId();
  const limitsId = useId();
  const nobodyId = useId();
  const refusedId = useId();
  // Back to the words, unless the user went on to something outside the form: the button that was pressed has given its focus up.
  useEffect(() => {
    const form = reviseForm.current;
    const now = document.activeElement;
    if (refusals && form && (!now || now.contains(form) || form.contains(now))) form.querySelector('textarea')?.focus();
  }, [refusals]);
  const lead = planLead(plan, hasDetails);
  const statusWord = isPending ? (
    <span className="text-ao-caption text-amber-700 dark:text-amber-300">{count ? '等你点头' : '没拆出来'}</span>
  ) : null;
  const author = { senderId: message.senderId, name: message.senderName || '带队的成员', timestamp: message.timestamp, mouse: oneClickPerBurst,
    status: <><ScheduledPlanMark originMessageId={plan.originMessageId} />{statusWord}</> };

  // 已经处理过的方案收成一段话，不和后面的回答抢位置
  if (!isPending && !cardExpanded) {
    return (
      <MemberMessage
        {...author}
        actions={
          <button type="button" onClick={() => setCardExpanded(true)} className={messageAction}>
            <span>看完整方案</span>
            <ChevronDown className="w-3 h-3" aria-hidden="true" />
          </button>
        }
      >
        <p className="mt-1 text-ao-title text-ao-primary leading-relaxed">{lead}</p>
        {plan.status === 'APPROVED' && count > 0 && (
          <ul className="mt-2 space-y-1">
            {plan.proposedTasks.map((task) => (
              <li key={task.id} className="flex items-center gap-2 text-ao-body text-ao-secondary">
                <MemberAvatar fallbackName={task.agentId || task.agentName} size="sm" />
                <PlanMember refName={task.agentId || task.agentName || ''} />
                <span className="truncate">{task.title}</span>
              </li>
            ))}
          </ul>
        )}
      </MemberMessage>
    );
  }

  const handlePlanAction = async () => {
    if(version!=='same' || overBudget || checkingTeam || editingTeam || askingFolder || hasLimits || nobody.length) return;
    setSubmitting(true);
    try {
      if (plan.proposedTasks.length === 0) {
        await revisePlan(plan.planId, '请保留原目标和附件，重新生成可执行方案。', message.id);
        return;
      }
      const refused = await approvePlan(plan.planId, message.id, undefined, plan.revisionCount, selection, team && {stamp:team.stamp,template:team.template}, folder.shown);
      if (refused) again(refused);
      else setAskedAgain(undefined);
      if (refused && key) void folderLookup.ask(key);
    } finally {
      setSubmitting(false);
    }
  };

  const handleSubmitRevise = async (e: React.FormEvent) => {
    e.preventDefault();
    if (submitting || !feedback.trim()) return;
    setSubmitting(true);
    try {
      if (!await revisePlan(plan.planId, feedback.trim(), message.id)) {
        setRefusals((n) => n + 1);
        return;
      }
      setRefusals(0);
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
    <MemberMessage
      {...author}
      pendingPlan={isPending}
      actions={
        <>
          {!isPending && (
            <button type="button" onClick={() => setCardExpanded(false)} className={messageAction}>
              <span>收起方案</span>
              <ChevronDown className="w-3 h-3 rotate-180" aria-hidden="true" />
            </button>
          )}
          {hasDetails && count > 0 && (
            <button type="button" aria-expanded={showDetails} onClick={() => setShowDetails((v) => !v)} className={messageAction}>
              <span>{showDetails ? '收起详细说明' : '看详细说明'}</span>
              <ChevronDown className={`w-3 h-3 transition-transform duration-ao-fast ${showDetails ? 'rotate-180' : ''}`} aria-hidden="true" />
            </button>
          )}
        </>
      }
    >
    <p className="mt-1 text-ao-title text-ao-primary leading-relaxed">{lead}</p>
    <div className={`mt-2 rounded-2xl rounded-tl-md bg-ao-surface border overflow-hidden ${isPending ? 'border-ao-strong' : 'border-ao-hairline'}`}>
      {(!!plan.prerequisiteSkills?.length || plan.revisionCount > 0 || plan.thinkingLevel) && (
        <div className="px-4 pt-3 flex flex-wrap items-center gap-2 text-ao-caption text-ao-muted">
          {plan.prerequisiteSkills && plan.prerequisiteSkills.length > 0 && (
            <span title={`这次带上的团队规范：${plan.prerequisiteSkills.join('、')}`} className="inline-flex items-center gap-1">
              <ShieldCheck className="w-3 h-3" aria-hidden="true" />
              带上了规范 {plan.prerequisiteSkills[0]}
              {plan.prerequisiteSkills.length > 1 ? ` 等 ${plan.prerequisiteSkills.length} 条` : ''}
            </span>
          )}
          {plan.revisionCount > 0 && <span>改过 {plan.revisionCount} 次</span>}
          {plan.thinkingLevel && <ThinkingLevelBadge level={plan.thinkingLevel} reason={plan.thinkingReason} testId="plan-thinking-badge" />}
        </div>
      )}

      {/* 拟派发子任务列表（当前任务拆解主体，默认直观展示） */}
      {plan.planningInfo && (
        <div data-testid="plan-diagnostics" className="px-4 py-2 text-ao-caption text-ao-muted break-words">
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
        <div className="px-4 pb-3">
          {isPending && <RoutePreview key={plan.planId+':'+plan.revisionCount} plan={plan} budget={previewBudget} setBudget={setPreviewBudget} locks={locks} concurrency={folder.concurrency}/>}
          {isPending && plan.proposedTasks.length>0 && <TeamTemplates sessionId={message.sessionId} planId={plan.planId}
            selected={team} onChange={next=>{setTeam(next); if(next)choose(undefined);}} onBusy={setCheckingTeam} onEditing={setEditingTeam} disabled={submitting}/>}
          {plan.team && <p className="text-ao-body text-ao-secondary">已使用 {plan.team.template.name} · {plan.team.reviewer} 独立复核 · {plan.team.required.join(' / ')}</p>}
          {isPending && !team && plan.proposedTasks.length>0 && <DispatchAdvice sessionId={message.sessionId} plan={plan}
            selection={selection} onChange={choose} onLapsed={()=>setLapsed(true)} disabled={submitting}/>}
          {isPending && selection && <div role="status" className="mt-2 text-ao-body font-medium text-emerald-700 dark:text-emerald-300">
            待确认：{selection.choices.map(c=>c.taskId+' → '+(c.action==='decline'?'不采纳，默认调度':'锁定 '+c.member)).join('；')}
            <button type="button" className="ml-2 underline" disabled={submitting} onClick={()=>choose(undefined)}>清空选择</button>
          </div>}
          {!isPending && plan.dispatchDecisions?.map(d=><p key={d.taskId} className="text-ao-body text-ao-secondary">
            {d.taskId} · 建议 {d.suggested}（一次回传 {d.first}/{d.tasks}） · {d.action==='accept'?'已采纳':d.action==='change'?'改选 '+d.member:'未采纳'}
          </p>)}
          <div className="mt-2 divide-y divide-ao-hairline">
            {plan.proposedTasks.map((task, index) => {
              const worker = isPending && locks[task.id] && typeof locks[task.id] === 'string' ? locks[task.id] : undefined;
              const taskRefusal = asksForYes ? planLimits.refusedByTask.get(task.id) : undefined;
              const taskLimits = asksForYes ? (planLimits.byTask.get(task.id) ?? []) : [];
              return (
                <div key={task.id} className="py-2 flex items-start justify-between gap-2">
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-2 text-ao-body">
                      <span className="w-4 text-ao-caption text-ao-muted font-mono-tabular shrink-0">{index + 1}</span>
                      <MemberAvatar fallbackName={worker || task.agentId || task.agentName} size="sm" />
                      {worker
                        ? <PlanMember refName={worker} prefix="待锁定 " refusal={taskRefusal} compactRefusal />
                        : <PlanMember refName={task.agentId || task.agentName || ''} refusal={taskRefusal} compactRefusal />}
                      <span className="text-ao-secondary min-w-0 flex-1 break-words">{task.title}</span>
                    </div>
                    {task.targetFiles.length > 0 && (
                      <div className="mt-1 flex flex-wrap gap-1 pl-14">
                        {task.targetFiles.map((file) => (
                          <span
                            key={file}
                            className="text-ao-caption text-ao-secondary font-mono-tabular px-1  rounded bg-ao-hover"
                          >
                            {file}
                          </span>
                        ))}
                      </div>
                    )}
                    {taskLimits.length > 0 && (
                      <div className="mt-1.5 pl-14 space-y-1">
                        {taskLimits.map((item) => (
                          <div
                            key={item.key}
                            role="note"
                            data-testid="plan-task-limit"
                            data-limit-kind={item.category}
                            data-limit-rule={item.rule ?? 'nobody'}
                            aria-label={item.ariaLabel}
                            className={`flex items-start gap-2 rounded-lg bg-ao-subtle px-2.5 py-1.5 text-ao-caption text-ao-primary ${LIMIT_BORDER_CLASS[item.borderStyle]}`}
                          >
                            <LimitCategoryIcon category={item.category} className="mt-0.5 w-3.5 h-3.5 shrink-0 text-ao-primary" />
                            <div className="min-w-0 flex-1 [overflow-wrap:anywhere]">
                              <span className="font-medium text-ao-primary">{item.categoryLabel}</span>
                              <span className="mx-1 text-ao-secondary">·</span>
                              <span className="font-medium text-ao-secondary">{item.ruleLabel}</span>
                              <span className="mx-1 text-ao-secondary">：</span>
                              <span className="text-ao-secondary">{item.reason}</span>
                            </div>
                          </div>
                        ))}
                      </div>
                    )}
                    {asksForYes && news.routes?.[task.id] && <Lineup entries={news.routes[task.id]} className="mt-1 pl-14" />}
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      )}

      {/* Markdown 方案详情与思考说明（默认收起，点击按需展开） */}
      {detailsVisible && (
        <div className="px-4 py-3 border-t border-ao-hairline ao-markdown max-h-[420px] overflow-y-auto">
          <ReactMarkdown remarkPlugins={[remarkGfm]}>{cleanedPlanMarkdown}</ReactMarkdown>
        </div>
      )}

      {/* 历史修订意见 */}
      {plan.feedbackHistory && plan.feedbackHistory.length > 0 && (
        <div className="px-4 pb-3 space-y-1">
          {plan.feedbackHistory.map((fb, idx) => (
            <div
              key={idx}
              className="text-ao-caption text-ao-secondary bg-ao-canvas border-l-2 border-amber-500/60 px-2 py-1 rounded-r"
            >
              <span className="text-ao-muted mr-1">你第 {idx + 1} 次的意见：</span>
              {fb}
            </div>
          ))}
        </div>
      )}

      {/* 底部三按钮操作栏（仅待确认状态可用） */}
      {isPending && (
        <div className="px-4 py-3 border-t border-ao-hairline">
          {reviseMode ? (
            <form ref={reviseForm} onSubmit={handleSubmitRevise} className="space-y-2">
              <textarea
                data-testid="plan-feedback-textarea"
                aria-label="修改意见"
                aria-describedby={refusals ? refusedId : undefined}
                value={feedback}
                onChange={(e) => setFeedback(e.target.value)}
                rows={2}
                placeholder="哪里要改？比如：登录接口的测试单独交给一位成员"
                className="w-full p-2 rounded-md bg-ao-surface border border-ao-strong focus:border-amber-500/60 outline-none text-ao-body text-ao-primary resize-none"
                autoFocus
              />
              {/* Clear of the right edge: 「取消」, which cancels the whole plan, stands there when this form closes. */}
              <div className="flex items-center justify-end gap-2 pr-20">
                <button
                  type="button"
                  onClick={() => setReviseMode(false)}
                  className="h-7 px-3 rounded-md text-ao-body text-ao-secondary hover:text-ao-primary ao-btn-quiet cursor-pointer"
                >
                  先不改了
                </button>
                <button
                  type="submit"
                  disabled={submitting || !feedback.trim()}
                  className="h-7 px-3 rounded-md text-ao-body font-medium ao-btn-primary disabled:opacity-40 cursor-pointer"
                >
                  把意见交给它
                </button>
              </div>
              {/* Below the buttons, which stay where they are for the second click of a double click. */}
              {refusals > 0 && (
                <p id={refusedId} data-testid="plan-feedback-refused" className="flex items-center gap-1 text-ao-body text-ao-primary">
                  <CircleAlert className="w-4 h-4 shrink-0" aria-hidden="true" />
                  没有提交成功。你写的意见还在这里，可以再交一次。
                </p>
              )}
            </form>
          ) : (
            // Where the focus goes when the card asks again (disabledFocus.ts): Tab comes to the approve button from here, past the notice.
            <div role="group" aria-label="确认这个方案" aria-describedby={asksForYes && folder.state !== 'other' ? noticeId : undefined} data-focus-place data-read-first={asksForYes || undefined} tabIndex={-1} {...samePress}
              className="rounded-lg outline-none focus-visible:ring-2 focus-visible:ring-[color:var(--ao-focus-ring)]">
            {askedAgain && <AskedAgain key={askedAgain.n} headline={askedAgain.headline} why={askedAgain.why} />}
            {asksForYes && plan.notBegun && <p role="status" data-testid="plan-not-begun" className="mb-2 text-ao-body text-amber-700 dark:text-amber-300 break-words">
              上次批准没有开始，方案回到了待批准。{plan.notBegun.why}
              {plan.notBegun.branch && plan.notBegun.commit && `项目现在在分支 ${plan.notBegun.branch}（提交 ${plan.notBegun.commit.slice(0, 7)}）。`}
              点批准会按项目那时的样子重新开始。
            </p>}
            {asksForYes && <FolderNotice id={noticeId} folder={folder} onRetry={key ? () => void folderLookup.ask(key) : undefined} />}
            <div className="flex flex-wrap items-center gap-2">
              {version === 'other' && <KernelGate id={gateId} version={version} />}
              {(selection || team) && <p className="w-full text-ao-body text-ao-primary">确认后生效：{choices.map(c=>c.taskId+' → '+(c.member ?? '默认调度')).join('；')}</p>}
              {lapsed && <p role="alert" data-testid="plan-choice-lapsed" className="w-full text-ao-body text-ao-primary">你的选择已失效：建议的依据变了。现在确认会按默认调度派工；要指定成员，请重新选择。</p>}
              {editingTeam && <p role="status" className="w-full text-ao-body text-amber-700 dark:text-amber-300">请先校验并套用，或清除团队模板后按默认方案派发。</p>}
              {overBudget && <p role="status" className="w-full text-ao-body text-amber-700 dark:text-amber-300">试算上限不足。请修改方案，或调整、清空上限后再确认。</p>}
              {hasLimits && (
                <div
                  id={limitsId}
                  role="status"
                  data-testid="plan-limits-summary"
                  className="w-full rounded-lg border border-solid border-[color:var(--ao-text-secondary)] bg-ao-subtle px-3 py-2 text-ao-body text-ao-primary space-y-1.5"
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="flex items-center gap-1.5 font-medium text-ao-primary">
                      <CircleAlert className="w-4 h-4 shrink-0 text-ao-primary" aria-hidden="true" />
                      <span>还不能确认：有 {planLimits.items.length} 项职位限制，无法派工。</span>
                    </span>
                    {key && (
                      <button
                        type="button"
                        data-testid="plan-limits-refresh"
                        disabled={askingFolder}
                        onClick={() => void folderLookup.ask(key)}
                        className="h-6 px-2 rounded-md ao-btn text-ao-caption text-ao-primary inline-flex items-center gap-1 cursor-pointer disabled:opacity-50"
                      >
                        <RefreshCw className="w-3 h-3 shrink-0" aria-hidden="true" />
                        <span>重新检查</span>
                      </button>
                    )}
                  </div>
                  <ul className="space-y-1 text-ao-caption text-ao-secondary">
                    {(limitsExpanded ? planLimits.items : planLimits.items.slice(0, PLAN_LIMITS_COLLAPSE_THRESHOLD)).map((item) => (
                      <li key={item.key} className="flex items-start gap-1.5 [overflow-wrap:anywhere]">
                        <LimitCategoryIcon category={item.category} className="mt-0.5 w-3.5 h-3.5 shrink-0 text-ao-primary" />
                        <span>
                          <strong className="font-medium text-ao-primary">[{item.categoryLabel}]</strong>{' '}
                          {item.taskTitle}（{item.ruleLabel}）：{item.reason}
                        </span>
                      </li>
                    ))}
                  </ul>
                  {planLimits.items.length > PLAN_LIMITS_COLLAPSE_THRESHOLD && (
                    <button
                      type="button"
                      data-testid="plan-limits-toggle"
                      aria-expanded={limitsExpanded}
                      onClick={() => setLimitsExpanded((v) => !v)}
                      className="text-ao-caption font-medium text-ao-primary underline underline-offset-2 cursor-pointer"
                    >
                      {limitsExpanded
                        ? '收起限制列表'
                        : `展开其余 ${planLimits.items.length - PLAN_LIMITS_COLLAPSE_THRESHOLD} 项限制`}
                    </button>
                  )}
                </div>
              )}
              {nobody.length > 0 && (
                <p id={nobodyId} role="status" data-testid="plan-nobody" className="flex w-full items-start gap-2 text-ao-body text-ao-primary">
                  <CircleAlert className="mt-0.5 w-4 h-4 shrink-0" aria-hidden="true" />
                  <span className="min-w-0 [overflow-wrap:anywhere]">还不能确认：现在没有成员和模型能做 {nobody.map((t) => t.title).join('、')}。请换一个成员，或检查成员、额度和设置。</span>
                </p>
              )}
              <ApproveButton
                label={count ? '确认方案，立即派发' : '重新想一次'}
                ready={count > 0}
                disabled={version !== 'same' || submitting || overBudget || checkingTeam || editingTeam || askingFolder || hasLimits || nobody.length > 0}
                describedBy={version !== 'same' ? gateId : hasLimits ? limitsId : nobody.length ? nobodyId : asksForYes && folder.state !== 'other' ? noticeId : undefined}
                guardName={`plan-approve ${plan.planId} ${plan.revisionCount} ${count} ${key ?? ''} ${folder.shown ?? folder.state}`}
                showing={JSON.stringify([key, folder.shown ?? folder.state, version, plan.planId, plan.revisionCount, count])}
                onApprove={() => void handlePlanAction()}
                onNotTaken={setNotTaken}
              />
              <button
                type="button"
                disabled={submitting}
                onClick={() => { setRefusals(0); setReviseMode(true); }}
                className="h-8 px-3 rounded-lg text-ao-primary text-ao-body flex items-center gap-1 disabled:opacity-50 cursor-pointer ao-btn"
              >
                <Pencil className="w-2.5 h-2.5" />
                <span>提出修改意见</span>
              </button>
              <button
                type="button"
                disabled={submitting}
                onClick={() => void handleCancel()}
                className="ml-auto h-8 px-3 rounded-lg ao-btn-quiet text-ao-muted hover:text-red-600 dark:hover:text-red-300 text-ao-body flex items-center gap-1 disabled:opacity-50 cursor-pointer"
              >
                <X className="w-3 h-3" />
                <span>取消</span>
              </button>
              {notTaken && <p role="alert" data-testid="plan-approve-not-meant" className="w-full text-ao-caption text-red-600 dark:text-red-400">{notTaken}</p>}
              {/* Below the buttons, which stay where they are when one of these comes or goes. */}
              {version !== 'other' && <KernelGate id={gateId} version={version} />}
              {!askedAgain && <CardUpdated news={news} titles={plan.proposedTasks} />}
            </div>
            </div>
          )}
        </div>
      )}
    </div>
    </MemberMessage>
  );
};
