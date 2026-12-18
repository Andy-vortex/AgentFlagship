import type { RecoveryPreview } from '@agent-office/shared';
import type { ManagedRunSnapshot } from '../db/repository.js';
import { assertApproved, assertPolicy, verifyLanded, readRecoveryRequest, RunRecovery } from './run-recovery.js';
import { alternatives, canResumeWith } from './run-adjustment.js';
import { hasReview } from './delivery.js';
import { buildRoutingCandidates, type AgentInfo } from '@agent-office/shared';
import { RunIntegration } from '../pty/run-integration.js';
import { appendKernelLog } from '../utils/logger.js';

import type { OrchestrationPorts } from './orchestrator.js';

type Port = Pick<OrchestrationPorts,
  'deps' |
  'dispatchProposedTasks' |
  'emit' |
  'executionSlots' |
  'getActiveExhaustedKeys' |
  'getAgents' |
  'offerNextPlanStage' |
  'recomputeSessionCompletion' |
  'recoveryAgents' |
  'recoveryVisible' |
  'runBatches' |
  'scheduleManagedRuns' |
  'settleRecoveredRun' |
  'shuttingDown'
>;

export function recoveryAgents(this: Port, supervisor: string): AgentInfo[] {
  const exhausted = this.getActiveExhaustedKeys();
  const agents = this.getAgents(supervisor);
  const policy = this.deps.repo.getModelRoutingPolicy();
  const limited = new Set(buildRoutingCandidates({agents, providers:[], policy, exhaustedKeys:exhausted})
    .filter(c=>c.exhausted).map(c=>c.agentId));
  return agents.map(agent => {
    if (limited.has(agent.id)) return {...agent, installed:false};
    const key = `${agent.kind}:${agent.id}:${agent.quota?.modelId ?? agent.modelId}`;
    if (exhausted.has(key)) return { ...agent, installed: false };
    if (this.executionSlots.isBusy(agent.id, agent.providerId)) return { ...agent, status: 'RUNNING' as const };
    return agent;
  });
}

export function recoveryVisible(this: Port, run: ManagedRunSnapshot): boolean {
  if (run.cancelled || !run.runId) return false;
  const live = this.runBatches.get(run.runId)?.managed;
  switch (run.phase) {
    case 'RUNNING': return !!live && !live.finalizing && !live.cancelled && !run.dismissed;
    case 'INTERRUPTED': return !live || (!!run.settled && !!this.runBatches.get(run.runId)?.feedbackEmitted && !live.cancelled);
    case 'REVIEWED': return !!run.resumed && (!live || !!run.settled);
    case 'PUBLISHED': case 'NO_CHANGES': return !live && !run.settled && run.schemaVersion === 1;
    case 'BLOCKED': case 'NEEDS_REWORK': return !run.dismissed && !!run.review && !run.review.passed;
    default: return false;
  }
}

export async function recoveryPreviews(this: Port, sessionId: string): Promise<RecoveryPreview[]> {
  const repo = this.deps.repo;
  const session = repo.getSessionById(sessionId);
  if (!session) return [];
  const recovery = new RunRecovery(repo);
  const previews: RecoveryPreview[] = [];
  for (const run of repo.listManagedRuns(sessionId)) {
    if ((run.workspaceKey ?? run.workspace) !== session.workspacePath || !this.recoveryVisible(run)) continue;
    const active = run.phase === 'RUNNING';
    const { preview } = await recovery.inspect(run, this.recoveryAgents(session.supervisorAgentId), active);
    if (!preview.suggestion && !preview.actions.includes('prepare') && (active || ['BLOCKED','NEEDS_REWORK'].includes(run.phase))) continue;
    previews.push(preview);
  }
  return previews;
}

export async function confirmRecovery(this: Port, sessionId: string, runId: string, value: unknown): Promise<{ok:true; duplicate:boolean}> {
  const request = readRecoveryRequest(value);
  const repo = this.deps.repo;
  const duplicate = {ok:true, duplicate:true} as const;
  if (repo.isRecoveryDuplicate(sessionId, runId, request)) return duplicate;
  const run = repo.getManagedRun(runId)!;
  const session = repo.getSessionById(sessionId)!;
  if (this.shuttingDown || !this.recoveryVisible(run) || run.workspaceKey !== session.workspacePath) {
    throw new Error('当前会话没有可操作的恢复记录');
  }
  const active = run.phase === 'RUNNING';
  const live = this.runBatches.get(runId)?.managed;
  const checked = await new RunRecovery(repo).inspect(run, this.recoveryAgents(session.supervisorAgentId), active);
  const {action, agentId, taskId, expectedSha} = request;
  const {preview, integration} = checked;
  if (repo.isRecoveryDuplicate(sessionId, runId, request)) return duplicate;
  if (!preview.actions.includes(action)) throw new Error(preview.reason);
  if (action === 'reassign') {
    if (preview.suggestion?.taskId !== taskId || !preview.suggestion?.alternatives.some(a => a.id === agentId) ||
        (active && live?.states.get(taskId!) !== 'pending')) throw new Error('该改派不符合当前任务或成员限制');
    if (active) {
      if (!live?.integration) throw new Error('候选尚未就绪');
      await live.integration.assertReady();
    }
  }
  if (action === 'publish' && !hasReview(run)) throw new Error('验收依据不完整，请重新核对');
  if (action === 'prepare' || action === 'resume' || action === 'publish') await integration?.assertReady();
  const claimed = repo.atomicRun(() => {
    if (repo.claimRecovery(sessionId, runId, request) === 'duplicate') return false;
    if (this.shuttingDown || !this.recoveryVisible(run)) throw new Error('运行状态已变化');
    if (action !== 'end' && action !== 'dismiss') {
      assertApproved(repo, run);
      assertPolicy(repo, run);
    }
    if (action === 'resume') {
      const agents = this.recoveryAgents(session.supervisorAgentId);
      for (const task of run.tasks ?? []) {
        const last = run.attempts?.filter(a => a.taskId === task.id).at(-1);
        const agent = agents.find(a => a.id === run.lockedAgentIds?.[task.id]);
        if (last?.checkpoint && !canResumeWith(task, agent, last.checkpoint.model)) {
          throw new Error('接手成员或模型配置已变化，请重新核对');
        }
      }
    }
    if (action === 'reassign') {
      const task = run.tasks?.find(t => t.id === taskId);
      const locked = run.lockedAgentIds?.[taskId!];
      const model = run.attempts?.filter(a => a.taskId === taskId).at(-1)?.checkpoint?.model;
      const agents = this.recoveryAgents(session.supervisorAgentId);
      if (!task || !locked || !alternatives(agents, locked, task, model).some(a => a.id === agentId) ||
          (active && live?.states.get(taskId!) !== 'pending')) throw new Error('改派成员或任务状态已变化');
      repo.saveManagedRun(runId, {...run, lockedAgentIds:{...run.lockedAgentIds, [taskId!]:agentId!}});
    } else if (action === 'end') {
      repo.saveManagedRun(runId, {...run, cancelled:true, phase:'ENDED', summary:'已结束，保留原现场'});
    } else if (action === 'dismiss') {
      repo.saveManagedRun(runId, {...run, dismissed:true});
    } else if (action === 'publish') {
      repo.saveManagedRun(runId, {...run, phase:'PUBLISHING', publishIntent:expectedSha, feedbackId:'', settled:false});
    } else {
      repo.saveManagedRun(runId, {...run, phase:'PREPARING', resumed:true, settled:false, feedbackId:'', publishIntent:''});
    }
    return true;
  });
  if (!claimed) return duplicate;
  if (action === 'dismiss' && live) live.evidence.dismissed = true;
  if (action === 'reassign' && active && live) {
    live.locks.set(taskId!, agentId!);
    this.scheduleManagedRuns();
  }
  if (action === 'resume' || action === 'prepare') {
    if (this.runBatches.get(runId)?.feedbackEmitted) this.runBatches.delete(runId);
    const {tasks, attachments} = assertApproved(repo, run);
    await this.dispatchProposedTasks(sessionId, tasks, run.goal, undefined, {
      runId, attachments, lockedAgentIds:run.lockedAgentIds, disablePrerequisites:run.disablePrerequisites,
      recovery:checked, allowAutoPublish:false, prepareLock:action === 'prepare' ? run.preflight!.lockHash : undefined,
    });
  }
  if (action === 'publish') {
    const result = await integration!.publish(expectedSha);
    if (!result.merged) {
      repo.saveManagedRun(runId, {...run, phase:'REVIEWED', publishIntent:expectedSha, settled:true});
      throw new Error(result.note ?? '未合入，请重新核对目标工作区');
    }
    repo.saveManagedRun(runId, {...repo.getManagedRun(runId)!, phase:'PUBLISHED'});
    await this.settleRecoveredRun(repo.getManagedRun(runId)!, '主控验收通过，已确认合入目标工作区。');
    await integration!.close(false, t => this.deps.worktreeManager.guardCandidateRemoval(t)).catch(error => appendKernelLog('WARN','REVIEW','候选工作树未清理',error));
  }
  const updated = repo.getSessionById(sessionId);
  if (updated) this.emit({type:'SESSION_UPDATED', session:updated});
  return {ok:true, duplicate:false};
}

export async function settleRecoveredRun(this: Port, run: ManagedRunSnapshot, content: string): Promise<boolean> {
  const repo = this.deps.repo;
  const runId = run.runId!;
  const sessionId = run.sessionId;
  const phase = run.phase === 'NO_CHANGES' ? 'NO_CHANGES' : 'PUBLISHED';
  const recorded = repo.atomicRun(() => {
    const current = repo.getManagedRun(runId);
    if (!current || this.shuttingDown || current.cancelled || (current.settled && current.phase !== 'REVIEWED') ||
        current.revision !== run.revision) return false;
    assertApproved(repo, current);
    assertPolicy(repo, current);
    const message = current.feedbackId && current.phase !== 'REVIEWED' ? undefined : repo.addMessage({sessionId, senderId:'system', senderName:'恢复检查',
      type:'EXECUTION_FEEDBACK', content, attachments:[], linkedThreadId:current.threadIds[0]});
    repo.saveManagedRun(runId, {...current, phase, settled:false, summary:content,
      ...(phase === 'PUBLISHED' ? {publishIntent:current.candidateSha} : {}),
      feedbackId:message?.id ?? current.feedbackId});
    return {message};
  });
  if (!recorded) return false;
  if (recorded.message) this.emit({type:'MESSAGE_ADDED', message:recorded.message});
  this.recomputeSessionCompletion(sessionId, this.runBatches.get(runId), true);
  // 重启后没有内存批次，只更新最新任务，不覆盖其他等待中的方案。
  if (!this.runBatches.has(runId) && repo.getSessionById(sessionId)?.planStatus === 'IDLE' &&
      repo.listMessagesBySession(sessionId).filter(m => m.planPayload).at(-1)?.planPayload?.runId === runId) {
    repo.updateSession(sessionId,{planStatus:'COMPLETED', progress:100});
  }
  await this.offerNextPlanStage(sessionId, runId, run.candidateSha);
  const current = repo.getManagedRun(runId);
  if (current?.phase === phase && !current.cancelled) {
    repo.saveManagedRun(runId, {...current, settled:true});
    const updated = repo.getSessionById(sessionId);
    if (updated) this.emit({type:'SESSION_UPDATED', session:updated});
  }
  return true;
}

/** 只核对已落地结果和补齐反馈，不启动执行器或再次合入。 */
export async function reconcileRuns(this: Port): Promise<void> {
  const repo = this.deps.repo;
  for (const run of repo.listManagedRuns()) {
    if (run.cancelled || (run.settled && run.phase !== 'REVIEWED') || !run.planId || !run.runId || run.schemaVersion !== 1) continue;
    try {
      if (run.phase === 'NO_CHANGES') {
        const {tasks} = assertApproved(repo,run);
        if (!run.originalSha || !run.repository || !run.originalBranch || run.candidateSha !== run.originalSha ||
            tasks.some(task => {
              const last = run.attempts?.filter(a => a.taskId === task.id).at(-1);
              return task.role === 'implement' || task.role === 'docs' || !last?.exitedAt || last.invalidated ||
                last.threadId !== run.taskThreads?.[task.id] || last.after !== run.originalSha || last.before !== last.after ||
                last.input !== last.after || last.exitCode !== 0 || last.receipt !== 'PASSED' ||
                repo.getThreadById(last.threadId)?.receipt?.status !== 'PASSED';
            })) continue;
        const head = await RunIntegration.checkTarget({workspace:run.workspace, repository:run.repository,
          originalSha:run.originalSha, originalBranch:run.originalBranch});
        if (head === run.originalSha) await this.settleRecoveredRun(run,'本轮结果已回传，无代码变更。');
      } else if (run.phase === 'PUBLISHED' || (run.phase === 'REVIEWED' && !!run.publishIntent) ||
          (run.phase === 'INTERRUPTED' && run.interruptedPhase === 'PUBLISHING')) {
        await verifyLanded(repo,run);
        await this.settleRecoveredRun(run, '原目标已包含验收结果，已核对提交并补记。');
      }
    } catch (error) {
      appendKernelLog('WARN','REVIEW','重启核对未完成，保留原现场',error);
    }
  }
}
