import { randomUUID } from 'node:crypto';
import {
  getThinkingLevelMeta,
  type ExecutionReceipt,
  type FileDiffEntry,
  type PlanPayload,
  type ThreadNode,
} from '@agent-office/shared';
import type { DispatchWorkerToolInput, InspectVerifyToolInput, ProposePlanToolInput } from '../mcp/mcp-server.js';
import { validateTaskGraph } from './task-graph.js';
import { extractUnifiedAgentResponse } from './cli-output-cleaner.js';
import { readback } from './readback.js';
import { verifyTaskDelivery } from './delivery-verifier.js';
import { isNonRetryableEnvFailure, SOURCE_CODE_FILE_RE, detectVerificationEvidence } from './orchestration-support.js';

import type { OrchestrationPorts } from './orchestrator.js';

type Port = Pick<OrchestrationPorts,
  'activeThreads' |
  'broadcastAgentsUpdated' |
  'buildReworkReason' |
  'currentThreadGoal' |
  'currentThreadPrerequisitesDisabled' |
  'deps' |
  'dispatchProposedTasks' |
  'emit' |
  'findAgentByIdOrName' |
  'listPrerequisiteSkills' |
  'planThinkingMap' |
  'proposeExecutionPlan' |
  'runBatches' |
  'threadRunIdMap'
>;

export async function offerNextPlanStage(this: Port, sessionId: string, runId: string, sha?: string): Promise<void> {
  if (!sha || !runId.startsWith('run_plan_')) return;
  const plan = this.deps.repo.findMessageByPlanId(sessionId, runId.slice(4))?.planPayload;
  if (!plan?.remainingStages?.length || plan.status !== 'APPROVED' || !plan.planningInfo) return;
  if (this.deps.repo.listMessagesBySession(sessionId).some(m => m.planPayload?.previousPlanId === plan.planId)) return;
  const [next, ...remainingStages] = plan.remainingStages;
  const ids = new Set(next.map(t => t.id));
  await this.proposeExecutionPlan({
    ...plan, sessionId, requireApproval: true, previousPlanId: plan.planId, previousStageSha: sha,
    planningInfo: { ...plan.planningInfo, stage: plan.planningInfo.stage + 1 },
    proposedTasks: next.map(t => ({ ...t, dependsOn: t.dependsOn?.filter(id => ids.has(id)) })),
    remainingStages,
  });
}

export async function proposeExecutionPlan(this: Port,
  input: ProposePlanToolInput & Pick<PlanPayload, 'originMessageId' | 'originalGoal' |
    'attachmentIds' | 'disablePrerequisites' | 'graphVersion' | 'planningDiagnostics' | 'planningInfo' | 'remainingStages' | 'previousStageSha' | 'previousPlanId'> & {
    existingMessageId?: string; requireApproval?: boolean;
  }
): Promise<PlanPayload> {
  const session = this.deps.repo.getSessionById(input.sessionId);
  if (!session) {
    throw new Error(`Session not found: ${input.sessionId}`);
  }

  const awaitingApproval = session.requirePlanApproval || input.requireApproval || input.proposedTasks.length === 0;
  const proposedTasks = input.proposedTasks.length === 0 && input.planningDiagnostics?.length
    ? []
    : validateTaskGraph(input.proposedTasks, { strict: input.graphVersion === 1 });
  const origin = input.originMessageId ? this.deps.repo.getMessageById(input.originMessageId) : undefined;
  if (input.originMessageId && (origin?.sessionId !== input.sessionId || origin.type !== 'USER_TEXT')) {
    throw new Error('规划来源消息与当前会话不匹配');
  }

  const planPayload: PlanPayload = {
    planId: `plan_${randomUUID().slice(0, 8)}`,
    status: awaitingApproval ? 'PENDING' : 'APPROVED',
    ...(origin ? { originMessageId: origin.id } : {}),
    ...(input.originalGoal !== undefined ? { originalGoal: input.originalGoal } : {}),
    ...(input.attachmentIds ? { attachmentIds: [...input.attachmentIds] } : {}),
    ...(input.disablePrerequisites !== undefined ? { disablePrerequisites: input.disablePrerequisites } : {}),
    ...(input.graphVersion ? { graphVersion: input.graphVersion } : {}),
    planningInfo: input.planningInfo,
    remainingStages: input.remainingStages,
    previousStageSha: input.previousStageSha,
    previousPlanId: input.previousPlanId,
    ...(input.planningDiagnostics?.length ? { planningDiagnostics: input.planningDiagnostics } : {}),
    skillName: input.skillName,
    ...(input.prerequisiteSkills && input.prerequisiteSkills.length > 0
      ? { prerequisiteSkills: input.prerequisiteSkills }
      : {}),
    planMarkdown: input.planMarkdown,
    proposedTasks,
    revisionCount: 0,
    feedbackHistory: [],
    ...(input.thinkingLevel ? { thinkingLevel: input.thinkingLevel } : {}),
    ...(input.thinkingMode ? { thinkingMode: input.thinkingMode } : {}),
    ...(input.complexityScore !== undefined ? { complexityScore: input.complexityScore } : {}),
    ...(input.thinkingReason ? { thinkingReason: input.thinkingReason } : {}),
    ...(input.routingDecision ? { routingDecision: input.routingDecision } : {}),
    ...(input.workerRoutePreview ? { workerRoutePreview: input.workerRoutePreview } : {}),
  };
  if (input.thinkingLevel) {
    const meta = getThinkingLevelMeta(input.thinkingLevel);
    this.planThinkingMap.set(planPayload.planId, {
      mode: input.thinkingMode ?? 'auto',
      level: input.thinkingLevel,
      score: input.complexityScore ?? 50,
      label: meta.label,
      shortLabel: meta.shortLabel,
      reasons: input.thinkingReason ? [input.thinkingReason] : [meta.description],
    });
  }

  if (!awaitingApproval) planPayload.runId = `run_${planPayload.planId}`;
  const supervisor = this.findAgentByIdOrName(session.supervisorAgentId, session.supervisorAgentId);
  const message = this.deps.repo.persistPlanMessage({
    sessionId: input.sessionId, supervisorId: session.supervisorAgentId,
    supervisorName: supervisor?.displayName ?? session.supervisorAgentId,
    plan: planPayload, existingMessageId: input.existingMessageId,
  });
  if (!message) throw new Error('保存方案失败');
  if (input.existingMessageId) this.emit({ type: 'MESSAGE_UPDATED', message: { ...message, streaming: false } });
  else this.emit({ type: 'MESSAGE_ADDED', message });

  if (awaitingApproval) {
    const updatedSession = this.deps.repo.updateSession(input.sessionId, {
      planStatus: 'AWAITING_PLAN_APPROVAL',
    });
    this.deps.scanner.setAgentRuntimeOverlay(session.supervisorAgentId, {
      status: 'AWAITING_PLAN_APPROVAL',
      progress: 25,
      currentTaskTitle: '等待方案确认',
    });
    if (updatedSession) {
      this.emit({ type: 'SESSION_UPDATED', session: updatedSession });
    }
    this.broadcastAgentsUpdated(input.sessionId);
  }

  return planPayload;
}

export async function dispatchWorker(this: Port, input: DispatchWorkerToolInput): Promise<ThreadNode> {
  const session = this.deps.repo.getSessionById(input.sessionId);
  if (!session) throw new Error('会话不存在');
  if (session.requirePlanApproval) throw new Error('当前会话要求先提出方案并由用户确认');
  const batch = await this.dispatchProposedTasks(input.sessionId, [{
    id: 'task_1', agentId: input.agentId, title: input.taskTitle,
    executionSpec: input.executionSpec, targetFiles: input.targetFiles ?? [],
  }], input.taskTitle, undefined, { allowAutoPublish: false, lockedAgentIds: { task_1: input.agentId } });
  return this.deps.repo.getThreadById(batch.threadIds[0])!;
}

export async function inspectAndVerify(this: Port, input: InspectVerifyToolInput): Promise<ExecutionReceipt> {
  const thread = this.deps.repo.getThreadById(input.threadId);
  if (!thread?.receipt) throw new Error('线程尚未完成证据检查');
  return thread.receipt;
}

export async function collectExecutionReceipt(this: Port, input: InspectVerifyToolInput, checkpoint: boolean): Promise<ExecutionReceipt> {
  const thread = this.deps.repo.getThreadById(input.threadId);
  if (!thread) {
    throw new Error(`Thread not found: ${input.threadId}`);
  }
  const runtime = this.activeThreads.get(input.threadId);
  const startedAt = runtime?.startedAt ?? thread.createdAt;
  const durationMs = Math.max(100, Date.now() - startedAt);

  let files: FileDiffEntry[] = [];
  if (runtime?.worktreeCtx) {
    files = await this.deps.worktreeManager.collectDiff(runtime.worktreeCtx);
  }

  const additions = files.reduce((acc, f) => acc + f.additions, 0);
  const deletions = files.reduce((acc, f) => acc + f.deletions, 0);

  const isAborted = runtime?.abortedByUser ?? false;
  const exitCode = runtime?.exitCode ?? null;
  const logs = runtime?.logBuffer ?? thread.logSnapshot;
  // 超时由下方专门的超时回执处理，不按普通非零退出返工。
  const timedOut = !!runtime?.timedOut || logs.includes('[超时保护]');
  const outputExcerpt = extractUnifiedAgentResponse({
    agentId: thread.agentId,
    rawLogs: logs,
    assistantOutput: runtime?.assistantOutput,
    maxChars: 28000,
  });
  // 运行态已被清理（例如会话被删除）时退出状态未知，不能按成功处理。
  if (exitCode === null) {
    return {status:'FAILED', durationMs, filesChanged:files.length, additions, deletions, files,
      summary:'未取得执行器退出状态，结果未验收。', outputExcerpt, verifiedAt:Date.now()};
  }
  const session = this.deps.repo.getSessionById(thread.sessionId);
  const hasFatalError =
    isAborted ||
    (exitCode !== 0 && !timedOut);

  if (checkpoint && !isAborted && exitCode !== 0) {
    return {status:'FAILED', durationMs, filesChanged:files.length, additions, deletions, files,
      summary:`CLI 已退出（退出码 ${exitCode}），未交付，已保留现场。`, outputExcerpt, verifiedAt:Date.now()};
  }
  const envFailureReason = !isAborted
    ? isNonRetryableEnvFailure(exitCode, logs, durationMs)
    : null;

  if (hasFatalError && envFailureReason) {
    if (runtime?.worktreeCtx) {
      await this.deps.worktreeManager.cleanupWorktree(runtime.worktreeCtx);
    }
    return {
      status: 'FAILED',
      durationMs,
      filesChanged: files.length,
      additions,
      deletions,
      summary: `执行失败：${envFailureReason}（已快速熔断）`,
      outputExcerpt,
      testOutput: logs.slice(-800),
      files,
      verifiedAt: Date.now(),
    };
  }

  if (hasFatalError && !isAborted && thread.attempt < thread.maxAttempts) {
    const diag = this.buildReworkReason(exitCode, logs, session?.workspacePath);
    const receipt: ExecutionReceipt = {
      status: 'NEEDS_REWORK',
      durationMs,
      filesChanged: files.length,
      additions,
      deletions,
      summary: `第 ${thread.attempt} 次执行未通过验收：${diag.summary}`,
      outputExcerpt,
      testOutput: diag.detail,
      files,
      verifiedAt: Date.now(),
    };
    return receipt;
  }

  if (hasFatalError) {
    if (runtime?.worktreeCtx) {
      await this.deps.worktreeManager.cleanupWorktree(runtime.worktreeCtx);
    }
    const diag = !isAborted
      ? this.buildReworkReason(exitCode, logs, session?.workspacePath)
      : null;
    return {
      status: 'FAILED',
      durationMs,
      filesChanged: files.length,
      additions,
      deletions,
      summary: isAborted
        ? '任务已被用户手动终止'
        : `执行失败（已尝试 ${thread.attempt}/${thread.maxAttempts} 次）：${diag?.summary ?? ''}`,
      outputExcerpt,
      testOutput: diag?.detail || logs.slice(-800),
      files,
      verifiedAt: Date.now(),
    };
  }

  const timeoutSecMatch = logs.match(/\[超时保护\](?:\x1b\[[0-9;]*m)?\s*子 CLI 执行超过\s*(\d+)\s*秒/);
  const timeoutSecLabel = timeoutSecMatch?.[1] ? `${timeoutSecMatch[1]}s` : '600s';

  // 通用交付落地核验（检查文本、链接、图片、HTML/SVG 与文件是否真实落地）
  const taskRun = this.runBatches.get(this.threadRunIdMap.get(thread.id) ?? '')?.managed;
  const assignedTask = taskRun?.tasks.find(t => taskRun.threads.get(t.id) === thread.id);
  const isReadOnly = assignedTask?.role === 'verify' || assignedTask?.writeScope?.length === 0;
  const deliveryCheck = verifyTaskDelivery({
    title: thread.title,
    executionSpec: assignedTask?.executionSpec ?? thread.executionSpec,
    userGoal: isReadOnly || assignedTask?.writeScope ? undefined : this.currentThreadGoal(thread),
    targetFiles: isReadOnly ? [] : thread.targetFiles,
    outputExcerpt,
    files,
    executionPath: runtime?.worktreeCtx?.executionPath,
    workspacePath: runtime?.worktreeCtx ? undefined : session?.workspacePath,
  });
  if (!timedOut && !isReadOnly && assignedTask && runtime?.worktreeCtx?.baseCommit) {
    const ctx=runtime.worktreeCtx;
    const prior=taskRun?.evidence.attempts.filter(a=>a.taskId===assignedTask.id && a.after && a.receipt==='PASSED').flatMap(a=>a.files ?? []);
    const result=await readback(ctx.executionPath,assignedTask,files,ctx.baseCommit!,prior);
    if ('error' in result) {
      deliveryCheck.passed=false;
      deliveryCheck.summary='强制回读：'+result.error;
      deliveryCheck.missingLabels.push('工作树回读');
      deliveryCheck.checks.push({kind:'file',label:'工作树回读',required:true,ok:false,detail:result.error});
    } else runtime.readbackBlobs=result.blobs;
  }

  if (!deliveryCheck.passed || timedOut) {
    return {
      status: !timedOut && thread.attempt < thread.maxAttempts ? 'NEEDS_REWORK' : 'FAILED',
      durationMs, filesChanged: files.length, additions, deletions,
      summary: timedOut ? `执行达到 ${timeoutSecLabel} 超时上限；结果未验收` : `交付核验未通过：${deliveryCheck.summary}`,
      outputExcerpt, testOutput: deliveryCheck.summary, files, deliveryCheck, verifiedAt: Date.now(),
    };
  }

  const summaryParts = [files.length > 0
    ? `已采集 ${files.length} 个文件变更 (+${additions} / -${deletions})，待批次验收`
    : '已采集执行结果'];

  // 交付前实证验收检测（Evidence Gate）：启用执行前置且改动代码文件时检测验证命令痕迹
  const prerequisitesDisabled = this.currentThreadPrerequisitesDisabled(thread);
  const hasCodeChanges = files.some((f) => SOURCE_CODE_FILE_RE.test(f.path));
  if (
    hasCodeChanges &&
    !prerequisitesDisabled &&
    this.listPrerequisiteSkills('worker', session?.workspacePath).length > 0
  ) {
    summaryParts.push(
      detectVerificationEvidence(logs)
        ? '已附实证验证'
        : '⚠️ 改动代码但未检测到验证命令输出（建议复核）'
    );
  }

  return {
    status: 'PASSED',
    durationMs,
    filesChanged: files.length,
    additions,
    deletions,
    summary: summaryParts.join(' · '),
    outputExcerpt,
    testOutput: logs.slice(-800),
    files,
    deliveryCheck,
    verifiedAt: Date.now(),
  };
}
