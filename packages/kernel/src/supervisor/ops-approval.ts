import { confirmTeam } from './team.js';
import { resolveDispatch } from './dispatch-advice.js';
import { randomUUID } from 'node:crypto';
import {
  assessTaskComplexity,
  getThinkingLevelMeta,
  selectBestSupervisorCandidate,
  selectWorkerRouteCandidate,
  type Attachment,
  type ChatMessage,
  type PlanApproveRequest,
  type PlanCancelRequest,
  type PlanPayload,
  type PlanReviseRequest,
} from '@agent-office/shared';
import { validateTaskGraph } from './task-graph.js';
import { isExactPlanApproval } from './planning-intent.js';
import { runGitFile, ACTIVE_THREAD_STATUSES, extractPartialPlanMarkdown } from './orchestration-support.js';

import type { OrchestrationPorts } from './orchestrator.js';

type Port = Pick<OrchestrationPorts,
  'broadcastAgentsUpdated' |
  'buildSessionMemoryBlock' |
  'closeCancelledPlanner' |
  'deps' |
  'teamContext' |
  'dispatchPreview' |
  'dispatchProposedTasks' |
  'emit' |
  'emitSupervisorTerminal' |
  'extractFilePathsFromText' |
  'findAgentByIdOrName' |
  'generateExecutionPlanDraft' |
  'getActiveExhaustedKeys' |
  'getAgents' |
  'getPlanCard' |
  'getPlanOrigin' |
  'listPrerequisiteSkills' |
  'matchAndLoadSkill' |
  'planThinkingMap' |
  'recomputeSessionCompletion' |
  'sessionLastThinking'
>;

export function getPlanCard(this: Port, sessionId: string, req: { planId: string; messageId?: string }): ChatMessage & { planPayload: PlanPayload } {
  const message = req.messageId
    ? this.deps.repo.getMessageById(req.messageId)
    : this.deps.repo.findMessageByPlanId(sessionId, req.planId);
  if (message?.sessionId !== sessionId || message.type !== 'PLAN_APPROVAL_CARD' || message.planPayload?.planId !== req.planId) {
    throw new Error(`Plan approval card not found: ${req.planId}`);
  }
  return { ...message, planPayload: message.planPayload };
}

export function getPlanOrigin(this: Port, message: ChatMessage & { planPayload: PlanPayload }): {
  originalGoal: string; attachments: Attachment[]; originMessageId?: string;
} {
  const { sessionId, planPayload: plan } = message;
  const history = this.deps.repo.listMessagesBySession(sessionId);
  const index = history.findIndex((entry) => entry.id === message.id);
  // 旧方案没有快照时，只回溯方案之前的用户消息，不能用确认消息或缓存中的最新输入。
  const originalMessage = plan.originMessageId
    ? this.deps.repo.getMessageById(plan.originMessageId)
    : history.slice(0, Math.max(index, 0)).reverse().find((entry) =>
        entry.type === 'USER_TEXT' && !isExactPlanApproval(entry.content) && !entry.content.startsWith('修改意见：')
      );
  const origin = originalMessage?.sessionId === sessionId && originalMessage.type === 'USER_TEXT'
    ? originalMessage : undefined;
  const attachments = plan.attachmentIds !== undefined
    ? this.deps.repo.getAttachmentsByIds(plan.attachmentIds).filter((attachment) => attachment.sessionId === sessionId)
    : origin?.attachments.filter((attachment) => attachment.sessionId === sessionId) ?? [];
  if (plan.attachmentIds && new Set(plan.attachmentIds).size !== attachments.length) {
    throw new Error('原方案的附件已丢失或不属于当前会话，请重新上传后规划。');
  }
  return {
    originalGoal: plan.originalGoal ?? origin?.content ?? plan.planMarkdown,
    attachments,
    originMessageId: origin?.id,
  };
}

/**
 * 用户点击 [✓ 确认方案，立即派发]（严格幂等防重复派发）
 */
export async function approvePlan(this: Port, sessionId: string, req: PlanApproveRequest): Promise<void> {
  if (!this.deps.repo.getSessionById(sessionId)) throw new Error(`Session not found: ${sessionId}`);
  const msg = this.getPlanCard(sessionId, req);
  if (req.revisionCount !== undefined && req.revisionCount !== msg.planPayload.revisionCount) throw new Error('方案版本已变化，请刷新后重试。');
  if (msg.planPayload.status === 'APPROVED') return;
  if (msg.planPayload.status !== 'PENDING') throw new Error('此方案已取消或已被修订，不能执行。');
  if (msg.planPayload.proposedTasks.length === 0) throw new Error('方案没有可执行任务，请在受阻卡片上点击“重新规划”。');

  const { originalGoal, attachments } = this.getPlanOrigin(msg);
  if (msg.planPayload.previousStageSha) {
    const cwd = this.deps.repo.getSessionById(sessionId)!.workspacePath;
    const { stdout } = await runGitFile('git', ['rev-parse', 'HEAD'], { cwd, timeout: 5000, windowsHide: true });
    if (stdout.trim() !== msg.planPayload.previousStageSha) throw new Error('工作区与上阶段交付提交不一致，请重新规划。');
  }
  const schema = { strict: msg.planPayload.graphVersion === 1 };
  const originalTasks = validateTaskGraph(msg.planPayload.proposedTasks, schema);
  if (req.dispatchSelection !== undefined && (req.editedTasks !== undefined || req.messageId !== msg.id ||
      req.revisionCount !== msg.planPayload.revisionCount)) throw new Error('请对当前方案单独确认派工选择。');
  if (req.teamChoice !== undefined && (req.dispatchSelection !== undefined || req.editedTasks !== undefined ||
      req.messageId !== msg.id || req.revisionCount !== msg.planPayload.revisionCount))
    throw new Error('请对当前方案单独确认团队模板，不可混用改派或编辑任务。');
  const team = req.teamChoice === undefined ? undefined : confirmTeam(this.teamContext(sessionId,req.planId),req.teamChoice);
  const decisions = req.dispatchSelection === undefined ? undefined :
    resolveDispatch(this.dispatchPreview(sessionId,req.planId),req.dispatchSelection);
  const selected = new Map(decisions?.filter(d=>d.member).map(d=>[d.taskId,d.member!]));
  for (const row of team?.assignments ?? []) selected.set(row.taskId,row.member);
  const finalTasks = req.editedTasks ? validateTaskGraph(req.editedTasks, schema) : originalTasks.map(task => {
    const member = selected.get(task.id);
    return member ? {...task,agentId:member,agentName:member} : task;
  });
  if (msg.planPayload.remainingStages?.length && originalTasks.some(t => !finalTasks.some(f => f.id === t.id))) {
    throw new Error('后续阶段依赖本阶段交付，删除任务前请重新规划。');
  }
  const originalById = new Map(originalTasks.map((task) => [task.id, task]));
  const lockedAgentIds = Object.fromEntries(finalTasks.flatMap((task) => {
    if (selected.has(task.id)) return [[task.id, task.agentId]];
    const previous = originalById.get(task.id);
    return req.editedTasks && previous && task.agentId !== previous.agentId ? [[task.id, task.agentId]] : [];
  }));
  const runId = `run_${msg.planPayload.planId}`;
  const updatedMsg = this.deps.repo.persistPlanMessage({
    sessionId, supervisorId: msg.senderId, supervisorName: msg.senderName ?? msg.senderId,
    approvalMessageId: msg.id, lockedAgentIds,
    plan: { ...msg.planPayload, runId, originalGoal, attachmentIds: attachments.map(a => a.id),
      status: 'APPROVED', team, dispatchDecisions:decisions, proposedTasks: finalTasks },
  });
  if (!updatedMsg) return;
  this.emit({ type: 'MESSAGE_UPDATED', message: updatedMsg });

  const planAssessment =
    this.planThinkingMap.get(req.planId) ??
    (msg.planPayload.thinkingLevel
      ? {
          mode: msg.planPayload.thinkingMode ?? 'auto',
          level: msg.planPayload.thinkingLevel,
          score: msg.planPayload.complexityScore ?? 50,
          label: getThinkingLevelMeta(msg.planPayload.thinkingLevel).label,
          shortLabel: getThinkingLevelMeta(msg.planPayload.thinkingLevel).shortLabel,
          reasons: msg.planPayload.thinkingReason
            ? [msg.planPayload.thinkingReason]
            : ['方案锁定思考强度'],
        }
      : this.sessionLastThinking.get(sessionId));

  await this.dispatchProposedTasks(
    sessionId,
    finalTasks,
    originalGoal,
    planAssessment,
    {
      attachments,
      runId,
      disablePrerequisites: msg.planPayload.disablePrerequisites,
      lockedAgentIds,
    }
  );
}

/**
 * 用户点击 [✎ 提出修改意见]
 */
export async function revisePlan(this: Port, sessionId: string, req: PlanReviseRequest): Promise<void> {
  const session = this.deps.repo.getSessionById(sessionId);
  if (!session) {
    throw new Error(`Session not found: ${sessionId}`);
  }

  const msg = this.getPlanCard(sessionId, req);
  if (msg.planPayload.status !== 'PENDING') throw new Error('只能修订待确认的方案。');
  if (!req.feedback.trim()) throw new Error('请输入要修改的内容。');
  const { originalGoal, attachments, originMessageId } = this.getPlanOrigin(msg);

  const feedbackHistory = [
    ...(msg.planPayload.feedbackHistory ?? []),
    req.feedback.trim(),
  ].filter(Boolean);

  const prevUpdated = this.deps.repo.updateMessage(msg.id, {
    planPayload: {
      ...msg.planPayload,
      status: 'REVISION_REQUESTED',
      feedbackHistory,
    },
  });
  if (prevUpdated) {
    this.emit({ type: 'MESSAGE_UPDATED', message: prevUpdated });
  }

  // 在时间轴追加用户的修改意见条目
  const feedbackMsg = this.deps.repo.addMessage({
    sessionId,
    senderId: 'user',
    senderName: '指挥官',
    type: 'USER_TEXT',
    content: `修改意见：${req.feedback.trim()}`,
    attachments: [],
  });
  this.emit({ type: 'MESSAGE_ADDED', message: feedbackMsg });

  const planningSession = this.deps.repo.updateSession(sessionId, {
    planStatus: 'PLANNING',
  });
  if (planningSession) {
    this.emit({ type: 'SESSION_UPDATED', session: planningSession });
  }

  this.deps.scanner.setAgentRuntimeOverlay(session.supervisorAgentId, {
    status: 'PLANNING',
    progress: 20,
    currentTaskTitle: '正在根据反馈修订执行方案',
  });
  this.broadcastAgentsUpdated(sessionId);

  const matchedSkill = await this.matchAndLoadSkill({ sessionId,
    taskDescription: `${originalGoal}\n${req.feedback}`,
    explicitSkillName: msg.planPayload.skillName,
    workspacePath: session.workspacePath,
  });
  const memories = this.deps.repo.listMemoriesByWorkspace(session.workspacePath);
  const availableAgents = this.getAgents(session.supervisorAgentId);
  const policy = this.deps.repo.getModelRoutingPolicy();
  const providers = this.deps.repo.listProviders(true);
  const exhaustedKeys = this.getActiveExhaustedKeys();

  const revisedAssessment = assessTaskComplexity({
    text: `${originalGoal}\n${req.feedback}`,
    attachmentCount: attachments.length,
    attachmentTotalBytes: attachments.reduce((sum, a) => sum + a.size, 0),
    targetFilesCount: this.extractFilePathsFromText(
      `${originalGoal}\n${req.feedback}`
    ).length,
    skillName: matchedSkill?.name ?? msg.planPayload.skillName,
    mode: msg.planPayload.thinkingMode ?? 'auto',
  });
  this.sessionLastThinking.set(sessionId, revisedAssessment);

  const prerequisitesDisabled = msg.planPayload.disablePrerequisites ?? false;
  const revisedPrerequisites =
    !prerequisitesDisabled &&
    (revisedAssessment.level !== 'low' || Boolean(matchedSkill) || Boolean(msg.planPayload.skillName))
      ? this.listPrerequisiteSkills('supervisor', session.workspacePath, sessionId).filter(
          (s) => s.id !== matchedSkill?.id
        )
      : [];

  const supervisorRoute =
    policy.enabled && policy.supervisorUseBestThinking && revisedAssessment.level !== 'low'
      ? selectBestSupervisorCandidate({
          supervisorAgentId: session.supervisorAgentId,
          agents: availableAgents,
          providers,
          policy,
          exhaustedKeys,
        }) ?? undefined
      : undefined;
  const workerRoutePreview = policy.enabled
    ? selectWorkerRouteCandidate({
        supervisorAgentId: session.supervisorAgentId,
        agents: availableAgents,
        providers,
        policy,
        exhaustedKeys,
      })
    : undefined;

  this.deps.quotaTracker?.setAgentThinkingLevel(
    supervisorRoute?.agentId ?? session.supervisorAgentId,
    revisedAssessment.level,
    supervisorRoute?.modelId
  );

  const revisedSessionMemory = this.buildSessionMemoryBlock(sessionId, 'supervisor', {
    excludeMessageId: feedbackMsg.id,
    currentQuery: `${originalGoal}\n${req.feedback}`,
  });
  const supervisor = this.findAgentByIdOrName(
    session.supervisorAgentId,
    session.supervisorAgentId
  );
  const revisePlaceholder = this.deps.repo.addMessage({
    sessionId,
    senderId: session.supervisorAgentId,
    senderName: supervisor?.displayName ?? session.supervisorAgentId,
    type: 'SUPERVISOR_PLAN',
    content: '正在根据反馈重新思考并修订技术执行方案...',
    attachments: [],
  });
  this.emit({
    type: 'MESSAGE_ADDED',
    message: { ...revisePlaceholder, streaming: true },
  });
  this.emitSupervisorTerminal(
    sessionId,
    `\x1b[36m[AgentOffice 主控]\x1b[0m ${supervisor?.displayName ?? session.supervisorAgentId} 正在修订方案...\r\n\r\n`,
    true
  );

  let reviseRawAccum = '';
  let reviseLastPreview = '';
  const revisedDraft = await this.generateExecutionPlanDraft({
    session,
    supervisorId: session.supervisorAgentId,
    userGoal: originalGoal,
    attachments,
    matchedSkill,
    prerequisiteSkills: revisedPrerequisites,
    sessionMemory: revisedSessionMemory,
    memories,
    availableAgents,
    feedbackHistory,
    assessment: revisedAssessment,
    supervisorRoute,
    workerRoutePreview,
    onTerminalChunk: (termChunk) => {
      this.emitSupervisorTerminal(sessionId, termChunk);
    },
    onPlanChunk: (chunk) => {
      if (!chunk) return;
      reviseRawAccum += chunk;
      const preview = extractPartialPlanMarkdown(reviseRawAccum);
      if (preview && preview !== reviseLastPreview) {
        const delta = preview.startsWith(reviseLastPreview)
          ? preview.slice(reviseLastPreview.length)
          : preview;
        reviseLastPreview = preview;
        this.emit({
          type: 'MESSAGE_STREAM_DELTA',
          sessionId,
          messageId: revisePlaceholder.id,
          delta,
          content: preview,
          timestamp: Date.now(),
        });
      }
    },
  });
  this.emitSupervisorTerminal(sessionId, '\r\n\x1b[32m[主控流式输出完成]\x1b[0m\r\n');

  if (!revisedDraft) return this.closeCancelledPlanner(revisePlaceholder.id);
  const newPayload: PlanPayload = {
    planId: `plan_${randomUUID().slice(0, 8)}`,
    status: 'PENDING',
    ...(originMessageId ? { originMessageId } : {}),
    originalGoal,
    attachmentIds: attachments.map((attachment) => attachment.id),
    disablePrerequisites: prerequisitesDisabled,
    ...(revisedDraft.graphVersion ? { graphVersion: revisedDraft.graphVersion } : {}),
    planningInfo: revisedDraft.planningInfo,
    remainingStages: revisedDraft.remainingStages,
    previousStageSha: msg.planPayload.previousStageSha,
    ...(revisedDraft.planningDiagnostics?.length ? { planningDiagnostics: revisedDraft.planningDiagnostics } : {}),
    skillName: matchedSkill?.name ?? msg.planPayload.skillName,
    ...(revisedPrerequisites.length > 0
      ? { prerequisiteSkills: revisedPrerequisites.map((s) => s.name) }
      : {}),
    planMarkdown: revisedDraft.planMarkdown,
    proposedTasks: revisedDraft.proposedTasks,
    revisionCount: msg.planPayload.revisionCount + 1,
    feedbackHistory,
    thinkingLevel: revisedAssessment.level,
    thinkingMode: revisedAssessment.mode,
    complexityScore: revisedAssessment.score,
    thinkingReason: `${revisedAssessment.label} (${revisedAssessment.score}/100) · ${revisedAssessment.reasons.join('；')}`,
    ...(supervisorRoute ? { routingDecision: supervisorRoute } : {}),
    ...(workerRoutePreview ? { workerRoutePreview } : {}),
  };
  this.planThinkingMap.set(newPayload.planId, revisedAssessment);

  const nextCard = this.deps.repo.updateMessage(revisePlaceholder.id, {
    type: 'PLAN_APPROVAL_CARD',
    content: revisedDraft.planMarkdown,
    skillUsed: newPayload.skillName,
    planPayload: newPayload,
  });
  if (nextCard) {
    this.emit({
      type: 'MESSAGE_UPDATED',
      message: { ...nextCard, streaming: false },
    });
  }

  const awaitingSession = this.deps.repo.updateSession(sessionId, {
    planStatus: 'AWAITING_PLAN_APPROVAL',
  });
  if (awaitingSession) {
    this.emit({ type: 'SESSION_UPDATED', session: awaitingSession });
  }
  this.deps.scanner.setAgentRuntimeOverlay(session.supervisorAgentId, {
    status: 'AWAITING_PLAN_APPROVAL',
    progress: 25,
    currentTaskTitle: `方案已修订 (#${newPayload.revisionCount})，等待确认`,
  });
  this.broadcastAgentsUpdated(sessionId);
}

/**
 * 用户点击 [✕ 取消]
 */
export async function cancelPlan(this: Port, sessionId: string, req: PlanCancelRequest): Promise<void> {
  const session = this.deps.repo.getSessionById(sessionId);
  if (!session) {
    throw new Error(`Session not found: ${sessionId}`);
  }

  const msg = this.getPlanCard(sessionId, req);
  if (msg.planPayload.status === 'CANCELLED') return;
  if (msg.planPayload.status !== 'PENDING') throw new Error('只能取消待确认的方案。');
  const updatedMsg = this.deps.repo.updateMessage(msg.id, {
    planPayload: { ...msg.planPayload, status: 'CANCELLED' },
  });
  if (updatedMsg) this.emit({ type: 'MESSAGE_UPDATED', message: updatedMsg });

  const sysMsg = this.deps.repo.addMessage({
    sessionId,
    senderId: 'system',
    senderName: '系统',
    type: 'SYSTEM_EVENT',
    content: req.reason?.trim()
      ? `方案已取消：${req.reason.trim()}`
      : '执行方案已取消。',
    attachments: [],
  });
  this.emit({ type: 'MESSAGE_ADDED', message: sysMsg });

  const hasPending = this.deps.repo.listMessagesBySession(sessionId).some((entry) =>
    entry.type === 'PLAN_APPROVAL_CARD' && entry.planPayload?.status === 'PENDING'
  );
  const hasActive = this.deps.repo.listThreadsBySession(sessionId).some((thread) => ACTIVE_THREAD_STATUSES.has(thread.status));
  if (hasActive) {
    this.recomputeSessionCompletion(sessionId);
  } else if (!hasPending && session.planStatus === 'AWAITING_PLAN_APPROVAL') {
    this.deps.scanner.setAgentRuntimeOverlay(session.supervisorAgentId, null);
    const updatedSession = this.deps.repo.updateSession(sessionId, { planStatus: 'IDLE', progress: 0 });
    if (updatedSession) this.emit({ type: 'SESSION_UPDATED', session: updatedSession });
  }
  this.broadcastAgentsUpdated(sessionId);
}
