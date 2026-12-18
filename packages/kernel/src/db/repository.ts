import type { DatabaseSync } from 'node:sqlite';
import {
  type Attachment,
  type ChatMessage,
  type CreateCustomAgentRequest,
  type CreateSessionRequest,
  type CustomAgentConfig,
  type DispatchTranscriptItem,
  type ModelRoutingPolicy,
  type Office3DDiyConfig,
  type Office3DDiyItem,
  type PlanPayload,
  type PlanStatus,
  type ProjectMemory,
  type ProjectMemoryCategory,
  type ProviderConfig,
  type RecoveryRequest,
  type SessionDetail,
  type TimelineSnapshot,
  isTimelineNoise,
  type SessionSummary,
  type ThreadNode,
  type UpdateModelRoutingPolicyRequest,
  type UpdateSessionRequest,
  type UpsertMemoryRequest,
  type UpsertProviderRequest,
} from '@agent-office/shared';
import { type RepoFileRecord, type RepoSymbolRecord, type RepoEdgeRecord, type RepoIndexStats, type ProjectBlueprintRecord, type ContextPackRecord, type TaskTokenTelemetryRecord, type TokenEfficiencySummary, type DbRow, asString, type ManagedRunSnapshot, type TimelineCursor } from './repository-records.js';

import * as timeline from './queries-timeline.js';
import * as runs from './queries-runs.js';
import * as memory from './queries-memory.js';
import * as settings from './queries-settings.js';
import * as transcripts from './queries-transcripts.js';
import * as office from './queries-office.js';
import * as indexing from './queries-indexing.js';
import * as telemetry from './queries-telemetry.js';
import { ConsentStore } from './consent-store.js';

export { type RepoFileRecord, type RepoSymbolRecord, type RepoEdgeRecord, type RepoIndexStats, type ProjectBlueprintModuleInfo, type ProjectBlueprintRecord, type ContextPackRecord, type TokenTelemetryPhase, type TaskTokenTelemetryRecord, type TokenEfficiencyPhaseBreakdown, type TokenEfficiencySummary, maskApiKey, type ManagedRunSnapshot, type TimelineCursor } from './repository-records.js';

export class KernelRepository {
  constructor(private readonly db: DatabaseSync) {
    db.function('af_timeline_noise', { deterministic: true }, text => Number(isTimelineNoise(asString(text))));
  }

  private inRunTransaction = false;
  private consentStore?: ConsentStore;

  /** 用户同意记录（其他工具的配置来源、工作区命令）。 */
  get consents(): ConsentStore {
    return (this.consentStore ??= new ConsentStore(this.db));
  }

  /** 先锁定写入，再检查快照版本。旧版 Node 的 DatabaseSync 尚无 isTransaction。 */
  atomicRun<T>(fn: () => T): T {
    const outer = this.inRunTransaction;
    const nested = outer || this.db.isTransaction;
    this.db.exec(nested ? 'SAVEPOINT managed_run' : 'BEGIN IMMEDIATE');
    this.inRunTransaction = true;
    try {
      const result = fn();
      this.db.exec(nested ? 'RELEASE managed_run' : 'COMMIT');
      return result;
    } catch (error) {
      if (this.db.isTransaction !== false) {
        this.db.exec(nested ? 'ROLLBACK TO managed_run; RELEASE managed_run' : 'ROLLBACK');
      }
      throw error;
    } finally {
      this.inRunTransaction = outer;
    }
  }

  private mapSessionRow(row: DbRow): SessionSummary {
    return timeline.mapSessionRow.call(this.ports, row);
  }

  listSessions(): SessionSummary[] {
    return timeline.listSessions.call(this.ports);
  }

  getSessionById(sessionId: string): SessionSummary | null {
    return timeline.getSessionById.call(this.ports, sessionId);
  }

  createSession(input: CreateSessionRequest, defaultWorkspacePath: string, defaultSupervisorId: string): SessionSummary {
    return timeline.createSession.call(this.ports, input, defaultWorkspacePath, defaultSupervisorId);
  }

  updateSession(
    sessionId: string,
    patch: UpdateSessionRequest & {
      planStatus?: PlanStatus;
      progress?: number;
      rollingSummary?: string;
      summarizedCount?: number;
    }
  ): SessionSummary | null {
    return timeline.updateSession.call(this.ports, sessionId, patch);
  }

  deleteSession(sessionId: string): boolean {
    return timeline.deleteSession.call(this.ports, sessionId);
  }

  ensureDefaultSession(defaultWorkspacePath: string, defaultSupervisorId: string): SessionSummary {
    return timeline.ensureDefaultSession.call(this.ports, defaultWorkspacePath, defaultSupervisorId);
  }

  timeline(sessionId: string, cursor: TimelineCursor = {}): TimelineSnapshot | null {
    return timeline.timeline.call(this.ports, sessionId, cursor);
  }

  originalInstruction(sessionId: string, runId: string): string | null {
    return timeline.originalInstruction.call(this.ports, sessionId, runId);
  }

  getSessionDetail(sessionId: string, cursor?: TimelineCursor): SessionDetail | null {
    return timeline.getSessionDetail.call(this.ports, sessionId, cursor);
  }

  private mapMessageRow(row: DbRow): ChatMessage {
    return timeline.mapMessageRow.call(this.ports, row);
  }

  listMessagesBySession(sessionId: string): ChatMessage[] {
    return timeline.listMessagesBySession.call(this.ports, sessionId);
  }

  getMessageById(messageId: string): ChatMessage | null {
    return timeline.getMessageById.call(this.ports, messageId);
  }

  addMessage(input: Omit<ChatMessage, 'id' | 'timestamp'> & { id?: string; timestamp?: number }): ChatMessage {
    return timeline.addMessage.call(this.ports, input);
  }

  updateMessage(
    messageId: string,
    patch: Partial<Pick<ChatMessage, 'type' | 'content' | 'skillUsed' | 'planPayload' | 'linkedThreadId'>>
  ): ChatMessage | null {
    return timeline.updateMessage.call(this.ports, messageId, patch);
  }

  deleteMessage(messageId: string): boolean {
    return timeline.deleteMessage.call(this.ports, messageId);
  }

  findMessageByPlanId(sessionId: string, planId: string): ChatMessage | null {
    return timeline.findMessageByPlanId.call(this.ports, sessionId, planId);
  }

  searchHistoryMessages(params: {
    sessionId?: string;
    workspacePath?: string;
    query: string;
    startTs?: number;
    endTs?: number;
    includeCrossSession?: boolean;
    limit?: number;
  }): Array<ChatMessage & { sessionTitle?: string; score: number }> {
    return timeline.searchHistoryMessages.call(this.ports, params);
  }

  getMessageWithContext(
    messageId: string,
    neighborRadius = 2
  ): { target: ChatMessage; sessionTitle?: string; context: ChatMessage[] } | null {
    return timeline.getMessageWithContext.call(this.ports, messageId, neighborRadius);
  }

  persistPlanMessage(input: {
    sessionId: string; supervisorId: string; supervisorName: string; plan: PlanPayload;
    existingMessageId?: string; approvalMessageId?: string; lockedAgentIds?: Record<string, string>;
  }): ChatMessage | null {
    return timeline.persistPlanMessage.call(this.ports, input);
  }

  getManagedRun(runId: string): ManagedRunSnapshot | null {
    return runs.getManagedRun.call(this.ports, runId);
  }

  listManagedRuns(sessionId?: string): ManagedRunSnapshot[] {
    return runs.listManagedRuns.call(this.ports, sessionId);
  }

  saveManagedRun(runId: string, state: ManagedRunSnapshot): void {
    return runs.saveManagedRun.call(this.ports, runId, state);
  }

  private inspectRecoveryClaim(sessionId: string, runId: string, request: RecoveryRequest) {
    const run = this.getManagedRun(runId);
    if (!run || run.sessionId !== sessionId || (run.runId && run.runId !== runId) || !this.getSessionById(sessionId)) {
      throw new Error('运行不存在或与会话不匹配');
    }
    const { action, revision, expectedSha, idempotencyKey, taskId, agentId } = request;
    if (typeof idempotencyKey !== 'string' || !idempotencyKey.trim()) throw new Error('确认操作缺少幂等键');
    if (!['prepare', 'resume', 'publish', 'end', 'reassign', 'dismiss'].includes(action)) throw new Error('未知恢复操作');
    // 明确列出协议字段，避免顺序不同误判重复请求，或记录客户端额外传入的文本。
    const key = `recovery_claim:${JSON.stringify([runId, idempotencyKey])}`;
    const payload = JSON.stringify({ sessionId, action, revision, expectedSha, taskId, agentId });
    const existing = this.db.prepare('SELECT value_json FROM app_settings WHERE key = ?').get(key);
    if (existing && existing.value_json !== payload) throw new Error('幂等键已用于不同的确认请求');
    return { run, key, payload, duplicate: !!existing };
  }

  isRecoveryDuplicate(sessionId: string, runId: string, request: RecoveryRequest): boolean {
    return runs.isRecoveryDuplicate.call(this.ports, sessionId, runId, request);
  }

  claimRecovery(sessionId: string, runId: string, request: RecoveryRequest): 'claimed' | 'duplicate' {
    return runs.claimRecovery.call(this.ports, sessionId, runId, request);
  }

  recoverManagedRuns(): void {
    return runs.recoverManagedRuns.call(this.ports);
  }

  private mapThreadRow(row: DbRow): ThreadNode {
    return runs.mapThreadRow.call(this.ports, row);
  }

  listThreadsBySession(sessionId: string): ThreadNode[] {
    return runs.listThreadsBySession.call(this.ports, sessionId);
  }

  getThreadById(threadId: string): ThreadNode | null {
    return runs.getThreadById.call(this.ports, threadId);
  }

  createThread(
    input: Omit<ThreadNode, 'id' | 'createdAt' | 'updatedAt'> & { id?: string }
  ): ThreadNode {
    return runs.createThread.call(this.ports, input);
  }

  updateThread(
    threadId: string,
    patch: Partial<
      Pick<
        ThreadNode,
        | 'agentId'
        | 'agentName'
        | 'status'
        | 'progress'
        | 'executionSpec'
        | 'targetFiles'
        | 'latestLine'
        | 'logSnapshot'
        | 'receipt'
        | 'attempt'
        | 'reworkReason'
        | 'worktreePath'
      >
    >
  ): ThreadNode | null {
    return runs.updateThread.call(this.ports, threadId, patch);
  }

  private mapAttachmentRow(row: DbRow): Attachment {
    return memory.mapAttachmentRow.call(this.ports, row);
  }

  saveAttachment(attachment: Attachment): Attachment {
    return memory.saveAttachment.call(this.ports, attachment);
  }

  getAttachmentsByIds(ids: string[]): Attachment[] {
    return memory.getAttachmentsByIds.call(this.ports, ids);
  }

  private mapMemoryRow(row: DbRow): ProjectMemory {
    return memory.mapMemoryRow.call(this.ports, row);
  }

  getMemoryById(memoryId: string): ProjectMemory | null {
    return memory.getMemoryById.call(this.ports, memoryId);
  }

  listMemoriesByWorkspace(workspacePath: string): ProjectMemory[] {
    return memory.listMemoriesByWorkspace.call(this.ports, workspacePath);
  }

  listAllMemories(): ProjectMemory[] {
    return memory.listAllMemories.call(this.ports);
  }

  addMemory(
    workspacePath: string,
    ruleSummary: string,
    options?: { category?: ProjectMemoryCategory; pinned?: boolean }
  ): ProjectMemory {
    return memory.addMemory.call(this.ports, workspacePath, ruleSummary, options);
  }

  upsertMemory(req: UpsertMemoryRequest): ProjectMemory {
    return memory.upsertMemory.call(this.ports, req);
  }

  deleteMemory(memoryId: string): boolean {
    return memory.deleteMemory.call(this.ports, memoryId);
  }

  private mapProviderRow(row: DbRow, maskKey: boolean): ProviderConfig {
    return settings.mapProviderRow.call(this.ports, row, maskKey);
  }

  listProviders(maskKey = true): ProviderConfig[] {
    return settings.listProviders.call(this.ports, maskKey);
  }

  getProviderRawById(providerId: string): ProviderConfig | null {
    return settings.getProviderRawById.call(this.ports, providerId);
  }

  upsertProvider(input: UpsertProviderRequest & { isVerified?: boolean }): ProviderConfig {
    return settings.upsertProvider.call(this.ports, input);
  }

  deleteProvider(providerId: string): boolean {
    return settings.deleteProvider.call(this.ports, providerId);
  }

  private mapCustomAgentRow(row: DbRow): CustomAgentConfig {
    return settings.mapCustomAgentRow.call(this.ports, row);
  }

  listCustomAgents(): CustomAgentConfig[] {
    return settings.listCustomAgents.call(this.ports);
  }

  getCustomAgentById(agentId: string): CustomAgentConfig | null {
    return settings.getCustomAgentById.call(this.ports, agentId);
  }

  upsertCustomAgent(input: CreateCustomAgentRequest): CustomAgentConfig {
    return settings.upsertCustomAgent.call(this.ports, input);
  }

  deleteCustomAgent(agentId: string): boolean {
    return settings.deleteCustomAgent.call(this.ports, agentId);
  }

  getModelRoutingPolicy(): ModelRoutingPolicy {
    return settings.getModelRoutingPolicy.call(this.ports);
  }

  saveModelRoutingPolicy(patch: UpdateModelRoutingPolicyRequest): ModelRoutingPolicy {
    return settings.saveModelRoutingPolicy.call(this.ports, patch);
  }

  getCliModelOverrides(): Record<string, string> {
    return settings.getCliModelOverrides.call(this.ports);
  }

  setCliModelOverride(agentId: string, modelId: string | null): Record<string, string> {
    return settings.setCliModelOverride.call(this.ports, agentId, modelId);
  }

  private mapDispatchTranscriptRow(row: DbRow): DispatchTranscriptItem {
    return transcripts.mapDispatchTranscriptRow.call(this.ports, row);
  }

  private resolveSupervisorDisplayName(supervisorId: string): string {
    return transcripts.resolveSupervisorDisplayName.call(this.ports, supervisorId);
  }

  addDispatchTranscript(item: DispatchTranscriptItem): DispatchTranscriptItem {
    return transcripts.addDispatchTranscript.call(this.ports, item);
  }

  listDispatchTranscripts(limit = 30, sessionId?: string): DispatchTranscriptItem[] {
    return transcripts.listDispatchTranscripts.call(this.ports, limit, sessionId);
  }

  clearDispatchTranscripts(sessionId?: string): number {
    return transcripts.clearDispatchTranscripts.call(this.ports, sessionId);
  }

  private sanitizeOffice3DDiyItems(raw: unknown): Office3DDiyItem[] {
    return office.sanitizeOffice3DDiyItems.call(this.ports, raw);
  }

  getOffice3DDiyConfig(): Office3DDiyConfig {
    return office.getOffice3DDiyConfig.call(this.ports);
  }

  saveOffice3DDiyConfig(input: Partial<Office3DDiyConfig>): Office3DDiyConfig {
    return office.saveOffice3DDiyConfig.call(this.ports, input);
  }

  getSchemaVersion(): number {
    return indexing.getSchemaVersion.call(this.ports);
  }

  private mapRepoFileRow(row: DbRow): RepoFileRecord {
    return indexing.mapRepoFileRow.call(this.ports, row);
  }

  private mapRepoSymbolRow(row: DbRow): RepoSymbolRecord {
    return indexing.mapRepoSymbolRow.call(this.ports, row);
  }

  private mapRepoEdgeRow(row: DbRow): RepoEdgeRecord {
    return indexing.mapRepoEdgeRow.call(this.ports, row);
  }

  listRepoFiles(workspacePath: string): RepoFileRecord[] {
    return indexing.listRepoFiles.call(this.ports, workspacePath);
  }

  replaceRepoFileIndex(
    file: RepoFileRecord,
    symbols: RepoSymbolRecord[],
    edges: RepoEdgeRecord[]
  ): void {
    return indexing.replaceRepoFileIndex.call(this.ports, file, symbols, edges);
  }

  touchRepoFileMtime(
    workspacePath: string,
    relPath: string,
    mtimeMs: number,
    indexedAt: number
  ): void {
    return indexing.touchRepoFileMtime.call(this.ports, workspacePath, relPath, mtimeMs, indexedAt);
  }

  deleteStaleRepoFiles(workspacePath: string, keepRelPaths: Set<string>): number {
    return indexing.deleteStaleRepoFiles.call(this.ports, workspacePath, keepRelPaths);
  }

  listRepoEdgesByWorkspace(workspacePath: string): RepoEdgeRecord[] {
    return indexing.listRepoEdgesByWorkspace.call(this.ports, workspacePath);
  }

  updateRepoEdgesResolvedPaths(
    workspacePath: string,
    updates: Array<{ id: string; resolvedRelPath: string | null }>
  ): void {
    return indexing.updateRepoEdgesResolvedPaths.call(this.ports, workspacePath, updates);
  }

  getRepoFileInDegrees(workspacePath: string): Map<string, number> {
    return indexing.getRepoFileInDegrees.call(this.ports, workspacePath);
  }

  listRepoSymbolsByFiles(workspacePath: string, relPaths: string[]): RepoSymbolRecord[] {
    return indexing.listRepoSymbolsByFiles.call(this.ports, workspacePath, relPaths);
  }

  searchRepoSymbols(
    workspacePath: string,
    opts: { query: string; kind?: string; filePrefix?: string; limit?: number }
  ): RepoSymbolRecord[] {
    return indexing.searchRepoSymbols.call(this.ports, workspacePath, opts);
  }

  findRepoSymbolInFile(
    workspacePath: string,
    relPath: string,
    symbolName: string
  ): RepoSymbolRecord | null {
    return indexing.findRepoSymbolInFile.call(this.ports, workspacePath, relPath, symbolName);
  }

  findRepoEdgesForReferences(
    workspacePath: string,
    targetFiles: string[],
    symbolName: string
  ): RepoEdgeRecord[] {
    return indexing.findRepoEdgesForReferences.call(this.ports, workspacePath, targetFiles, symbolName);
  }

  getRepoIndexStats(workspacePath: string): RepoIndexStats {
    return indexing.getRepoIndexStats.call(this.ports, workspacePath);
  }

  private queryRepoEdgesByColumn(
    workspacePath: string,
    column: 'source_rel_path' | 'resolved_rel_path',
    relPaths: string[]
  ): RepoEdgeRecord[] {
    return indexing.queryRepoEdgesByColumn.call(this.ports, workspacePath, column, relPaths);
  }

  listRepoEdgesFromFiles(workspacePath: string, sourceRelPaths: string[]): RepoEdgeRecord[] {
    return indexing.listRepoEdgesFromFiles.call(this.ports, workspacePath, sourceRelPaths);
  }

  listRepoEdgesToFiles(workspacePath: string, targetRelPaths: string[]): RepoEdgeRecord[] {
    return indexing.listRepoEdgesToFiles.call(this.ports, workspacePath, targetRelPaths);
  }

  private mapProjectBlueprintRow(row: DbRow): ProjectBlueprintRecord {
    return telemetry.mapProjectBlueprintRow.call(this.ports, row);
  }

  getProjectBlueprint(workspacePath: string): ProjectBlueprintRecord | null {
    return telemetry.getProjectBlueprint.call(this.ports, workspacePath);
  }

  upsertProjectBlueprint(record: ProjectBlueprintRecord): ProjectBlueprintRecord {
    return telemetry.upsertProjectBlueprint.call(this.ports, record);
  }

  private mapContextPackRow(row: DbRow): ContextPackRecord {
    return telemetry.mapContextPackRow.call(this.ports, row);
  }

  saveContextPack(pack: ContextPackRecord): ContextPackRecord {
    return telemetry.saveContextPack.call(this.ports, pack);
  }

  getLatestContextPackForThread(threadId: string): ContextPackRecord | null {
    return telemetry.getLatestContextPackForThread.call(this.ports, threadId);
  }

  listContextPacksBySession(sessionId: string, limit = 20): ContextPackRecord[] {
    return telemetry.listContextPacksBySession.call(this.ports, sessionId, limit);
  }

  private mapTokenTelemetryRow(row: DbRow): TaskTokenTelemetryRecord {
    return telemetry.mapTokenTelemetryRow.call(this.ports, row);
  }

  recordTaskTokenTelemetry(item: TaskTokenTelemetryRecord): void {
    return telemetry.recordTaskTokenTelemetry.call(this.ports, item);
  }

  getTokenEfficiencySummary(sessionId?: string): TokenEfficiencySummary {
    return telemetry.getTokenEfficiencySummary.call(this.ports, sessionId);
  }

  // Keep one owner for state and callbacks. Reads are lazy: runtime overrides and
  // test doubles must also apply to calls crossing a module boundary.
  private readonly ports = this.createPorts();

  private createPorts() {
    // The getters below need the class instance, not the returned object.
    // eslint-disable-next-line @typescript-eslint/no-this-alias
    const owner = this;
    return {
      addMemory: (...args: Parameters<KernelRepository['addMemory']>) => owner.addMemory(...args),
      addMessage: (...args: Parameters<KernelRepository['addMessage']>) => owner.addMessage(...args),
      atomicRun: owner.atomicRun.bind(owner),
      createSession: (...args: Parameters<KernelRepository['createSession']>) => owner.createSession(...args),
      get db() { return owner.db; },
      getCliModelOverrides: (...args: Parameters<KernelRepository['getCliModelOverrides']>) => owner.getCliModelOverrides(...args),
      getCustomAgentById: (...args: Parameters<KernelRepository['getCustomAgentById']>) => owner.getCustomAgentById(...args),
      getManagedRun: (...args: Parameters<KernelRepository['getManagedRun']>) => owner.getManagedRun(...args),
      getMemoryById: (...args: Parameters<KernelRepository['getMemoryById']>) => owner.getMemoryById(...args),
      getMessageById: (...args: Parameters<KernelRepository['getMessageById']>) => owner.getMessageById(...args),
      getModelRoutingPolicy: (...args: Parameters<KernelRepository['getModelRoutingPolicy']>) => owner.getModelRoutingPolicy(...args),
      getOffice3DDiyConfig: (...args: Parameters<KernelRepository['getOffice3DDiyConfig']>) => owner.getOffice3DDiyConfig(...args),
      getProviderRawById: (...args: Parameters<KernelRepository['getProviderRawById']>) => owner.getProviderRawById(...args),
      getRepoFileInDegrees: (...args: Parameters<KernelRepository['getRepoFileInDegrees']>) => owner.getRepoFileInDegrees(...args),
      getSessionById: (...args: Parameters<KernelRepository['getSessionById']>) => owner.getSessionById(...args),
      getThreadById: (...args: Parameters<KernelRepository['getThreadById']>) => owner.getThreadById(...args),
      inspectRecoveryClaim: (...args: Parameters<KernelRepository['inspectRecoveryClaim']>) => owner.inspectRecoveryClaim(...args),
      listManagedRuns: (...args: Parameters<KernelRepository['listManagedRuns']>) => owner.listManagedRuns(...args),
      listMemoriesByWorkspace: (...args: Parameters<KernelRepository['listMemoriesByWorkspace']>) => owner.listMemoriesByWorkspace(...args),
      listMessagesBySession: (...args: Parameters<KernelRepository['listMessagesBySession']>) => owner.listMessagesBySession(...args),
      listSessions: (...args: Parameters<KernelRepository['listSessions']>) => owner.listSessions(...args),
      listThreadsBySession: (...args: Parameters<KernelRepository['listThreadsBySession']>) => owner.listThreadsBySession(...args),
      mapAttachmentRow: (...args: Parameters<KernelRepository['mapAttachmentRow']>) => owner.mapAttachmentRow(...args),
      mapContextPackRow: (...args: Parameters<KernelRepository['mapContextPackRow']>) => owner.mapContextPackRow(...args),
      mapCustomAgentRow: (...args: Parameters<KernelRepository['mapCustomAgentRow']>) => owner.mapCustomAgentRow(...args),
      mapDispatchTranscriptRow: (...args: Parameters<KernelRepository['mapDispatchTranscriptRow']>) => owner.mapDispatchTranscriptRow(...args),
      mapMemoryRow: (...args: Parameters<KernelRepository['mapMemoryRow']>) => owner.mapMemoryRow(...args),
      mapMessageRow: (...args: Parameters<KernelRepository['mapMessageRow']>) => owner.mapMessageRow(...args),
      mapProjectBlueprintRow: (...args: Parameters<KernelRepository['mapProjectBlueprintRow']>) => owner.mapProjectBlueprintRow(...args),
      mapProviderRow: (...args: Parameters<KernelRepository['mapProviderRow']>) => owner.mapProviderRow(...args),
      mapRepoEdgeRow: (...args: Parameters<KernelRepository['mapRepoEdgeRow']>) => owner.mapRepoEdgeRow(...args),
      mapRepoFileRow: (...args: Parameters<KernelRepository['mapRepoFileRow']>) => owner.mapRepoFileRow(...args),
      mapRepoSymbolRow: (...args: Parameters<KernelRepository['mapRepoSymbolRow']>) => owner.mapRepoSymbolRow(...args),
      mapSessionRow: (...args: Parameters<KernelRepository['mapSessionRow']>) => owner.mapSessionRow(...args),
      mapThreadRow: (...args: Parameters<KernelRepository['mapThreadRow']>) => owner.mapThreadRow(...args),
      mapTokenTelemetryRow: (...args: Parameters<KernelRepository['mapTokenTelemetryRow']>) => owner.mapTokenTelemetryRow(...args),
      queryRepoEdgesByColumn: (...args: Parameters<KernelRepository['queryRepoEdgesByColumn']>) => owner.queryRepoEdgesByColumn(...args),
      resolveSupervisorDisplayName: (...args: Parameters<KernelRepository['resolveSupervisorDisplayName']>) => owner.resolveSupervisorDisplayName(...args),
      sanitizeOffice3DDiyItems: (...args: Parameters<KernelRepository['sanitizeOffice3DDiyItems']>) => owner.sanitizeOffice3DDiyItems(...args),
      saveManagedRun: (...args: Parameters<KernelRepository['saveManagedRun']>) => owner.saveManagedRun(...args),
      timeline: (...args: Parameters<KernelRepository['timeline']>) => owner.timeline(...args),
      updateMessage: (...args: Parameters<KernelRepository['updateMessage']>) => owner.updateMessage(...args),
      updateSession: (...args: Parameters<KernelRepository['updateSession']>) => owner.updateSession(...args),
      updateThread: (...args: Parameters<KernelRepository['updateThread']>) => owner.updateThread(...args),
      upsertMemory: (...args: Parameters<KernelRepository['upsertMemory']>) => owner.upsertMemory(...args),
    };
  }
}

export type RepositoryPorts = ReturnType<KernelRepository['createPorts']>;
