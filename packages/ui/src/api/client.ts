import { kernelFetch } from './session';
import { kernelHttpError, kernelTransportError } from './errors';
import type { LeftoversApi, RecognizeApi, LocalFolderApi } from '../localFolder/api.ts';
import type {
  AgentInfo, PluginCatalog, PluginChange,
  ComposerDraft, Workbench, WorkbenchAction, TeamCatalog, TeamPreview,
  WorktreeLeftovers,
  WorktreeLeftoverInspectResponse,
  WorktreeLeftoverRemoveResponse,
  WorktreeLeftoverStrikeOutResponse,
  ApiErrorResponse,
  ConflictContentResponse,
  DeleteSessionResponse,
  DeliveryReceipt,
  ProjectInsights,
  BootstrapPayload,
  CliStoreItem,
  CreateCustomAgentRequest,
  CreateSessionRequest,
  CustomAgentConfig,
  DispatchTranscriptItem,
  FileDiffEntry,
  ImportLocalRelayRequest,
  ImportSkillRequest,
  InterveneThreadRequest,
  InterveneThreadResponse,
  LocalFolderInspection,
  LocalRelaySnapshot,
  ModelRoutingPolicy,
  Office3DDiyConfig,
  PlanApproveRequest,
  PlanCancelRequest,
  PlanCardShown,
  PlanReviseRequest,
  ProjectMemory,
  ProviderConfig,
  RecoveryPreview,
  RecoveryRequest,
  RoutingPoolSummary,
  RoutingSimulationReport,
  ScanAgentsResponse,
  SendMessageRequest,
  SessionDetail,
  TimelineSnapshot,
  SessionSummary,
  SetCliModelOverrideRequest,
  SimulateRoutingRequest,
  SkillItem,
  TestProviderRequest,
  TestProviderResult,
  UpdateModelRoutingPolicyRequest,
  UpdateSessionRequest,
  UndoWriteBackRequest,
  UploadAttachmentResponse,
  UpsertMemoryRequest,
  UpsertProviderRequest,
  UpsertSkillRequest,
  WriteBack,
  ScheduleCreateRequest,
  ScheduleListResponse,
  ScheduleResponse,
  ScheduleRunResponse,
  ScheduleRunsPage,
  ScheduleUpdateRequest,
} from '@agent-office/shared';
import type {
  DecideWorkspaceCommandsRequest,
  ExternalSourceId,
  ExternalSourceInfo,
  WorkspaceCommandRequest,
} from '@agent-office/shared';
import type { WorktreeFileNode } from '../utils/codeWorktree';

export interface TokenEfficiencySummaryDto {
  sessionId?: string;
  totalCalls: number;
  totalTokens: number;
  promptTokens: number;
  completionTokens: number;
  cachedPromptTokens: number;
  staticPrefixTokens: number;
  cacheablePrefixRatio: number;
  prefixRepeatHits: number;
  planningTokens: number;
  workerTokens: number;
  reworkWasteTokens: number;
  reworkWasteRatio: number;
  avgContextPackTokens: number;
  totalSavedDiagChars: number;
  byPhase: Array<{
    phase: 'planning' | 'worker' | 'rework';
    calls: number;
    promptTokens: number;
    completionTokens: number;
    totalTokens: number;
  }>;
}

/** 统一 REST 请求封装：处理 JSON 解析与服务端错误抛出 */
async function requestJson<T>(url: string, init?: RequestInit, anyKernel = false): Promise<T> {
  const headers = new Headers(init?.headers);
  if (!(init?.body instanceof FormData) && !headers.has('Content-Type')) {
    headers.set('Content-Type', 'application/json');
  }

  let res: Response;
  try {
    res = await kernelFetch(url, {
      ...init,
      headers,
    }, anyKernel);
  } catch (err) {
    // Offline kernel, timeout, cancellation: a KernelError whose message is already Chinese (api/errors.ts).
    throw kernelTransportError(err);
  }

  if (!res.ok) {
    let text: string;
    try {
      text = await res.text();
    } catch (err) {
      throw kernelTransportError(err);
    }
    let body: Partial<ApiErrorResponse> | undefined;
    try {
      body = text ? (JSON.parse(text) as Partial<ApiErrorResponse>) : undefined;
    } catch {
      body = undefined;
    }
    throw kernelHttpError(res.status, body, text);
  }

  if (res.status === 204) {
    return undefined as T;
  }

  return (await res.json()) as T;
}

function isSessionDetail(value: unknown): value is SessionDetail {
  return (
    Boolean(value) &&
    typeof value === 'object' &&
    'session' in (value as Record<string, unknown>) &&
    'messages' in (value as Record<string, unknown>) &&
    Array.isArray((value as SessionDetail).messages)
  );
}

function unwrapSessionDetail(payload: unknown): SessionDetail | null {
  if (isSessionDetail(payload)) return payload;
  if (
    payload &&
    typeof payload === 'object' &&
    'session' in (payload as Record<string, unknown>)
  ) {
    const inner = (payload as { session?: unknown }).session;
    if (isSessionDetail(inner)) return inner;
  }
  return null;
}

/**
 * AgentOffice 后端 REST API 客户端
 * 严格对齐后端端点契约
 */
export const apiClient = {
  enabledSkills(id:string) {
    return requestJson<{skills:SkillItem[]}>('/api/sessions/'+encodeURIComponent(id)+'/enabled-skills');
  },
  plugins(id:string) {
    return requestJson<PluginCatalog>('/api/sessions/'+encodeURIComponent(id)+'/plugins');
  },
  changePlugin(id:string,change:PluginChange) {
    return requestJson<PluginCatalog>('/api/sessions/'+encodeURIComponent(id)+'/plugins',{method:'PATCH',body:JSON.stringify(change)});
  },
  teamCatalog(sessionId:string,planId:string) {
    return requestJson<TeamCatalog>('/api/sessions/'+encodeURIComponent(sessionId)+'/plan/'+encodeURIComponent(planId)+'/teams');
  },
  teamPreview(sessionId:string,planId:string,value:unknown) {
    return requestJson<TeamPreview>('/api/sessions/'+encodeURIComponent(sessionId)+'/plan/'+encodeURIComponent(planId)+'/teams',
      {method:'POST',body:JSON.stringify(value)});
  },
  /** Folders that are not Git repositories (LOCAL_PROJECT_ROUTES in packages/shared/src/local-projects.ts). */
  localProjects: {
    inspect: path => requestJson('/api/local-projects/inspect', { method: 'POST', body: JSON.stringify({ path }) }),
    list: () => requestJson('/api/local-projects'),
    create: request => requestJson('/api/local-projects', { method: 'POST', body: JSON.stringify(request) }),
    detail: id => requestJson('/api/local-projects/' + encodeURIComponent(id)),
    update: (id, request) => requestJson('/api/local-projects/' + encodeURIComponent(id), { method: 'PATCH', body: JSON.stringify(request) }),
    remove: (id, seen) => requestJson('/api/local-projects/' + encodeURIComponent(id) + (seen ? '?seen=' + encodeURIComponent(seen) : ''), { method: 'DELETE' }),
    answer: (id, request) => requestJson('/api/local-projects/' + encodeURIComponent(id) + '/answer', { method: 'POST', body: JSON.stringify(request) }),
    cancel: id => requestJson('/api/local-projects/' + encodeURIComponent(id) + '/cancel', { method: 'POST' }),
    refresh: id => requestJson('/api/local-projects/' + encodeURIComponent(id) + '/refresh', { method: 'POST' }),
  } satisfies LocalFolderApi as LocalFolderApi,
  recognizeFolder: {
    detail: id => requestJson('/api/local-projects/' + encodeURIComponent(id)),
    recognize: (id, request) => requestJson('/api/local-projects/' + encodeURIComponent(id) + '/recognize', { method: 'POST', body: JSON.stringify(request) }),
  } satisfies RecognizeApi as RecognizeApi,
  leftovers: {
    list: () => requestJson('/api/local-projects/leftovers'),
    remove: (name, seen) => requestJson('/api/local-projects/leftovers/' + encodeURIComponent(name) + (seen ? '?seen=' + encodeURIComponent(seen) : ''), { method: 'DELETE' }),
    cancel: id => requestJson('/api/local-projects/' + encodeURIComponent(id) + '/cancel', { method: 'POST' }),
  } satisfies LeftoversApi as LeftoversApi,
  worktreeLeftovers: {
    list: () => requestJson<WorktreeLeftovers>('/api/worktree-leftovers', { cache: 'no-store' }),
    inspect: (path: string) => requestJson<WorktreeLeftoverInspectResponse>('/api/worktree-leftovers/inspect', {
      method: 'POST',
      body: JSON.stringify({ path }),
    }),
    remove: (path: string, seen: string) => requestJson<WorktreeLeftoverRemoveResponse>('/api/worktree-leftovers/remove', {
      method: 'POST',
      body: JSON.stringify({ path, seen }),
    }),
    strikeOut: (path: string) => requestJson<WorktreeLeftoverStrikeOutResponse>('/api/worktree-leftovers/strike-out', {
      method: 'POST',
      body: JSON.stringify({ path }),
    }),
  },
  workbench(action?: WorkbenchAction) {
    return requestJson<Workbench>('/api/workbench', action ? { method: 'PATCH', body: JSON.stringify(action) } : {});
  },
  draft(id: string) {
    return requestJson<ComposerDraft>('/api/sessions/' + encodeURIComponent(id) + '/draft');
  },
  saveDraft(id: string, patch: { text: string; revision: number; attachmentIds: string[] }) {
    return requestJson<{ revision: number }>('/api/sessions/' + encodeURIComponent(id) + '/draft',
      { method: 'PUT', body: JSON.stringify(patch), keepalive: patch.text.length < 12000 }, true);
  },
  /** 获取启动初始化全量数据（历史会话、活跃会话、智能体、CLI 商店、Skill、Provider、记忆） */
  bootstrap(): Promise<BootstrapPayload> {
    return requestJson<BootstrapPayload>('/api/bootstrap?timeline=1', { cache: 'no-store' });
  },

  /** 触发本机 CLI 重新扫描 */
  scanAgents(): Promise<ScanAgentsResponse> {
    return requestJson<ScanAgentsResponse>('/api/agents/scan', { method: 'POST' });
  },

  /** 主动刷新全量智能体当前模型与剩余额度遥测 */
  refreshAgentQuotas(): Promise<{ ok?: boolean; agents?: AgentInfo[] }> {
    return requestJson<{ ok?: boolean; agents?: AgentInfo[] }>('/api/agents/quota/refresh', {
      method: 'POST',
    });
  },

  /** 触发指定 CLI 工具的一键安装 */
  installCli(cliId: string): Promise<{ ok?: boolean; item?: CliStoreItem }> {
    return requestJson(`/api/cli-store/${encodeURIComponent(cliId)}/install`, {
      method: 'POST',
    });
  },

  /** 获取历史会话列表 */
  async listSessions(): Promise<SessionSummary[]> {
    const res = await requestJson<SessionSummary[] | { sessions: SessionSummary[] }>('/api/sessions');
    return Array.isArray(res) ? res : res.sessions ?? [];
  },

  /** 创建新工作会话 */
  async createSession(
    payload: CreateSessionRequest,
  ): Promise<SessionDetail | { session: SessionSummary }> {
    const res = await requestJson<
      SessionDetail | { session: SessionDetail | SessionSummary }
    >('/api/sessions?timeline=1', {
      method: 'POST',
      body: JSON.stringify(payload),
    });
    const detail = unwrapSessionDetail(res);
    if (detail) return detail;
    return res as { session: SessionSummary };
  },

  /** 内核是不是正在删这段对话；undefined：内核没说。对话没了抛 SESSION_NOT_FOUND。 */
  async isBeingDeleted(sessionId: string): Promise<boolean | undefined> {
    const res = await requestJson<{ deleting?: unknown }>('/api/sessions/' + encodeURIComponent(sessionId) + '?timeline=1', { cache: 'no-store' });
    return typeof res?.deleting === 'boolean' ? res.deleting : undefined;
  },

  /** 获取单个会话完整详情（含消息、线程与工作区记忆） */
  async getSession(sessionId: string): Promise<SessionDetail> {
    const res = await requestJson<SessionDetail | { session: SessionDetail }>(
      '/api/sessions/' + encodeURIComponent(sessionId) + '?timeline=1', { cache: 'no-store' },
    );
    const detail = unwrapSessionDetail(res);
    if (!detail) {
      throw new Error('会话详情响应格式异常');
    }
    return detail;
  },

  timeline(sessionId: string, cursor: {before?: string; after?: string}): Promise<TimelineSnapshot> {
    const query = new URLSearchParams();
    if (cursor.before) query.set('before', cursor.before);
    if (cursor.after) query.set('after', cursor.after);
    return requestJson('/api/sessions/' + encodeURIComponent(sessionId) + '/timeline?' + query, { cache: 'no-store' });
  },

  originalInstruction(sessionId: string, runId: string): Promise<{text: string | null}> {
    return requestJson('/api/sessions/' + encodeURIComponent(sessionId) + '/original-instruction?runId=' + encodeURIComponent(runId), { cache: 'no-store' });
  },

  listRecoveries(sessionId: string): Promise<RecoveryPreview[] | {recoveries:RecoveryPreview[]; deliveries:DeliveryReceipt[]}> {
    return requestJson(`/api/sessions/${encodeURIComponent(sessionId)}/recoveries`, { cache: 'no-store', headers:{'X-Delivery-View':'1'} });
  },

  dispatchPreview(sessionId:string, planId:string, signal:AbortSignal):Promise<import('@agent-office/shared').DispatchPreview> {
    return requestJson('/api/sessions/'+encodeURIComponent(sessionId)+'/plan/'+encodeURIComponent(planId)+'/dispatch-preview',
      {cache:'no-store',signal});
  },

  /** What a plan that waits for the user has to tell beside the plan, and the digest an approval brings back. `chosen`: the members chosen on the card. */
  planCard(sessionId: string, planId: string, messageId: string, signal?: AbortSignal, chosen?: object): Promise<PlanCardShown> {
    const query = new URLSearchParams({ messageId, ...(chosen ? { chosen: JSON.stringify(chosen) } : {}) });
    return requestJson(`/api/sessions/${encodeURIComponent(sessionId)}/plan/${encodeURIComponent(planId)}/card?${query}`,
      { cache: 'no-store', signal });
  },

  projectInsights(sessionId: string, signal: AbortSignal): Promise<ProjectInsights> {
    return requestJson(`/api/sessions/${encodeURIComponent(sessionId)}/project-insights`, { cache: 'no-store', signal });
  },

  pendingDeliveries(): Promise<DeliveryReceipt[]> {
    return requestJson('/api/deliveries/pending', { cache: 'no-store' });
  },

  undoWriteBack(sessionId: string, runId: string, body: UndoWriteBackRequest): Promise<{ok:true;duplicate:boolean;writeBack:WriteBack}> {
    return requestJson(`/api/sessions/${encodeURIComponent(sessionId)}/deliveries/${encodeURIComponent(runId)}/undo`, { method: 'POST', body: JSON.stringify(body) });
  },
  /** What the kernel knows about this folder: a Git project, or a registered local folder project. Writes nothing. */
  inspectLocalFolder(path: string, signal?: AbortSignal): Promise<LocalFolderInspection> {
    return requestJson('/api/local-projects/inspect', { method: 'POST', body: JSON.stringify({ path }), signal });
  },
  checkDelivery({sessionId,runId,revision,candidate}: DeliveryReceipt): Promise<{ok:true;duplicate:boolean}> {
    return requestJson(`/api/sessions/${encodeURIComponent(sessionId)}/deliveries/${encodeURIComponent(runId)}/check`, {
      method: 'POST', body: JSON.stringify({revision,candidate}),
    });
  },

  confirmRecovery(sessionId: string, runId: string, payload: RecoveryRequest): Promise<{ ok: true; duplicate: boolean }> {
    return requestJson(`/api/sessions/${encodeURIComponent(sessionId)}/recoveries/${encodeURIComponent(runId)}`, {
      method: 'POST', body: JSON.stringify(payload),
    });
  },

  conflictContent(sessionId: string, runId: string, path: string, signal?: AbortSignal): Promise<ConflictContentResponse> {
    return requestJson<ConflictContentResponse>(
      `/api/sessions/${encodeURIComponent(sessionId)}/recoveries/${encodeURIComponent(runId)}/conflict-content`,
      { method: 'POST', body: JSON.stringify({ path }), cache: 'no-store', signal },
    );
  },

  /** 更新会话配置（切换皇冠主控、方案确认开关、标题等） */
  async updateSession(
    sessionId: string,
    payload: UpdateSessionRequest,
  ): Promise<SessionSummary> {
    const res = await requestJson<SessionSummary | { session: SessionSummary }>(
      `/api/sessions/${encodeURIComponent(sessionId)}`,
      {
        method: 'PATCH',
        body: JSON.stringify(payload),
      },
    );
    return 'session' in res ? res.session : res;
  },

  /**
   * 删除指定历史会话（内核立即删除，不能撤销；撤销由界面在发出请求前完成）。
   * 成员留有别处没有的成果时内核先不删，回 SESSION_HAS_WORK 和清单；`discard` 是用户看过并同意的那份清单的摘要。
   */
  deleteSession(sessionId: string, signal?: AbortSignal, discard?: string): Promise<DeleteSessionResponse> {
    const agreed = discard ? `?discard=${encodeURIComponent(discard)}` : '';
    return requestJson(`/api/sessions/${encodeURIComponent(sessionId)}${agreed}`, {
      method: 'DELETE',
      signal,
    });
  },

  /** 向会话发送群聊指令（支持附件 ID、@Agent 与 /skill） */
  sendMessage(sessionId: string, payload: SendMessageRequest): Promise<unknown> {
    return requestJson(`/api/sessions/${encodeURIComponent(sessionId)}/messages`, {
      method: 'POST',
      body: JSON.stringify(payload),
    });
  },

  /** 上传多模态附件（multipart/form-data，字段名固定为 file） */
  uploadAttachment(sessionId: string, file: File): Promise<UploadAttachmentResponse> {
    const form = new FormData();
    form.append('file', file);
    return requestJson<UploadAttachmentResponse>(
      `/api/sessions/${encodeURIComponent(sessionId)}/uploads`,
      {
        method: 'POST',
        body: form,
      },
    );
  },

  /** 批准主控执行方案，立即派发子任务 */
  approvePlan(sessionId: string, payload: PlanApproveRequest): Promise<unknown> {
    return requestJson(`/api/sessions/${encodeURIComponent(sessionId)}/plan/approve`, {
      method: 'POST',
      body: JSON.stringify(payload),
    });
  },

  /** 针对执行方案提交修改意见 */
  revisePlan(sessionId: string, payload: PlanReviseRequest): Promise<unknown> {
    return requestJson(`/api/sessions/${encodeURIComponent(sessionId)}/plan/revise`, {
      method: 'POST',
      body: JSON.stringify(payload),
    });
  },

  /** 取消待确认的执行方案 */
  cancelPlan(sessionId: string, payload: PlanCancelRequest): Promise<unknown> {
    return requestJson(`/api/sessions/${encodeURIComponent(sessionId)}/plan/cancel`, {
      method: 'POST',
      body: JSON.stringify(payload),
    });
  },

  /** 紧急停止会话内全部运行中任务 */
  stopAll(sessionId: string): Promise<unknown> {
    return requestJson(`/api/sessions/${encodeURIComponent(sessionId)}/stop-all`, {
      method: 'POST',
    }, true);
  },

  /** 对单个子任务线程执行人工干预（暂停/恢复/纠偏插话/中止/重试） */
  interveneThread(threadId: string, payload: InterveneThreadRequest): Promise<InterveneThreadResponse> {
    return requestJson(`/api/threads/${encodeURIComponent(threadId)}/intervene`, {
      method: 'POST',
      body: JSON.stringify(payload),
    }, payload.action === 'abort' || payload.action === 'pause');
  },

  /** 获取 Skill 技能库列表 */
  async listSkills(): Promise<SkillItem[]> {
    const res = await requestJson<SkillItem[] | { skills: SkillItem[] }>('/api/skills');
    return Array.isArray(res) ? res : res.skills ?? [];
  },

  /** 新增或更新 Skill 技能 */
  async upsertSkill(payload: UpsertSkillRequest): Promise<SkillItem> {
    const res = await requestJson<SkillItem | { skill: SkillItem }>('/api/skills', {
      method: 'POST',
      body: JSON.stringify(payload),
    });
    return 'skill' in res ? res.skill : res;
  },

  /** 删除指定 Skill */
  deleteSkill(skillId: string): Promise<{ ok: boolean }> {
    return requestJson(`/api/skills/${encodeURIComponent(skillId)}`, {
      method: 'DELETE',
    });
  },

  /** 导入本地 Markdown 技能文件 */
  async importSkill(payload: ImportSkillRequest): Promise<SkillItem> {
    const res = await requestJson<SkillItem | { skill: SkillItem }>('/api/skills/import', {
      method: 'POST',
      body: JSON.stringify(payload),
    });
    return 'skill' in res ? res.skill : res;
  },

  /** 获取服务商与自定义 API 成员列表 */
  async listProviders(): Promise<{
    providers: ProviderConfig[];
    customAgents: CustomAgentConfig[];
  }> {
    const res = await requestJson<
      ProviderConfig[] | { providers: ProviderConfig[]; customAgents?: CustomAgentConfig[] }
    >('/api/providers');
    if (Array.isArray(res)) {
      return { providers: res, customAgents: [] };
    }
    return {
      providers: res.providers ?? [],
      customAgents: res.customAgents ?? [],
    };
  },

  /** 新增或更新第三方模型服务商 */
  upsertProvider(payload: UpsertProviderRequest): Promise<unknown> {
    return requestJson('/api/providers', {
      method: 'POST',
      body: JSON.stringify(payload),
    });
  },

  /** 删除第三方模型服务商 */
  deleteProvider(providerId: string): Promise<{ ok: boolean }> {
    return requestJson(`/api/providers/${encodeURIComponent(providerId)}`, {
      method: 'DELETE',
    });
  },

  /** 测试第三方模型服务商连通性并拉取模型列表 */
  testProvider(payload: TestProviderRequest): Promise<TestProviderResult> {
    return requestJson<TestProviderResult>('/api/providers/test', {
      method: 'POST',
      body: JSON.stringify(payload),
    });
  },

  /** 是否用用户的 Key 向 OpenRouter 查询余额 */
  getBalanceQuery(): Promise<{ enabled: boolean }> {
    return requestJson<{ enabled: boolean }>('/api/providers/balance-query');
  },

  setBalanceQuery(enabled: boolean): Promise<{ enabled: boolean }> {
    return requestJson<{ enabled: boolean }>('/api/providers/balance-query', {
      method: 'PUT',
      body: JSON.stringify({ enabled }),
    });
  },

  /** 创建或更新自定义 API 虚拟群成员 */
  upsertCustomAgent(payload: CreateCustomAgentRequest): Promise<unknown> {
    return requestJson('/api/custom-agents', {
      method: 'POST',
      body: JSON.stringify(payload),
    });
  },

  /** 删除自定义 API 虚拟群成员 */
  deleteCustomAgent(agentId: string): Promise<{ ok: boolean }> {
    return requestJson(`/api/custom-agents/${encodeURIComponent(agentId)}`, {
      method: 'DELETE',
    });
  },

  /** 获取工作区项目长期记忆 */
  async listMemories(workspacePath?: string): Promise<ProjectMemory[]> {
    const query = workspacePath
      ? `?workspacePath=${encodeURIComponent(workspacePath)}`
      : '';
    const res = await requestJson<ProjectMemory[] | { memories: ProjectMemory[] }>(
      `/api/memories${query}`,
    );
    return Array.isArray(res) ? res : res.memories ?? [];
  },

  /** 新增或编辑项目长期记忆条目 */
  upsertMemory(
    payload: UpsertMemoryRequest,
  ): Promise<{ memory: ProjectMemory; memories: ProjectMemory[] }> {
    return requestJson('/api/memories', {
      method: 'POST',
      body: JSON.stringify(payload),
    });
  },

  /** 删除指定项目长期记忆条目 */
  deleteMemory(memoryId: string): Promise<{ ok: boolean }> {
    return requestJson(`/api/memories/${encodeURIComponent(memoryId)}`, {
      method: 'DELETE',
    });
  },

  /** 获取工作区或任务隔离目录的只读代码树 */
  getWorkspaceTree(params: { sessionId?: string; threadId?: string }): Promise<{
    rootPath: string;
    nodes: WorktreeFileNode[];
    changedFiles?: FileDiffEntry[];
  }> {
    const query = new URLSearchParams();
    if (params.sessionId) query.set('sessionId', params.sessionId);
    if (params.threadId) query.set('threadId', params.threadId);
    const qs = query.toString();
    return requestJson(`/api/workspace/tree${qs ? `?${qs}` : ''}`);
  },

  /** 读取工作区内单个文件的只读源码预览 */
  getWorkspaceFile(params: {
    sessionId?: string;
    threadId?: string;
    path: string;
  }): Promise<{ path: string; content: string; truncated?: boolean }> {
    const query = new URLSearchParams();
    query.set('path', params.path);
    if (params.sessionId) query.set('sessionId', params.sessionId);
    if (params.threadId) query.set('threadId', params.threadId);
    return requestJson(`/api/workspace/file?${query.toString()}`);
  },

  /** 获取成本感知分层模型路由策略与候选池摘要 */
  getRoutingPolicy(): Promise<{ policy: ModelRoutingPolicy; pool: RoutingPoolSummary }> {
    return requestJson('/api/routing-policy');
  },

  /** 更新成本感知分层模型路由与手工兜底模型配置 */
  updateRoutingPolicy(
    payload: UpdateModelRoutingPolicyRequest,
  ): Promise<{ policy: ModelRoutingPolicy; pool: RoutingPoolSummary }> {
    return requestJson('/api/routing-policy', {
      method: 'PUT',
      body: JSON.stringify(payload),
    });
  },

  /** 一键演练三级降级链路（免费 -> 便宜 -> 手工兜底） */
  simulateRoutingPolicy(payload?: SimulateRoutingRequest): Promise<{
    report: RoutingSimulationReport;
    policy: ModelRoutingPolicy;
    pool: RoutingPoolSummary;
  }> {
    return requestJson('/api/routing-policy/simulate', {
      method: 'POST',
      body: JSON.stringify(payload ?? {}),
    });
  },

  /** 查询最近由皇冠主控派发给子 Agent 的完整对话记录（支持按 sessionId 筛选） */
  listDispatchTranscripts(
    limit = 30,
    sessionId?: string
  ): Promise<{ logs: DispatchTranscriptItem[] }> {
    const qs = new URLSearchParams({ limit: String(limit) });
    if (sessionId?.trim()) {
      qs.set('sessionId', sessionId.trim());
    }
    return requestJson(`/api/routing-policy/dispatch-logs?${qs.toString()}`);
  },

  /** 清空持久化派单对话记录（可选仅清空当前会话） */
  clearDispatchTranscripts(sessionId?: string): Promise<{ ok: boolean; deleted: number }> {
    const qs = sessionId?.trim()
      ? `?sessionId=${encodeURIComponent(sessionId.trim())}`
      : '';
    return requestJson(`/api/routing-policy/dispatch-logs${qs}`, {
      method: 'DELETE',
    });
  },

  /** 获取 3D 工作室自定义 DIY 建模与灯光模式配置 */
  getOffice3DDiyConfig(): Promise<{ config: Office3DDiyConfig }> {
    return requestJson('/api/office3d/diy-config');
  },

  /** 保存 3D 工作室自定义 DIY 建模与灯光模式配置 */
  saveOffice3DDiyConfig(config: Office3DDiyConfig): Promise<{ config: Office3DDiyConfig }> {
    return requestJson('/api/office3d/diy-config', {
      method: 'PUT',
      body: JSON.stringify(config),
    });
  },

  /** 获取本地中转程序（Magpie / CC Switch / 本地代理）扫描快照 */
  getLocalRelays(): Promise<LocalRelaySnapshot> {
    return requestJson('/api/local-relays');
  },

  /** 强制重新扫描本机中转程序与 CLI 模型绑定 */
  scanLocalRelays(): Promise<LocalRelaySnapshot> {
    return requestJson('/api/local-relays/scan', {
      method: 'POST',
    });
  },

  /** 显式导入本地中转网关或指定渠道到 AgentOffice 服务商 */
  importLocalRelay(payload: ImportLocalRelayRequest): Promise<{
    provider: ProviderConfig;
    providers: ProviderConfig[];
    routingPolicy: ModelRoutingPolicy;
    routingPool: RoutingPoolSummary;
    snapshot: LocalRelaySnapshot;
  }> {
    return requestJson('/api/local-relays/import', {
      method: 'POST',
      body: JSON.stringify(payload),
    });
  },

  /** 手动触发当前会话的结构化 5 段 Checkpoint 上下文压缩 */
  compactSession(sessionId: string): Promise<{
    compacted: boolean;
    totalRelevant: number;
    summarizedCount: number;
    keepRecent: number;
    summaryLength: number;
    rollingSummary: string;
  }> {
    return requestJson(`/api/sessions/${encodeURIComponent(sessionId)}/compact`, {
      method: 'POST',
    });
  },

  /** 为指定 CLI 智能体配置或清除显式模型覆盖 */
  setCliModelOverride(payload: SetCliModelOverrideRequest): Promise<{
    cliModelOverrides: Record<string, string>;
    agents: AgentInfo[];
    pool: RoutingPoolSummary;
    snapshot: LocalRelaySnapshot;
  }> {
    return requestJson('/api/local-relays/cli-override', {
      method: 'PUT',
      body: JSON.stringify(payload),
    });
  },

  /** 其他工具的配置来源及是否已同意读取 */
  getExternalSources(): Promise<{ sources: ExternalSourceInfo[] }> {
    return requestJson('/api/external-sources');
  },

  /** 同意或撤回读取某个来源 */
  setExternalSourceConsent(id: ExternalSourceId, granted: boolean): Promise<{ sources: ExternalSourceInfo[] }> {
    return requestJson(`/api/external-sources/${encodeURIComponent(id)}`, {
      method: 'PUT',
      body: JSON.stringify({ granted }),
    });
  },

  /** 工作区命令的确认记录（含待确认） */
  listWorkspaceCommands(workspacePath?: string): Promise<{ requests: WorkspaceCommandRequest[] }> {
    const query = workspacePath ? `?workspacePath=${encodeURIComponent(workspacePath)}` : '';
    return requestJson(`/api/workspace-commands${query}`);
  },

  /** 执行或不执行一组工作区命令 */
  decideWorkspaceCommands(id: string, body: DecideWorkspaceCommandsRequest): Promise<{ request: WorkspaceCommandRequest }> {
    return requestJson(`/api/workspace-commands/${encodeURIComponent(id)}/decision`, {
      method: 'POST',
      body: JSON.stringify(body),
    });
  },

  /** 撤销一条记录；下次遇到同样的命令会重新询问 */
  revokeWorkspaceCommands(id: string): Promise<{ ok: true }> {
    return requestJson(`/api/workspace-commands/${encodeURIComponent(id)}`, { method: 'DELETE' });
  },

  /** 一段对话的定时任务（七条路由见 packages/shared/src/schedule.ts SCHEDULE_ROUTES） */
  listSchedules(sessionId: string): Promise<ScheduleListResponse> {
    return requestJson(`/api/sessions/${encodeURIComponent(sessionId)}/schedules`, { cache: 'no-store' });
  },
  createSchedule(sessionId: string, body: ScheduleCreateRequest): Promise<ScheduleResponse> {
    return requestJson(`/api/sessions/${encodeURIComponent(sessionId)}/schedules`, { method: 'POST', body: JSON.stringify(body) });
  },
  updateSchedule(id: string, body: ScheduleUpdateRequest): Promise<ScheduleResponse> {
    return requestJson(`/api/schedules/${encodeURIComponent(id)}`, { method: 'PATCH', body: JSON.stringify(body) });
  },
  deleteSchedule(id: string): Promise<{ ok: true }> {
    return requestJson(`/api/schedules/${encodeURIComponent(id)}`, { method: 'DELETE' });
  },
  /** 立即运行一次；没有发出去时也回一条运行记录，写着原因 */
  runSchedule(id: string): Promise<ScheduleRunResponse> {
    return requestJson(`/api/schedules/${encodeURIComponent(id)}/run`, { method: 'POST' });
  },
  listScheduleRuns(id: string, cursor?: string): Promise<ScheduleRunsPage> {
    const query = cursor ? `?cursor=${encodeURIComponent(cursor)}` : '';
    return requestJson(`/api/schedules/${encodeURIComponent(id)}/runs${query}`, { cache: 'no-store' });
  },
  /** 一条历史消息是谁发的；只用来认出不在当前窗口里的定时消息 */
  messageSender(id: string): Promise<{ messages?: Array<{ messageId: string; senderName: string }> }> {
    return requestJson(`/api/messages/${encodeURIComponent(id)}/detail?radius=0`);
  },

  /** 获取 Token 效率与省流归因汇总 */
  getTokenEfficiency(sessionId?: string): Promise<TokenEfficiencySummaryDto> {
    const query = sessionId ? `?sessionId=${encodeURIComponent(sessionId)}` : '';
    return requestJson<TokenEfficiencySummaryDto>(`/api/telemetry/token-efficiency${query}`);
  },
};

export function strikeOutWorktreeLeftover(path: string): Promise<WorktreeLeftoverStrikeOutResponse> {
  return apiClient.worktreeLeftovers.strikeOut(path);
}
