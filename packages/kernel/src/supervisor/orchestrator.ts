import type { RecoveryPreview } from '@agent-office/shared';
import type { ManagedRunSnapshot } from '../db/repository.js';
import { verifyLanded } from './run-recovery.js';
import { previewDispatch } from './dispatch-advice.js';
import { projectInsights } from './project-insights.js';
import { hasReview } from './delivery.js';
import {
  type AgentInfo,
  type Attachment,
  type ChatMessage,
  type ComplexityAssessment,
  type DispatchTranscriptItem,
  type ExecutionReceipt,
  type InterveneThreadRequest,
  type ModelRouteDecision,
  type ModelRoutingPolicy,
  type PlanApproveRequest,
  type PlanCancelRequest,
  type PlanPayload,
  type PlanReviseRequest,
  type ProjectMemory,
  type ProposedTask,
  type SendMessageRequest,
  type SkillItem,
  type ThinkingLevel,
  type ThinkingMode,
  type ThreadNode,
  type WsServerEvent,
} from '@agent-office/shared';
import type { TokenEfficiencySummary, TokenTelemetryPhase } from '../db/repository.js';
import { ContextPackBuilder } from '../indexer/context-pack.js';
import { ProjectBlueprintService } from '../indexer/project-blueprint.js';
import { RepoIndexer, type RepoIndexResult } from '../indexer/repo-indexer.js';
import type {
  DispatchWorkerToolInput,
  FindReferencesToolInput,
  FindSymbolToolInput,
  GetProjectBlueprintToolInput,
  GetRepoMapToolInput,
  InspectVerifyToolInput,
  MatchSkillToolInput,
  ProposePlanToolInput,
  ReadHistoryMessageToolInput,
  ReadSymbolBodyToolInput,
  SearchHistoryToolInput,
  SupervisorToolHandlers,
} from '../mcp/mcp-server.js';
import { type ReviewRunOptions } from './run-review.js';
import { ExecutionSlots, validateTaskGraph } from './task-graph.js';
import { PlanningBudget } from './planning-budget.js';
import { type PlanDraftResult } from './planning-json.js';
import type { CallEntry } from '@agent-office/shared';
import { type ThreadRuntimeState, type RunBatchState, type ManagedRun, type DispatchPlanOptions, type OrchestratorDeps } from './orchestration-support.js';

import * as context from './ops-context.js';
import * as receipts from './ops-receipts.js';
import * as directives from './ops-directives.js';
import * as approval from './ops-approval.js';
import * as recovery from './ops-recovery.js';
import * as scheduling from './ops-scheduling.js';
import * as lifecycle from './ops-lifecycle.js';
import * as workers from './ops-workers.js';
import * as prompts from './ops-prompts.js';
import * as memory from './ops-memory.js';
import * as planning from './ops-planning.js';

export { buildPurifiedCliArgs, type OrchestratorDeps } from './orchestration-support.js';

export class Orchestrator implements SupervisorToolHandlers {
  private readonly activeThreads = new Map<string, ThreadRuntimeState>();
  private readonly sessionAttachmentsCache = new Map<string, Attachment[]>();
  private readonly runBatches = new Map<string, RunBatchState>();
  private readonly executionSlots = new ExecutionSlots();
  private pumpQueued = false;
  private pumpOffset = 0;
  private shuttingDown = false;
  // Member work and batch acceptance still running, so shutdown can let them stop
  // before the caller closes the database or removes their folders.
  private readonly inFlight = new Set<Promise<void>>();
  private readonly threadRunIdMap = new Map<string, string>();
  private readonly sessionLastGoal = new Map<string, string>();
  private readonly threadThinkingMap = new Map<string, ComplexityAssessment>();
  private readonly planThinkingMap = new Map<string, ComplexityAssessment>();
  private readonly sessionLastThinking = new Map<string, ComplexityAssessment>();
  private readonly threadRouteMap = new Map<string, ModelRouteDecision>();
  private readonly threadUsageMap = new Map<
    string,
    { usedTokens: number; promptTokens: number; completionTokens: number; tokenSource?: ThreadNode['tokenSource'] }
  >();
  private readonly exhaustedRouteKeys = new Map<string, { reason: string; until: number }>();
  private readonly sessionPrerequisitesDisabled = new Map<string, boolean>();
  private readonly directMentionThreadIds = new Set<string>();
  private readonly summarizingSessions = new Set<string>();
  private readonly lastThreadLogPersistAt = new Map<string, number>();
  private readonly threadSavedDiagChars = new Map<string, number>();
  private readonly repoIndexer: RepoIndexer;
  private readonly blueprintService: ProjectBlueprintService;
  private readonly contextPackBuilder: ContextPackBuilder;

  constructor(private readonly deps: OrchestratorDeps) {
    this.repoIndexer = deps.repoIndexer ?? new RepoIndexer(deps.repo);
    this.blueprintService = new ProjectBlueprintService(deps.repo, this.repoIndexer);
    this.contextPackBuilder = new ContextPackBuilder(deps.repo, this.repoIndexer);
  }

  listRecentDispatchTranscripts(limit = 30, sessionId?: string): DispatchTranscriptItem[] {
    return context.listRecentDispatchTranscripts.call(this.ports, limit, sessionId);
  }

  private recordWorkerDispatchTranscript(params: {
    thread: ThreadNode;
    workerAgent: AgentInfo;
    modelId: string;
    routeStage?: ModelRouteDecision['stage'];
    dispatchedPrompt: string;
    systemPrompt?: string;
    thinkingLevel: ThinkingLevel;
  }): void {
    return context.recordWorkerDispatchTranscript.call(this.ports, params);
  }

  private markRouteExhausted(route: ModelRouteDecision, reason: string): void {
    return context.markRouteExhausted.call(this.ports, route, reason);
  }

  private getActiveExhaustedKeys(): Set<string> {
    return context.getActiveExhaustedKeys.call(this.ports);
  }

  private resolveAgentForRoute(
    route: ModelRouteDecision,
    supervisorId: string
  ): AgentInfo {
    return context.resolveAgentForRoute.call(this.ports, route, supervisorId);
  }

  private emit(event: WsServerEvent): void {
    return context.emit.call(this.ports, event);
  }

  getAgents(supervisorAgentId: string): AgentInfo[] {
    return context.getAgents.call(this.ports, supervisorAgentId);
  }

  private broadcastAgentsUpdated(sessionId?: string): void {
    return context.broadcastAgentsUpdated.call(this.ports, sessionId);
  }

  async matchAndLoadSkill(input: MatchSkillToolInput): Promise<SkillItem | null> {
    const result=await context.matchAndLoadSkill.call(this.ports,input);
    if (result && input.sessionId) this.deps.plugins?.recordSkill(input.sessionId,result);
    return result;
  }

  listPrerequisiteSkills(role?: 'supervisor' | 'worker', workspacePath?: string, sessionId?: string): SkillItem[] {
    const skills=context.listPrerequisiteSkills.call(this.ports,role,workspacePath);
    if (sessionId) for(const skill of skills) this.deps.plugins?.recordSkill(sessionId,skill);
    return skills;
  }

  private buildSessionMemoryBlock(
    sessionId: string,
    role: 'supervisor' | 'worker',
    options?: {
      excludeMessageId?: string;
      excludeThreadId?: string;
      currentQuery?: string;
      targetAgentId?: string;
    }
  ): string {
    return context.buildSessionMemoryBlock.call(this.ports, sessionId, role, options);
  }

  searchConversationHistory(input: SearchHistoryToolInput): Promise<{
    total: number;
    results: Array<{
      messageId: string;
      sessionId: string;
      sessionTitle?: string;
      type: string;
      senderName?: string;
      timestamp: number;
      timeText: string;
      excerpt: string;
      fullLength: number;
    }>;
  }> {
    return context.searchConversationHistory.call(this.ports, input);
  }

  readHistoryMessage(input: ReadHistoryMessageToolInput): Promise<{
    found: boolean;
    sessionTitle?: string;
    targetMessageId?: string;
    messages: Array<{
      messageId: string;
      type: string;
      senderName?: string;
      timestamp: number;
      timeText: string;
      content: string;
      isTarget: boolean;
    }>;
  }> {
    return context.readHistoryMessage.call(this.ports, input);
  }

  private resolveWorkspacePath(requestedPath?: string): string {
    return context.resolveWorkspacePath.call(this.ports, requestedPath);
  }

  indexWorkspaceRepo(workspacePath?: string, force = false): Promise<RepoIndexResult> {
    return context.indexWorkspaceRepo.call(this.ports, workspacePath, force);
  }

  getRepoIndexStatus(workspacePath?: string) {
    const target = this.resolveWorkspacePath(workspacePath);
    return {
      schemaVersion: this.deps.repo.getSchemaVersion(),
      stats: this.repoIndexer.getStats(target),
    };
  }

  async getRepoMap(input: GetRepoMapToolInput) {
    const target = this.resolveWorkspacePath(input.workspacePath);
    const result = await this.repoIndexer.buildRepoMap(target, {
      focusDir: input.focusDir,
      query: input.query,
      maxChars: input.maxChars,
    });
    return {
      workspacePath: target,
      map: result.text,
      shownFiles: result.shownFiles,
      stats: {
        fileCount: result.stats.fileCount,
        symbolCount: result.stats.symbolCount,
        edgeCount: result.stats.edgeCount,
        lastIndexedAt: result.stats.lastIndexedAt,
      },
    };
  }

  async findSymbol(input: FindSymbolToolInput) {
    const target = this.resolveWorkspacePath(input.workspacePath);
    const symbols = await this.repoIndexer.findSymbol(target, {
      query: input.query,
      kind: input.kind,
      filePrefix: input.filePrefix,
      limit: input.limit,
    });
    return {
      workspacePath: target,
      total: symbols.length,
      symbols: symbols.map((s) => ({
        name: s.name,
        qualifiedName: s.qualifiedName,
        kind: s.kind,
        relPath: s.relPath,
        startLine: s.startLine,
        endLine: s.endLine,
        exported: s.exported,
        signature: s.signature,
        docSummary: s.docSummary,
      })),
    };
  }

  async readSymbolBody(input: ReadSymbolBodyToolInput) {
    const target = this.resolveWorkspacePath(input.workspacePath);
    const res = await this.repoIndexer.readSymbolBody(target, {
      filePath: input.filePath,
      symbolName: input.symbolName,
      startLine: input.startLine,
      endLine: input.endLine,
      contextLines: input.contextLines,
    });
    return {
      found: res.found,
      workspacePath: res.workspacePath,
      relPath: res.relPath,
      symbolName: res.symbolName,
      startLine: res.startLine,
      endLine: res.endLine,
      totalLines: res.totalLines,
      truncated: res.truncated,
      content: res.content,
      ...(res.error ? { error: res.error } : {}),
    };
  }

  async findReferences(input: FindReferencesToolInput) {
    const target = this.resolveWorkspacePath(input.workspacePath);
    const res = await this.repoIndexer.findReferences(target, {
      symbolName: input.symbolName,
      limit: input.limit,
    });
    return {
      workspacePath: target,
      symbolName: res.symbolName,
      definitions: res.definitions.map((d) => ({
        name: d.name,
        qualifiedName: d.qualifiedName,
        kind: d.kind,
        relPath: d.relPath,
        startLine: d.startLine,
        endLine: d.endLine,
        signature: d.signature,
      })),
      importEdges: res.importEdges.map((e) => ({
        sourceRelPath: e.sourceRelPath,
        targetSpecifier: e.targetSpecifier,
        resolvedRelPath: e.resolvedRelPath,
        importedNames: e.importedNames,
      })),
      references: res.references,
    };
  }

  async getProjectBlueprint(input?: GetProjectBlueprintToolInput) {
    const target = this.resolveWorkspacePath(input?.workspacePath);
    const bp = await this.blueprintService.getOrBuildBlueprint(target, {
      force: Boolean(input?.force),
    });
    return {
      workspacePath: bp.workspacePath,
      techStack: bp.techStack,
      packageManager: bp.packageManager,
      scripts: bp.scripts,
      moduleMap: bp.moduleMap,
      conventions: bp.conventions,
      blueprintMarkdown: bp.blueprintMarkdown,
      updatedAt: bp.updatedAt,
    };
  }

  async buildTaskContextPack(input: {
    sessionId: string;
    threadId?: string;
    workspacePath?: string;
    taskTitle: string;
    executionSpec: string;
    targetFiles: string[];
    siblingTargetFiles?: string[];
    maxChars?: number;
  }) {
    const session = this.deps.repo.getSessionById(input.sessionId);
    const workspace = this.resolveWorkspacePath(input.workspacePath ?? session?.workspacePath);
    return this.contextPackBuilder.buildAndPersistContextPack({
      sessionId: input.sessionId,
      threadId: input.threadId,
      workspacePath: workspace,
      taskTitle: input.taskTitle,
      executionSpec: input.executionSpec,
      targetFiles: input.targetFiles,
      siblingTargetFiles: input.siblingTargetFiles,
      maxChars: input.maxChars,
    });
  }

  listSessionContextPacks(sessionId: string, limit = 20) {
    return this.deps.repo.listContextPacksBySession(sessionId, limit);
  }

  getTokenEfficiencySummary(sessionId?: string): TokenEfficiencySummary {
    return context.getTokenEfficiencySummary.call(this.ports, sessionId);
  }

  private recordTelemetryMetric(params: {
    sessionId: string;
    threadId?: string | null;
    agentId: string;
    agentName: string;
    modelId: string;
    phase: TokenTelemetryPhase;
    attempt?: number;
    promptTokens: number;
    completionTokens: number;
    cachedPromptTokens?: number;
    staticPrefixTokens?: number;
    contextPackTokens?: number;
    prefixHash?: string;
    savedDiagChars?: number;
  }): void {
    return context.recordTelemetryMetric.call(this.ports, params);
  }

  private buildRepoMapContextBlock(
    workspacePath: string,
    opts?: {
      query?: string;
      targetFiles?: string[];
      maxChars?: number;
      maxFiles?: number;
      includeMcpHint?: boolean;
    }
  ): Promise<string> {
    return context.buildRepoMapContextBlock.call(this.ports, workspacePath, opts);
  }

  private offerNextPlanStage(sessionId: string, runId: string, sha?: string): Promise<void> {
    return receipts.offerNextPlanStage.call(this.ports, sessionId, runId, sha);
  }

  proposeExecutionPlan(
    input: ProposePlanToolInput & Pick<PlanPayload, 'originMessageId' | 'originalGoal' |
      'attachmentIds' | 'disablePrerequisites' | 'graphVersion' | 'planningDiagnostics' | 'planningInfo' | 'remainingStages' | 'previousStageSha' | 'previousPlanId'> & {
      existingMessageId?: string; requireApproval?: boolean;
    }
  ): Promise<PlanPayload> {
    return receipts.proposeExecutionPlan.call(this.ports, input);
  }

  dispatchWorker(input: DispatchWorkerToolInput): Promise<ThreadNode> {
    return receipts.dispatchWorker.call(this.ports, input);
  }

  inspectAndVerify(input: InspectVerifyToolInput): Promise<ExecutionReceipt> {
    return receipts.inspectAndVerify.call(this.ports, input);
  }

  private collectExecutionReceipt(input: InspectVerifyToolInput, checkpoint = false): Promise<ExecutionReceipt> {
    return receipts.collectExecutionReceipt.call(this.ports, input, checkpoint);
  }

  handleUserMessage(
    sessionId: string,
    req: SendMessageRequest
  ): Promise<ChatMessage> {
    return directives.handleUserMessage.call(this.ports, sessionId, req);
  }

  private parseUserDirective(
    req: SendMessageRequest,
    supervisorAgentId: string
  ): {
    cleanContent: string;
    targetAgentId?: string;
    explicitSkillName?: string;
    thinkingMode: ThinkingMode;
    disablePrerequisites: boolean;
    planOnly: boolean;
    confirmPlan: boolean;
  } {
    return directives.parseUserDirective.call(this.ports, req, supervisorAgentId);
  }

  private orchestrateUserDirective(
    sessionId: string,
    parsed: {
      cleanContent: string;
      targetAgentId?: string;
      explicitSkillName?: string;
      thinkingMode: ThinkingMode;
      disablePrerequisites: boolean;
      planOnly: boolean;
      confirmPlan: boolean;
    },
    attachments: Attachment[],
    currentMessageId?: string
  ): Promise<void> {
    return directives.orchestrateUserDirective.call(this.ports, sessionId, parsed, attachments, currentMessageId);
  }

  private getPlanCard(sessionId: string, req: { planId: string; messageId?: string }): ChatMessage & { planPayload: PlanPayload } {
    return approval.getPlanCard.call(this.ports, sessionId, req);
  }

  teamContext(sessionId: string, planId: string) {
    const dispatch = this.dispatchPreview(sessionId,planId);
    const {repo} = this.deps;
    const session = repo.getSessionById(sessionId)!;
    const {planPayload:plan,senderId} = this.getPlanCard(sessionId,{planId});
    if (senderId !== session.supervisorAgentId) throw new Error('方案主控已变化，请重新规划');
    const policy=repo.getModelRoutingPolicy();
    const reviewer=session.supervisorAgentId;
    const owner=this.getAgents(reviewer).find(a=>a.id===reviewer);
    const configured=owner?.kind==='api' ? repo.getCustomAgentById(reviewer) : undefined;
    const providerId=configured?.providerId ?? owner?.providerId;
    const provider=providerId && owner?.kind==='api' ? repo.getProviderRawById(providerId) : undefined;
    const reviewReady=owner?.kind==='api' ? !!(provider?.apiKey && (configured?.modelId ?? owner.modelId ?? provider.selectedModel)) :
      !!(reviewer==='claude' && owner?.installed && owner.executablePath && policy.cliReviewByWorkspace?.[session.workspacePath]);
    return {dispatch,reviewer,reviewReady,concurrency:policy.workerConcurrency??3,
      checks:policy.approvedVerificationChecksByWorkspace?.[session.workspacePath]??[],
      tasks:validateTaskGraph(plan.proposedTasks,{strict:plan.graphVersion===1})};
  }

  dispatchPreview(sessionId: string, planId: string) {
    const {repo} = this.deps;
    const session = repo.getSessionById(sessionId);
    const {id, planPayload:plan} = this.getPlanCard(sessionId,{planId});
    if (!session || plan.status !== 'PENDING') throw new Error('方案不再待确认。');
    const tasks = validateTaskGraph(plan.proposedTasks,{strict:plan.graphVersion === 1});
    const profile = projectInsights(session.workspacePath,repo.listSessions(),repo.listManagedRuns());
    const exhausted = this.getActiveExhaustedKeys();
    return previewDispatch([sessionId,session.workspacePath,id,planId,String(plan.revisionCount),session.supervisorAgentId],
      tasks,this.getAgents(session.supervisorAgentId).filter(a=>a.id!==session.supervisorAgentId &&
        !this.executionSlots.isBusy(a.id,a.providerId) && !exhausted.has('cli:'+a.id+':'+a.modelId)),profile.profiles);
  }

  private getPlanOrigin(message: ChatMessage & { planPayload: PlanPayload }): {
    originalGoal: string; attachments: Attachment[]; originMessageId?: string;
  } {
    return approval.getPlanOrigin.call(this.ports, message);
  }

  approvePlan(sessionId: string, req: PlanApproveRequest): Promise<void> {
    return approval.approvePlan.call(this.ports, sessionId, req);
  }

  revisePlan(sessionId: string, req: PlanReviseRequest): Promise<void> {
    return approval.revisePlan.call(this.ports, sessionId, req);
  }

  cancelPlan(sessionId: string, req: PlanCancelRequest): Promise<void> {
    return approval.cancelPlan.call(this.ports, sessionId, req);
  }

  private recoveryAgents(supervisor: string): AgentInfo[] {
    return recovery.recoveryAgents.call(this.ports, supervisor);
  }

  private recoveryVisible(run: ManagedRunSnapshot): boolean {
    return recovery.recoveryVisible.call(this.ports, run);
  }

  recoveryPreviews(sessionId: string): Promise<RecoveryPreview[]> {
    return recovery.recoveryPreviews.call(this.ports, sessionId);
  }

  confirmRecovery(sessionId: string, runId: string, value: unknown): Promise<{ok:true; duplicate:boolean}> {
    return recovery.confirmRecovery.call(this.ports, sessionId, runId, value);
  }

  /** 独立于 publish 的只读 Git 操作。客户端不能指定路径或替换审批依据。 */
  async checkDelivery(sessionId: string, runId: string, input: unknown) {
    const {repo} = this.deps;
    if (!input || typeof input !== 'object' || !('revision' in input) || !('candidate' in input) ||
        Object.keys(input).length !== 2) throw new Error('核对参数不完整');
    const run = repo.getManagedRun(runId);
    if (!run || run.sessionId !== sessionId || run.candidateSha !== input.candidate || run.cancelled || this.shuttingDown)
      throw new Error('候选已变化，请刷新');
    if (run.phase === 'PUBLISHED' && run.settled && run.publishIntent === run.candidateSha && hasReview(run))
      return {ok:true, duplicate:true};
    if (run.revision !== input.revision || !(run.phase === 'REVIEWED' ||
        (run.phase === 'INTERRUPTED' && run.interruptedPhase === 'PUBLISHING'))) throw new Error('状态已变化，请刷新');
    await verifyLanded(repo,run);
    const settled = await this.settleRecoveredRun(run, '已核对：目标分支与验收提交完全一致，未执行合入或发布。');
    const latest = repo.getManagedRun(runId);
    if (latest?.phase !== 'PUBLISHED' || latest.candidateSha !== run.candidateSha) throw new Error('核对期间状态变化，请刷新');
    return {ok:true, duplicate:!settled};
  }

  private settleRecoveredRun(run: ManagedRunSnapshot, content: string): Promise<boolean> {
    return recovery.settleRecoveredRun.call(this.ports, run, content);
  }

  reconcileRuns(): Promise<void> {
    return recovery.reconcileRuns.call(this.ports);
  }

  private dispatchProposedTasks(
    sessionId: string, tasks: ProposedTask[], userGoal?: string,
    thinkingAssessment?: ComplexityAssessment, options?: DispatchPlanOptions,
  ): Promise<RunBatchState> {
    return scheduling.dispatchProposedTasks.call(this.ports, sessionId, tasks, userGoal, thinkingAssessment, options);
  }

  private endUnstarted(run: ManagedRun, taskId: string, reason: string): void {
    return scheduling.endUnstarted.call(this.ports, run, taskId, reason);
  }

  private scheduleManagedRuns(): void {
    return scheduling.scheduleManagedRuns.call(this.ports);
  }

  private pumpManagedRun(batch: RunBatchState, run: ManagedRun): void {
    return scheduling.pumpManagedRun.call(this.ports, batch, run);
  }

  private currentThreadGoal(thread: ThreadNode): string | undefined {
    return scheduling.currentThreadGoal.call(this.ports, thread);
  }

  private currentThreadPrerequisitesDisabled(thread: ThreadNode): boolean {
    return scheduling.currentThreadPrerequisitesDisabled.call(this.ports, thread);
  }

  private cliReviewAllowed(run: ManagedRun): boolean {
    return scheduling.cliReviewAllowed.call(this.ports, run);
  }

  private getBatchReviewModel(_batch: RunBatchState, run: ManagedRun, meter?:CallEntry): ReviewRunOptions['callModel'] {
    return scheduling.getBatchReviewModel.call(this.ports, _batch, run, meter);
  }

  private finishManagedRun(batch: RunBatchState): Promise<void> {
    return this.track(scheduling.finishManagedRun.call(this.ports, batch));
  }

  private track(work: Promise<void>): Promise<void> {
    const settled = work.then(() => undefined, () => undefined);
    this.inFlight.add(settled);
    void settled.then(() => this.inFlight.delete(settled));
    return work;
  }

  private requeueReviewedTasks(batch: RunBatchState, run: ManagedRun, reasons: readonly import('./run-review.js').RunReviewReason[]): boolean {
    return scheduling.requeueReviewedTasks.call(this.ports, batch, run, reasons);
  }

  private persistManagedRun(batch: RunBatchState, phase: string, summary?: string): void {
    return scheduling.persistManagedRun.call(this.ports, batch, phase, summary);
  }

  stopAll(sessionId: string): Promise<void> {
    return lifecycle.stopAll.call(this.ports, sessionId);
  }

  shutdown(): Promise<void> {
    return lifecycle.shutdown.call(this.ports);
  }

  interveneThread(
    threadId: string,
    req: InterveneThreadRequest
  ): Promise<ThreadNode> {
    return lifecycle.interveneThread.call(this.ports, threadId, req);
  }

  handlePtyInput(threadId: string, data: string): void {
    return lifecycle.handlePtyInput.call(this.ports, threadId, data);
  }

  handlePtyResize(threadId: string, cols: number, rows: number): void {
    return lifecycle.handlePtyResize.call(this.ports, threadId, cols, rows);
  }

  private runThreadLifecycle(
    threadId: string,
    agent: AgentInfo,
    workspacePath: string,
    routeDecision: ModelRouteDecision | undefined,
    managed: { run: ManagedRun; task: ProposedTask; base: string },
  ): Promise<void> {
    return this.track(lifecycle.runThreadLifecycle.call(this.ports, threadId, agent, workspacePath, routeDecision, managed));
  }

  private pruneMapHead<K, V>(map: Map<K, V>, maxSize: number): void {
    while (map.size > maxSize) {
      const firstKey = map.keys().next().value;
      if (firstKey === undefined) break;
      map.delete(firstKey);
    }
  }

  private pruneSetHead<T>(set: Set<T>, maxSize: number): void {
    while (set.size > maxSize) {
      const firstVal = set.values().next().value;
      if (firstVal === undefined) break;
      set.delete(firstVal);
    }
  }

  private pruneRuntimeCaches(): void {
    return lifecycle.pruneRuntimeCaches.call(this.ports);
  }

  cleanupSessionState(sessionId: string): void {
    return lifecycle.cleanupSessionState.call(this.ports, sessionId);
  }

  private emitSupervisorTerminal(sessionId: string, data: string, reset = false): void {
    return lifecycle.emitSupervisorTerminal.call(this.ports, sessionId, data, reset);
  }

  private resetThreadStreamText(threadId: string): void {
    return lifecycle.resetThreadStreamText.call(this.ports, threadId);
  }

  private pushRunStreamDelta(thread: ThreadNode, delta: string): void {
    return lifecycle.pushRunStreamDelta.call(this.ports, thread, delta);
  }

  private executeApiWorker(
    runtime: ThreadRuntimeState,
    agent: AgentInfo,
    thread: ThreadNode,
    routeDecision?: ModelRouteDecision
  ): Promise<number> {
    return workers.executeApiWorker.call(this.ports, runtime, agent, thread, routeDecision);
  }

  private executeCliWorker(
    runtime: ThreadRuntimeState,
    agent: AgentInfo,
    thread: ThreadNode,
    executionDir: string,
    routeDecision?: ModelRouteDecision
  ): Promise<number> {
    return workers.executeCliWorker.call(this.ports, runtime, agent, thread, executionDir, routeDecision);
  }

  private buildWorkerPromptWithRepoMap(
    thread: ThreadNode,
    thinkingLevel: ThinkingLevel = 'medium'
  ): Promise<{
    prompt: string;
    staticPrefix: string;
    dynamicSuffix: string;
    staticPrefixTokens: number;
    prefixHash: string;
    contextPackTokens: number;
  }> {
    return prompts.buildWorkerPromptWithRepoMap.call(this.ports, thread, thinkingLevel);
  }

  buildWorkerPromptParts(
    thread: ThreadNode,
    thinkingLevel: ThinkingLevel = 'medium',
    workerBlueprintBlock = '',
    taskContextBlock = ''
  ): {
    prompt: string;
    staticPrefix: string;
    dynamicSuffix: string;
    staticPrefixTokens: number;
    prefixHash: string;
  } {
    return prompts.buildWorkerPromptParts.call(this.ports, thread, thinkingLevel, workerBlueprintBlock, taskContextBlock);
  }

  private buildWorkerPrompt(
    thread: ThreadNode,
    thinkingLevel: ThinkingLevel = 'medium',
    taskContextBlock = '',
    workerBlueprintBlock = ''
  ): string {
    return prompts.buildWorkerPrompt.call(this.ports, thread, thinkingLevel, taskContextBlock, workerBlueprintBlock);
  }

  private appendThreadLog(threadId: string, chunk: string): void {
    return prompts.appendThreadLog.call(this.ports, threadId, chunk);
  }

  private flushThreadLog(threadId: string): void {
    return prompts.flushThreadLog.call(this.ports, threadId);
  }

  private buildReworkReason(
    exitCode: number,
    logs: string,
    workspacePath?: string
  ): { summary: string; detail: string; savedChars: number } {
    return prompts.buildReworkReason.call(this.ports, exitCode, logs, workspacePath);
  }

  private recomputeSessionCompletion(sessionId: string, completed?: RunBatchState, success?: boolean): void {
    return prompts.recomputeSessionCompletion.call(this.ports, sessionId, completed, success);
  }

  private runFastSupervisorInference(params: {
    sessionId: string;
    workspacePath: string;
    supervisorId: string;
    systemPrompt: string;
    userPrompt: string;
  }): Promise<string | null> {
    return memory.runFastSupervisorInference.call(this.ports, params);
  }

  compactSessionHistory(
    sessionId: string,
    options?: { force?: boolean }
  ): Promise<{
    compacted: boolean;
    totalRelevant: number;
    summarizedCount: number;
    keepRecent: number;
    summaryLength: number;
    rollingSummary: string;
  }> {
    return memory.compactSessionHistory.call(this.ports, sessionId, options);
  }

  private maybeRefreshSessionRollingSummary(sessionId: string): Promise<void> {
    return memory.maybeRefreshSessionRollingSummary.call(this.ports, sessionId);
  }

  private distillProjectMemory(
    sessionId: string,
    workspacePath: string,
    supervisorId: string,
    threads: ThreadNode[]
  ): Promise<void> {
    return memory.distillProjectMemory.call(this.ports, sessionId, workspacePath, supervisorId, threads);
  }

  // ============================================================================
  // 主控技术执行方案生成（真实结合 Skill、记忆、附件 + 可靠超时与结构化兜底）
  // ============================================================================

  private readonly planners = new Map<string, AbortController>();

  private closeCancelledPlanner(messageId?: string): void {
    return planning.closeCancelledPlanner.call(this.ports, messageId);
  }

  private generateExecutionPlanDraft(params: Parameters<Orchestrator['buildPlanDraft']>[0]): Promise<PlanDraftResult | null> {
    return planning.generateExecutionPlanDraft.call(this.ports, params);
  }

  private buildPlanDraft(params: {
    session: { id: string; workspacePath: string };
    supervisorId: string;
    userGoal: string;
    attachments: Attachment[];
    matchedSkill: SkillItem | null;
    prerequisiteSkills: SkillItem[];
    sessionMemory?: string;
    memories: ProjectMemory[];
    availableAgents: AgentInfo[];
    feedbackHistory: string[];
    assessment: ComplexityAssessment;
    supervisorRoute?: ModelRouteDecision;
    workerRoutePreview?: ModelRouteDecision;
    onTerminalChunk?: (text: string) => void;
    onPlanChunk?: (delta: string) => void;
  }, budget: PlanningBudget): Promise<PlanDraftResult> {
    return planning.buildPlanDraft.call(this.ports, params, budget);
  }

  private tryDirectSupervisorReply(params: {
    sessionId: string;
    workspacePath: string;
    supervisorId: string;
    userGoal: string;
    sessionMemory?: string;
    isStatusInquiry?: boolean;
    policy: ModelRoutingPolicy;
    onTerminalChunk?: (text: string) => void;
    onAssistantDelta?: (delta: string) => void;
  }): Promise<string | null> {
    return planning.tryDirectSupervisorReply.call(this.ports, params);
  }

  private tryRunCliPlanner(
    supervisor: AgentInfo,
    prompt: string,
    cwd: string,
    thinkingLevel: ThinkingLevel = 'medium',
    modelOverride?: string,
    sessionId?: string,
    streamHooks?: {
      onTerminalChunk?: (text: string) => void;
      onAssistantDelta?: (delta: string) => void;
      toolFree?: boolean;
      timeoutMs?: number;
      systemPrompt?: string;
      onFailure?: (reason: string) => void;
      onModel?: (id: string) => void;
      signal?: AbortSignal;
    }
  ): Promise<string | null> {
    return planning.tryRunCliPlanner.call(this.ports, supervisor, prompt, cwd, thinkingLevel, modelOverride, sessionId, streamHooks);
  }

  buildSupervisorPlanningPromptParts(
    params: {
      session: { workspacePath: string };
      userGoal: string;
      attachments: Attachment[];
      matchedSkill: SkillItem | null;
      prerequisiteSkills: SkillItem[];
      sessionMemory?: string;
      projectBlueprint?: string;
      repoMap?: string;
      memories: ProjectMemory[];
      feedbackHistory: string[];
      supervisorRoute?: ModelRouteDecision;
      workerRoutePreview?: ModelRouteDecision;
    },
    workers: AgentInfo[]
  ): {
    prompt: string;
    staticPrefix: string;
    dynamicSuffix: string;
    staticPrefixTokens: number;
    prefixHash: string;
  } {
    return planning.buildSupervisorPlanningPromptParts.call(this.ports, params, workers);
  }

  private buildSupervisorPlanningPrompt(
    params: Parameters<Orchestrator['buildSupervisorPlanningPromptParts']>[0],
    workers: AgentInfo[]
  ): string {
    return planning.buildSupervisorPlanningPrompt.call(this.ports, params, workers);
  }

  private buildDeterministicPlanDraft(
    params: {
      session: { workspacePath: string };
      supervisorId: string;
      userGoal: string;
      attachments: Attachment[];
      matchedSkill: SkillItem | null;
      prerequisiteSkills: SkillItem[];
      memories: ProjectMemory[];
      feedbackHistory: string[];
      assessment: ComplexityAssessment;
      supervisorRoute?: ModelRouteDecision;
      workerRoutePreview?: ModelRouteDecision;
    },
    workers: AgentInfo[]
  ): PlanDraftResult {
    return planning.buildDeterministicPlanDraft.call(this.ports, params, workers);
  }

  private selectCandidateWorkers(
    agents: AgentInfo[],
    supervisorId: string
  ): AgentInfo[] {
    return planning.selectCandidateWorkers.call(this.ports, agents, supervisorId);
  }

  private findAgentByIdOrName(idOrName: string, supervisorId: string): AgentInfo | undefined {
    return planning.findAgentByIdOrName.call(this.ports, idOrName, supervisorId);
  }

  private extractFilePathsFromText(text: string): string[] {
    return planning.extractFilePathsFromText.call(this.ports, text);
  }

  // Keep one owner for state and callbacks. Reads are lazy: runtime overrides and
  // test doubles must also apply to calls crossing a module boundary.
  private readonly ports = this.createPorts();

  private createPorts() {
    // The getters below need the class instance, not the returned object.
    // eslint-disable-next-line @typescript-eslint/no-this-alias
    const owner = this;
    return {
      get activeThreads() { return owner.activeThreads; },
      get inFlight() { return owner.inFlight; },
      appendThreadLog: (...args: Parameters<Orchestrator['appendThreadLog']>) => owner.appendThreadLog(...args),
      approvePlan: (...args: Parameters<Orchestrator['approvePlan']>) => owner.approvePlan(...args),
      get blueprintService() { return owner.blueprintService; },
      broadcastAgentsUpdated: (...args: Parameters<Orchestrator['broadcastAgentsUpdated']>) => owner.broadcastAgentsUpdated(...args),
      buildDeterministicPlanDraft: (...args: Parameters<Orchestrator['buildDeterministicPlanDraft']>) => owner.buildDeterministicPlanDraft(...args),
      buildPlanDraft: (...args: Parameters<Orchestrator['buildPlanDraft']>) => owner.buildPlanDraft(...args),
      buildRepoMapContextBlock: (...args: Parameters<Orchestrator['buildRepoMapContextBlock']>) => owner.buildRepoMapContextBlock(...args),
      buildReworkReason: (...args: Parameters<Orchestrator['buildReworkReason']>) => owner.buildReworkReason(...args),
      buildSessionMemoryBlock: (...args: Parameters<Orchestrator['buildSessionMemoryBlock']>) => owner.buildSessionMemoryBlock(...args),
      buildSupervisorPlanningPromptParts: (...args: Parameters<Orchestrator['buildSupervisorPlanningPromptParts']>) => owner.buildSupervisorPlanningPromptParts(...args),
      buildWorkerPromptParts: (...args: Parameters<Orchestrator['buildWorkerPromptParts']>) => owner.buildWorkerPromptParts(...args),
      buildWorkerPromptWithRepoMap: (...args: Parameters<Orchestrator['buildWorkerPromptWithRepoMap']>) => owner.buildWorkerPromptWithRepoMap(...args),
      cliReviewAllowed: (...args: Parameters<Orchestrator['cliReviewAllowed']>) => owner.cliReviewAllowed(...args),
      closeCancelledPlanner: (...args: Parameters<Orchestrator['closeCancelledPlanner']>) => owner.closeCancelledPlanner(...args),
      collectExecutionReceipt: (...args: Parameters<Orchestrator['collectExecutionReceipt']>) => owner.collectExecutionReceipt(...args),
      compactSessionHistory: (...args: Parameters<Orchestrator['compactSessionHistory']>) => owner.compactSessionHistory(...args),
      get contextPackBuilder() { return owner.contextPackBuilder; },
      currentThreadGoal: (...args: Parameters<Orchestrator['currentThreadGoal']>) => owner.currentThreadGoal(...args),
      currentThreadPrerequisitesDisabled: (...args: Parameters<Orchestrator['currentThreadPrerequisitesDisabled']>) => owner.currentThreadPrerequisitesDisabled(...args),
      get deps() { return owner.deps; },
      get directMentionThreadIds() { return owner.directMentionThreadIds; },
      teamContext: (...args: Parameters<Orchestrator['teamContext']>) => owner.teamContext(...args),
      dispatchPreview: (...args: Parameters<Orchestrator['dispatchPreview']>) => owner.dispatchPreview(...args),
      dispatchProposedTasks: (...args: Parameters<Orchestrator['dispatchProposedTasks']>) => owner.dispatchProposedTasks(...args),
      emit: (...args: Parameters<Orchestrator['emit']>) => owner.emit(...args),
      emitSupervisorTerminal: (...args: Parameters<Orchestrator['emitSupervisorTerminal']>) => owner.emitSupervisorTerminal(...args),
      endUnstarted: (...args: Parameters<Orchestrator['endUnstarted']>) => owner.endUnstarted(...args),
      executeApiWorker: (...args: Parameters<Orchestrator['executeApiWorker']>) => owner.executeApiWorker(...args),
      executeCliWorker: (...args: Parameters<Orchestrator['executeCliWorker']>) => owner.executeCliWorker(...args),
      get executionSlots() { return owner.executionSlots; },
      get exhaustedRouteKeys() { return owner.exhaustedRouteKeys; },
      extractFilePathsFromText: (...args: Parameters<Orchestrator['extractFilePathsFromText']>) => owner.extractFilePathsFromText(...args),
      findAgentByIdOrName: (...args: Parameters<Orchestrator['findAgentByIdOrName']>) => owner.findAgentByIdOrName(...args),
      finishManagedRun: (...args: Parameters<Orchestrator['finishManagedRun']>) => owner.finishManagedRun(...args),
      flushThreadLog: (...args: Parameters<Orchestrator['flushThreadLog']>) => owner.flushThreadLog(...args),
      generateExecutionPlanDraft: (...args: Parameters<Orchestrator['generateExecutionPlanDraft']>) => owner.generateExecutionPlanDraft(...args),
      getActiveExhaustedKeys: (...args: Parameters<Orchestrator['getActiveExhaustedKeys']>) => owner.getActiveExhaustedKeys(...args),
      getAgents: (...args: Parameters<Orchestrator['getAgents']>) => owner.getAgents(...args),
      getBatchReviewModel: (...args: Parameters<Orchestrator['getBatchReviewModel']>) => owner.getBatchReviewModel(...args),
      getPlanCard: (...args: Parameters<Orchestrator['getPlanCard']>) => owner.getPlanCard(...args),
      getPlanOrigin: (...args: Parameters<Orchestrator['getPlanOrigin']>) => owner.getPlanOrigin(...args),
      get lastThreadLogPersistAt() { return owner.lastThreadLogPersistAt; },
      listPrerequisiteSkills: (...args: Parameters<Orchestrator['listPrerequisiteSkills']>) => owner.listPrerequisiteSkills(...args),
      matchAndLoadSkill: (...args: Parameters<Orchestrator['matchAndLoadSkill']>) => owner.matchAndLoadSkill(...args),
      maybeRefreshSessionRollingSummary: (...args: Parameters<Orchestrator['maybeRefreshSessionRollingSummary']>) => owner.maybeRefreshSessionRollingSummary(...args),
      offerNextPlanStage: (...args: Parameters<Orchestrator['offerNextPlanStage']>) => owner.offerNextPlanStage(...args),
      orchestrateUserDirective: (...args: Parameters<Orchestrator['orchestrateUserDirective']>) => owner.orchestrateUserDirective(...args),
      parseUserDirective: (...args: Parameters<Orchestrator['parseUserDirective']>) => owner.parseUserDirective(...args),
      persistManagedRun: (...args: Parameters<Orchestrator['persistManagedRun']>) => owner.persistManagedRun(...args),
      get planThinkingMap() { return owner.planThinkingMap; },
      get planners() { return owner.planners; },
      proposeExecutionPlan: (...args: Parameters<Orchestrator['proposeExecutionPlan']>) => owner.proposeExecutionPlan(...args),
      pruneMapHead: owner.pruneMapHead.bind(owner),
      pruneRuntimeCaches: (...args: Parameters<Orchestrator['pruneRuntimeCaches']>) => owner.pruneRuntimeCaches(...args),
      pruneSetHead: owner.pruneSetHead.bind(owner),
      pumpManagedRun: (...args: Parameters<Orchestrator['pumpManagedRun']>) => owner.pumpManagedRun(...args),
      get pumpOffset() { return owner.pumpOffset; },
      set pumpOffset(value) { owner.pumpOffset = value; },
      get pumpQueued() { return owner.pumpQueued; },
      set pumpQueued(value) { owner.pumpQueued = value; },
      pushRunStreamDelta: (...args: Parameters<Orchestrator['pushRunStreamDelta']>) => owner.pushRunStreamDelta(...args),
      recomputeSessionCompletion: (...args: Parameters<Orchestrator['recomputeSessionCompletion']>) => owner.recomputeSessionCompletion(...args),
      recordTelemetryMetric: (...args: Parameters<Orchestrator['recordTelemetryMetric']>) => owner.recordTelemetryMetric(...args),
      recordWorkerDispatchTranscript: (...args: Parameters<Orchestrator['recordWorkerDispatchTranscript']>) => owner.recordWorkerDispatchTranscript(...args),
      recoveryAgents: (...args: Parameters<Orchestrator['recoveryAgents']>) => owner.recoveryAgents(...args),
      recoveryVisible: (...args: Parameters<Orchestrator['recoveryVisible']>) => owner.recoveryVisible(...args),
      get repoIndexer() { return owner.repoIndexer; },
      requeueReviewedTasks: (...args: Parameters<Orchestrator['requeueReviewedTasks']>) => owner.requeueReviewedTasks(...args),
      resetThreadStreamText: (...args: Parameters<Orchestrator['resetThreadStreamText']>) => owner.resetThreadStreamText(...args),
      resolveWorkspacePath: (...args: Parameters<Orchestrator['resolveWorkspacePath']>) => owner.resolveWorkspacePath(...args),
      get runBatches() { return owner.runBatches; },
      runFastSupervisorInference: (...args: Parameters<Orchestrator['runFastSupervisorInference']>) => owner.runFastSupervisorInference(...args),
      runThreadLifecycle: (...args: Parameters<Orchestrator['runThreadLifecycle']>) => owner.runThreadLifecycle(...args),
      scheduleManagedRuns: (...args: Parameters<Orchestrator['scheduleManagedRuns']>) => owner.scheduleManagedRuns(...args),
      selectCandidateWorkers: (...args: Parameters<Orchestrator['selectCandidateWorkers']>) => owner.selectCandidateWorkers(...args),
      get sessionAttachmentsCache() { return owner.sessionAttachmentsCache; },
      get sessionLastGoal() { return owner.sessionLastGoal; },
      get sessionLastThinking() { return owner.sessionLastThinking; },
      get sessionPrerequisitesDisabled() { return owner.sessionPrerequisitesDisabled; },
      settleRecoveredRun: (...args: Parameters<Orchestrator['settleRecoveredRun']>) => owner.settleRecoveredRun(...args),
      get shuttingDown() { return owner.shuttingDown; },
      set shuttingDown(value) { owner.shuttingDown = value; },
      get summarizingSessions() { return owner.summarizingSessions; },
      get threadRouteMap() { return owner.threadRouteMap; },
      get threadRunIdMap() { return owner.threadRunIdMap; },
      get threadSavedDiagChars() { return owner.threadSavedDiagChars; },
      get threadThinkingMap() { return owner.threadThinkingMap; },
      get threadUsageMap() { return owner.threadUsageMap; },
      tryDirectSupervisorReply: (...args: Parameters<Orchestrator['tryDirectSupervisorReply']>) => owner.tryDirectSupervisorReply(...args),
      tryRunCliPlanner: (...args: Parameters<Orchestrator['tryRunCliPlanner']>) => owner.tryRunCliPlanner(...args),
    };
  }
}

export type OrchestrationPorts = ReturnType<Orchestrator['createPorts']>;
