import type { ThinkingLevel, ThinkingMode } from './complexity.js';
import type {
  ManualFallbackModel,
  ModelRouteDecision,
  ModelRoutingPolicy,
  PlanningTimeouts,
  ModelTier,
  RouteStage,
  RoutingPoolSummary,
} from './model-routing.js';
import type {
  AgentInfo,
  AgentModelQuota,
  Attachment,
  CliInstallProgress,
  CliStoreItem,
  CustomAgentConfig,
  PlanStatus,
  PrerequisiteScope,
  ProjectMemory,
  ProjectMemoryCategory,
  ProviderConfig,
  ProviderType,
  SessionSummary,
  SkillItem,
} from './store-types.js';
import type { WorldServerEvent } from './world.js';
import type { LocalCopyProgressEvent, LocalProjectServerEvent } from './local-projects.js';
import type { OrgServerEvent } from './org.js';
import type { ScheduleServerEvent } from './schedule.js';
import type { WorktreeLeftoversServerEvent } from './worktree-leftovers.js';

export type { PlanStatus };

/**
 * 调度内核默认监听端口
 */
export const DEFAULT_KERNEL_PORT = 3001 as const;

/**
 * Version of the kernel's external interface (HTTP routes, WebSocket messages, ready signal),
 * reported by GET /api/health. Additive changes (a new route, event or optional field) keep it.
 * Bump it by one when a change can break an existing client: a removed or renamed route, event
 * or field, a changed type or meaning, or a field that becomes required. See docs/kernel-contract.
 * 2: an approval brings back what the card showed. The UI sends no change to a kernel of another version (session.ts).
 */
export const PROTOCOL_VERSION: number = 3;

/**
 * 皇冠主控在右侧实时终端中使用的虚拟流式线程 ID
 */
export const SUPERVISOR_STREAM_THREAD_ID = '__supervisor__' as const;

/**
 * 群聊时间轴消息类型
 */
export type MessageType =
  | 'USER_TEXT'
  | 'SUPERVISOR_PLAN'
  | 'PLAN_APPROVAL_CARD'
  | 'THREAD_CARD'
  | 'EXECUTION_FEEDBACK'
  | 'SYSTEM_EVENT';

/**
 * 主控在执行方案中拆解出的拟派发子任务
 */
export interface ProposedTask {
  /** 拟派发任务 ID */
  id: string;
  /** 目标执行智能体 ID */
  agentId: string;
  /** 目标执行智能体展示名 */
  agentName?: string;
  /** 子任务标题 */
  title: string;
  /** 详细执行规范（Execution Spec） */
  executionSpec: string;
  /** 预期改动的文件路径列表 */
  targetFiles: string[];
  /** 建议执行顺序 */
  estimatedOrder?: number;
  /** 必须先通过验证的任务 ID */
  dependsOn?: string[];
  /** 在任务图中的职责 */
  role?: 'design' | 'implement' | 'verify' | 'docs';
  /** 工作区内允许修改的相对路径；空数组表示只读 */
  writeScope?: string[];
  /** 可验证的验收要求 */
  acceptanceCriteria?: string[];
  /** 验收时预期可见的产物 */
  expectedArtifacts?: string[];
}

/**
 * 两阶段方案审批卡片载荷
 */
export interface PlanPayload {
  team?: import('./team.js').TeamPreview;
  dispatchDecisions?: import('./dispatch.js').DispatchDecision[];
  /** 获批后与执行快照绑定的运行 ID */
  runId?: string;
  /** 方案唯一标识 */
  planId: string;
  /** 方案当前审批状态 */
  status: 'PENDING' | 'APPROVED' | 'REVISION_REQUESTED' | 'CANCELLED';
  /** 上一次批准没能开始，方案回到了待批准：原因，以及那之后项目在哪个分支、哪次提交（问不到时没有） */
  notBegun?: { why: string; branch?: string; commit?: string };
  /** 发起规划的用户消息，而非确认或修订消息 */
  originMessageId?: string;
  /** 原始指令和本轮附件的持久化快照 */
  originalGoal?: string;
  attachmentIds?: string[];
  /** 原始请求是否禁用前置技能 */
  disablePrerequisites?: boolean;
  /** 生成后应按严格任务图验证的方案版本 */
  graphVersion?: 1;
  /** 规划阶段的失败与跳过原因；有阻塞时不产生拟派发任务 */
  planningDiagnostics?: string[];
  planningInfo?: {
    source: 'api' | 'cli' | 'template' | 'blocked';
    model?: string;
    elapsedMs: number;
    repaired: boolean;
    stage: number;
    stageCount: number;
    attempts: { usage?: import('./accounting.js').CallEntry; source: 'api' | 'cli'; model: string; elapsedMs: number; repair: boolean; result: 'ok' | 'invalid' | 'failed' | 'timeout' }[];
  };
  /** 后续各阶段保留原图依赖，仅在上阶段成功后提出确认。 */
  remainingStages?: ProposedTask[][];
  previousStageSha?: string;
  previousPlanId?: string;
  /** 本次规划匹配挂载的 Skill 名称 */
  skillName?: string;
  /** 本次规划生效的前置技能名称列表 */
  prerequisiteSkills?: string[];
  /** 只有本地文件夹项目的方案才有：批准后成果会写回用户自己的文件夹。项目登记读不到时也按它处理 */
  targetKind?: 'localFolder';
  /** 这个文件夹的名字和完整路径 */
  targetName?: string;
  targetPath?: string;
  /**
   * 不是方案，而是一句定时任务的、没有自动开始的话：带队的工具没法由内核强制只读，所以在用户亲自点之前没有调用它。
   * proposedTasks 是空的，originalGoal 是那句话。批准（plan/approve，要带 messageId 和 revisionCount）就是用户亲自点了开始；不能修订，可以取消。
   * trigger：到点（scheduled），还是用户点了立即运行（manual），那时什么都没有到点
   */
  heldTurn?: { reason: 'supervisor_not_read_only'; trigger: 'scheduled' | 'manual'; supervisorId: string; supervisorName: string };
  /** 完善后的 Markdown 技术执行方案书 */
  planMarkdown: string;
  /** 拆解后的子任务清单 */
  proposedTasks: ProposedTask[];
  /** 已修订次数 */
  revisionCount: number;
  /** 用户提出过的修改意见历史 */
  feedbackHistory?: string[];
  /** 自适应或手动匹配的思考强度档位 */
  thinkingLevel?: ThinkingLevel;
  /** 用户指定的思考调度模式 */
  thinkingMode?: ThinkingMode;
  /** 复杂度评分（0-100） */
  complexityScore?: number;
  /** 思考档位匹配依据 */
  thinkingReason?: string;
  /** 主控本次采用的最强思考模型路由决策 */
  routingDecision?: ModelRouteDecision;
  /** 子 Agent 优先路由预览决策（免费 -> 便宜 -> 手工兜底） */
  workerRoutePreview?: ModelRouteDecision;
}

/**
 * 不是用户当场发出的消息由谁发出。目前只有定时任务：任务由用户设定，到点由应用替他发到会话里。
 * 随消息保存，任务被删除后仍在；用户当场发出的消息没有这一项。
 */
export interface MessageSource {
  kind: 'schedule';
  /** 发出它的定时任务（可能已被删除） */
  scheduleId: string;
  /** 发出时任务的名字 */
  name: string;
}

/**
 * 群聊时间轴单条消息实体
 */
export interface ChatMessage {
  /** 消息唯一标识 */
  id: string;
  /** 所属会话 ID */
  sessionId: string;
  /** 发送者 ID（'user' / 'system' / agentId） */
  senderId: string;
  /** 发送者展示名称 */
  senderName?: string;
  /** 消息类型 */
  type: MessageType;
  /** 消息正文内容 */
  content: string;
  /** 消息携带的多模态附件列表 */
  attachments: Attachment[];
  /** 关联命中的 Skill 名称 */
  skillUsed?: string;
  /** 不是用户当场发出时由谁发出（仅 USER_TEXT）；界面与记忆不得把它显示成用户本人此刻说的话 */
  source?: MessageSource;
  /** 方案审批卡片数据（仅 PLAN_APPROVAL_CARD / SUPERVISOR_PLAN） */
  planPayload?: PlanPayload;
  /** 关联的工作流线程节点 ID（仅 THREAD_CARD / EXECUTION_FEEDBACK） */
  linkedThreadId?: string;
  /** 是否处于实时流式输出中 */
  streaming?: boolean;
  /** 消息时间戳（毫秒） */
  timestamp: number;
}

/**
 * 子智能体线程运行状态
 */
export type ThreadStatus =
  | 'PENDING'
  | 'DISPATCHING'
  | 'RUNNING'
  | 'REVIEWING'
  | 'REWORKING'
  | 'DONE'
  | 'FAILED';

/**
 * 单文件 Git Diff 统计与补丁内容
 */
export interface FileDiffEntry {
  /** 相对工作区的文件路径 */
  path: string;
  /** 新增行数 */
  additions: number;
  /** 删除行数 */
  deletions: number;
  /** 文件变更状态 */
  status: 'added' | 'modified' | 'deleted';
  /** Unified Diff 文本内容 */
  diff: string;
}

/**
 * 交付落地核验维度分类
 */
export type DeliveryCheckKind = 'text' | 'link' | 'image' | 'html_svg' | 'file';

/**
 * 单项交付物核验结果明细
 */
export interface DeliveryCheckItem {
  /** 核验维度 */
  kind: DeliveryCheckKind;
  /** 展示名称（如 文本回答 / 链接 / 图片 / HTML / SVG / 文件落地） */
  label: string;
  /** 是否为本任务强要求交付项 */
  required: boolean;
  /** 是否通过核验 */
  ok: boolean;
  /** 核验命中的数量（如链接数、文件数、图片数） */
  count?: number;
  /** 具体核验说明 */
  detail: string;
}

/**
 * 已核实在磁盘落地的产物引用
 */
export interface LandedAssetRef {
  /** 相对工作区路径 */
  path: string;
  /** 资产分类 */
  kind: 'image' | 'html_svg' | 'file';
  /** 文件字节大小 */
  sizeBytes?: number;
}

/**
 * 子任务执行完成后的通用交付落地核验结果
 */
export interface DeliveryVerificationResult {
  /** 所有强要求交付项是否全部落地通过 */
  passed: boolean;
  /** 根据用户需求推断的期望交付物维度列表 */
  expectedKinds: DeliveryCheckKind[];
  /** 逐项核验结果明细 */
  checks: DeliveryCheckItem[];
  /** 未通过的强要求项中文名称列表 */
  missingLabels: string[];
  /** 从输出或产物中提取并去重后的有效 http(s):// 链接（最多 12 条） */
  links: string[];
  /** 已在磁盘核实存在的图片 / HTML / SVG / 产物文件（最多 12 项） */
  landedAssets: LandedAssetRef[];
  /** 简明中文总结 */
  summary: string;
  /** 未通过时供返工使用的精准纠偏指令 */
  reworkReason?: string;
}

/**
 * 子任务执行完成后的验收回执
 */
export interface ExecutionReceipt {
  /** 验收结论 */
  status: 'PASSED' | 'FAILED' | 'NEEDS_REWORK';
  /** 总耗时（毫秒） */
  durationMs: number;
  /** 改动文件总数 */
  filesChanged: number;
  /** 总新增行数 */
  additions: number;
  /** 总删除行数 */
  deletions: number;
  /** 验收总结说明 */
  summary: string;
  /** 清洗 ANSI 与系统噪音后的真实输出摘录 */
  outputExcerpt?: string;
  /** 自动测试命令输出 */
  testOutput?: string;
  /** 逐文件 Diff 明细 */
  files: FileDiffEntry[];
  /** 通用交付落地核验结果（向后兼容旧版回执，可选） */
  deliveryCheck?: DeliveryVerificationResult;
  /** 退出未确认到期后被隔离的工作区（仅在隔离时出现） */
  quarantine?: { path: string; reason: string; pids: number[] };
  /** 失败原因码（仅在可归类的失败时出现）：PROMPT_TOO_LONG = 交给系统的命令行超过上限，成员未启动、不重试 */
  failureCode?: 'PROMPT_TOO_LONG';
  /** 只在 PASSED 上出现：成员因为账号的用量或付款问题没有正常做完就停了，交付可能不完整。给用户看的整句说明；这种结果只有用户点了才会合入或写回 */
  unfinished?: string;
  /** 验收完成时间戳（毫秒） */
  verifiedAt: number;
}

/**
 * 执行器退出确认状态（内存叠加层，确认完成后不再出现）
 */
export interface ExitConfirmation {
  /** 确认状态：未确认（仍在重试）或已放弃（到期隔离） */
  state: 'unconfirmed' | 'abandoned';
  /** 未确认原因（与 latestLine 同文案） */
  reason: string;
  /** 当前仍存活的我方成员进程 PID（报告用） */
  pids: number[];
  /** 工作目录在工作区内的外部进程 PID（只报告，不终止） */
  outsiders?: number[];
  /** 进入未确认的时间戳（毫秒） */
  since: number;
  /** 重试间隔（毫秒） */
  retryMs: number;
  /** 未确认到期时限（毫秒） */
  timeoutMs: number;
  /** 进程树收容方式 */
  containment?: 'job' | 'subreaper' | 'group' | 'degraded';
  /** 已放弃时被隔离的工作区路径 */
  quarantinedPath?: string;
}

/** 成员只有一部分停着：哪些进程（没能看清时为空）、为什么 */
export interface PartlyPaused {
  pids: number[];
  reason: string;
}

/**
 * 2D 拓扑流与 3D 办公室共享的子任务线程节点
 */
export interface ThreadNode {
  /** 线程唯一标识 */
  id: string;
  /** 所属会话 ID */
  sessionId: string;
  /** 所属任务派发轮次 ID（用于按轮次分组展示） */
  runId?: string;
  /** 负责执行的智能体 ID */
  agentId: string;
  /** 负责执行的智能体展示名 */
  agentName: string;
  /** 本线程实际使用的底层模型 ID */
  modelId?: string;
  /** 本线程关联的模型额度快照 */
  quota?: AgentModelQuota;
  /** 本线程动态调度的思考强度档位 */
  thinkingLevel?: ThinkingLevel;
  /** 本线程任务复杂度评分（0-100） */
  complexityScore?: number;
  /** 思考强度调度依据说明 */
  thinkingReason?: string;
  /** 本线程命中的成本路由阶段 */
  routeStage?: RouteStage;
  /** 本线程命中的模型层级 */
  routeTier?: ModelTier;
  /** 成本路由决策或降级原因说明 */
  routeReason?: string;
  /** 多级降级轨迹说明 */
  fallbackTrail?: string[];
  tokenSource?: 'estimated' | 'api' | 'cli' | 'mixed';
  /** 本线程实时累计消耗的总 Token 数量 */
  usedTokens?: number;
  /** 本线程输入 Token 统计 */
  promptTokens?: number;
  /** 本线程输出 Token 统计 */
  completionTokens?: number;
  /** 子任务标题 */
  title: string;
  /** 当前运行状态 */
  status: ThreadStatus;
  /** 任务进度（0-100） */
  progress: number;
  /** 主控下发的详细执行规范 */
  executionSpec: string;
  /** 目标改动文件清单 */
  targetFiles: string[];
  /** 关联注入的多模态附件 */
  attachments: Attachment[];
  /** 终端最新单行输出摘要 */
  latestLine: string;
  /** 持久化的完整终端日志快照 */
  logSnapshot: string;
  /** 验收落地回执 */
  receipt?: ExecutionReceipt;
  /** 当前尝试次数（从 1 开始） */
  attempt: number;
  /** 最大允许尝试次数（含返工，默认为 3） */
  maxAttempts: number;
  /** 若触发返工，记录主控给出的纠偏原因 */
  reworkReason?: string;
  /** 分配给该线程的独立 Git Worktree 路径 */
  worktreePath?: string;
  /** 成员的全部进程现在停着（只在暂停期间有，不入库） */
  paused?: boolean;
  /** 从什么时候起停着（毫秒，和 paused 同时有） */
  pausedAt?: number;
  /** 恢复（或暂停后撤回）只成了一部分：有的进程还停着，其余的已经放开。和 paused 不会同时有，不入库 */
  partlyPaused?: PartlyPaused;
  /** 现在这次运行的代号：重试、退回重派、内核重启后都会变；没有进程在跑时没有，不入库 */
  memberRun?: string;
  /** 执行器退出未确认期间的确认状态（确认完成后去掉） */
  exitConfirmation?: ExitConfirmation;
  /** 创建时间戳（毫秒） */
  createdAt: number;
  /** 最后更新时间戳（毫秒） */
  updatedAt: number;
}

/** A bounded main-timeline window. ids are chronological, excluding extra pinned cards. */
export interface TimelinePage {
  ids: string[];
  start: number;
  total: number;
  versions: Record<string, string>;
}

export interface TimelineSnapshot {
  sessionId: string;
  messages: ChatMessage[];
  history: TimelinePage;
}

export interface TimelineResume {
  end?: string;
  known: Record<string, string>;
}

export const TIMELINE_SIZE = 100;

export function isTimelineNoise(content: string): boolean {
  return content.includes('未通过质检') || /触发第\s*\d+\s*次返工/.test(content);
}

/** Session aggregate; legacy clients still receive the unpaged timeline. */
export interface SessionDetail {
  /** Present only when the client opted into windowed history. */
  history?: TimelinePage;
  /** 会话摘要 */
  session: SessionSummary;
  /** 会话消息时间轴 */
  messages: ChatMessage[];
  /** 会话关联的所有子任务线程 */
  threads: ThreadNode[];
  /** 当前工作区关联的长期记忆 */
  memories: ProjectMemory[];
}

/**
 * 前端启动全量初始化载荷
 */
export interface BootstrapPayload {
  /** 当前激活会话的完整详情 */
  activeSession: SessionDetail;
  /** 历史会话摘要列表 */
  sessions: SessionSummary[];
  /** 所有已注册/扫描到的智能体状态 */
  agents: AgentInfo[];
  /** CLI 招聘商店列表与安装状态 */
  cliStore: CliStoreItem[];
  /** Skill 技能库列表 */
  skills: SkillItem[];
  /** 第三方模型服务商列表 */
  providers: ProviderConfig[];
  /** 自定义 API 虚拟群成员列表 */
  customAgents: CustomAgentConfig[];
  /** 当前工作区项目记忆列表 */
  memories: ProjectMemory[];
  /** 当前工作区根目录路径 */
  workspacePath: string;
  /** 成本感知分层模型路由策略配置 */
  routingPolicy?: ModelRoutingPolicy;
  /** 当前四层路由候选池实时摘要 */
  routingPool?: RoutingPoolSummary;
}

/**
 * 服务端推送至前端的 WebSocket 事件联合类型
 */
export type WsServerEvent =
  | { type: 'SESSION_RESUMED'; sessionId: string; detail: SessionDetail | null; order?: string[] }
  | { type: 'THREAD_HANDOFF'; sessionId: string; runId: string; fromThreadId: string; toThreadId: string; timestamp: number }
  | { type: 'BATCH_REVIEW_UPDATED'; sessionId: string; runId: string; status: 'REVIEWING' | 'PASSED' | 'FAILED' | 'NEEDS_REWORK'; reason?: string; timestamp: number }
  | { type: 'SESSION_UPDATED'; session: SessionSummary }
  | { type: 'MESSAGE_ADDED'; message: ChatMessage }
  | { type: 'MESSAGE_UPDATED'; message: ChatMessage }
  | {
      type: 'MESSAGE_STREAM_DELTA';
      sessionId: string;
      messageId: string;
      delta: string;
      content?: string;
      timestamp: number;
    }
  | { type: 'THREAD_UPDATED'; thread: ThreadNode }
  /**
   * What became of a line for a member (`inputId` of POST /api/threads/{id}/intervene) whose sender had been told that nobody
   * knows yet, or had gone. `code` and `error` are what the answer would have said; both missing for `handed-over`. Sent once
   * to every socket; not replayed. Rust kernel only.
   */
  | {
      type: 'THREAD_INPUT_SETTLED';
      sessionId: string;
      threadId: string;
      inputId: string;
      outcome: 'handed-over' | 'not-typed' | 'unconfirmed';
      code?: string;
      error?: string;
    }
  | {
      type: 'PTY_DATA';
      threadId: string;
      sessionId: string;
      data: string;
      reset?: boolean;
      timestamp: number;
    }
  | { type: 'CLI_INSTALL_PROGRESS'; payload: CliInstallProgress }
  | { type: 'AGENTS_UPDATED'; agents: AgentInfo[]; cliStore: CliStoreItem[] }
  | { type: 'MEMORY_ADDED'; memory: ProjectMemory }
  | { type: 'SKILLS_UPDATED'; skills: SkillItem[] }
  | { type: 'PROVIDERS_UPDATED'; providers: ProviderConfig[]; customAgents: CustomAgentConfig[] }
  | { type: 'ROUTING_POLICY_UPDATED'; policy: ModelRoutingPolicy; pool: RoutingPoolSummary }
  | { type: 'ERROR'; message: string; sessionId?: string }
  /** Small-world events (world.ts); only the Rust kernel sends them. Clients ignore event types they do not know. */
  | WorldServerEvent
  /** Local folder projects (local-projects.ts). */
  | LocalProjectServerEvent
  | LocalCopyProgressEvent
  /** The organization (org.ts). */
  | OrgServerEvent
  /** Scheduled tasks (schedule.ts). */
  | ScheduleServerEvent
  /** Leftover member work-tree list changed (worktree-leftovers.ts). */
  | WorktreeLeftoversServerEvent;

/**
 * 前端发送至服务端的 WebSocket 指令联合类型
 */
export type WsClientEvent =
  | { type: 'SUBSCRIBE_SESSION'; sessionId: string; resume?: boolean; timeline?: TimelineResume }
  | { type: 'PTY_INPUT'; threadId: string; data: string }
  | { type: 'PTY_RESIZE'; threadId: string; cols: number; rows: number };

// ============================================================================
// REST API DTO 请求与响应契约
// ============================================================================

/**
 * 创建新会话请求参数
 */
export interface CreateSessionRequest {
  /** 会话标题（可选，默认自动生成） */
  title?: string;
  /** 绑定的本地工作区路径（可选，默认使用内核当前工作目录） */
  workspacePath?: string;
  /** 初始皇冠主控智能体 ID */
  supervisorAgentId?: string;
  /** 是否开启两阶段方案确认 */
  requirePlanApproval?: boolean;
}

/**
 * 新增或编辑项目长期记忆请求参数
 */
export interface UpsertMemoryRequest {
  /** 若提供则更新指定记忆条目，否则新建 */
  id?: string;
  /** 所属工作区路径 */
  workspacePath: string;
  /** 记忆正文摘要 */
  ruleSummary: string;
  /** 记忆分类 */
  category?: ProjectMemoryCategory;
  /** 是否置顶 */
  pinned?: boolean;
}

/**
 * 更新会话配置请求参数
 */
export interface UpdateSessionRequest {
  /** 更新后的会话标题 */
  title?: string;
  /** 更新后的工作区路径 */
  workspacePath?: string;
  /** 切换后的皇冠主控智能体 ID */
  supervisorAgentId?: string;
  /** 切换方案确认模式 */
  requirePlanApproval?: boolean;
}

/**
 * 发送群聊指令请求参数
 */
export interface SendMessageRequest {
  /** 用户文本指令 */
  content: string;
  /** 本次消息附带的已上传附件 ID 列表 */
  attachmentIds?: string[];
  /** @ 点名直通指定的目标智能体 ID */
  targetAgentId?: string;
  /** 显式指定的 /skill:技能名 */
  skillName?: string;
  /** 本轮指令临时跳过前置技能自动注入 */
  disablePrerequisites?: boolean;
  /** 思考强度模式（默认 auto 自适应，也可手动锁定 low/medium/high） */
  thinkingMode?: ThinkingMode;
  /** 只对“确认方案”这类话有用：待确认的那张卡片的 `PlanCardShown.digest`，原样带回。没有它，打字不能批准方案 */
  shown?: string;
}

/** 批准或写回被拒绝的错误码：用户点头的内容已经不是现在的内容 / 请求没说明用户看到的是什么。两种都什么也没做 */
export const SHOWN_ERROR_CODES = ['SHOWN_CHANGED', 'SHOWN_MISSING'] as const;

/** 待确认的方案卡片除方案本身以外要告诉用户的，和批准时要原样带回的摘要（GET /api/sessions/{id}/plan/{planId}/card） */
export interface PlanCardShown {
  /** 内核算的“所见摘要”。界面不解释、不自己拼，只在批准时带回 */
  digest: string;
  /** 与 `LocalFolderInspection.kind` 相同 */
  kind: 'git' | 'localFolder' | 'unsupported';
  /** 登记过的本地文件夹项目 */
  project: { id: string; path: string } | null;
  volume: { writeBack: import('./local-projects.js').LocalWriteBack; fileSystem: string | null };
  /** 派工试算用的并行上限，和摘要来自同一次读取 */
  cost: { workerConcurrency: number };
  /**
   * 每个任务（按任务 ID）谁来做、用什么模型：第一个先做，后面的是后备。批准只对这份清单有效，
   * 内核不会派给清单以外的成员或模型；清单里的都不可用时，任务停下来等用户再点头。卡片上选的已经不成立时是 null
   */
  routes: Record<string, import('./recovery.js').LineupEntry[]> | null;
  /** 现在的职位限制不让派的任务，点头之前就说。限制没有生效时是 null，两个清单都空是没有拦住的 */
  limits: PlanLimits | null;
}

/** 方案里被职位限制拦下的任务。有任何一条，批准就会被 409 拒绝（ORG_ASSIGNMENT_REFUSED / ORG_NO_WORKERS），什么也不做 */
export interface PlanLimits {
  /** 用户指定的成员不能接的任务，每个任务一条 */
  refused: import('./org.js').OrgAssignmentRefusal[];
  /** 没有指定成员，而谁都不能接的任务（包括组织架构读不出来）。主控不会自己顶上 */
  nobody: { taskId: string; message: string }[];
}

/**
 * 确认方案并派发执行请求参数
 */
export interface PlanApproveRequest {
  /** 用户点头时卡片的 `PlanCardShown.digest`，原样带回。没有它，或者和现在的内容对不上，都不批准 */
  shown?: string;
  teamChoice?: import('./team.js').TeamChoice;
  dispatchSelection?: import('./dispatch.js').DispatchSelection;
  /** 可选的乐观并发校验，旧客户端按独立方案 ID 确认 */
  revisionCount?: number;
  /** 待确认的方案 ID */
  planId: string;
  /** 对应的消息卡片 ID */
  messageId?: string;
  /** 用户可选编辑后的子任务清单 */
  editedTasks?: ProposedTask[];
}

/**
 * 针对方案提出修改意见请求参数
 */
export interface PlanReviseRequest {
  /** 待修订的方案 ID */
  planId: string;
  /** 对应的消息卡片 ID */
  messageId?: string;
  /** 用户修改反馈意见 */
  feedback: string;
}

/**
 * 取消方案请求参数
 */
export interface PlanCancelRequest {
  /** 待取消的方案 ID */
  planId: string;
  /** 对应的消息卡片 ID */
  messageId?: string;
  /** 取消原因说明 */
  reason?: string;
}

/**
 * 对运行中线程进行人工干预请求参数
 */
export interface InterveneThreadRequest {
  /** 干预动作类型 */
  action: 'pause' | 'resume' | 'input' | 'abort' | 'retry';
  /** 当 action 为 input 时，注入终端或对话的纠偏文本 */
  input?: string;
  /** 只用于 input：这一句的编号（1 到 64 个字母、数字或连字符）。没等到回音时用同一个编号再发，成员只会收到一次 */
  inputId?: string;
  /** 只用于 input：发送时看到的 `ThreadNode.memberRun`（当时没有就不填）。带编号时，现在的运行不是它就不打字，答 THREAD_RUN_CHANGED */
  memberRun?: string;
}

/** 干预成功后的回答，字段随动作而定 */
export interface InterveneThreadResponse {
  ok: true;
  /** 只用于 input：已经交到成员的进程手里 */
  delivery?: 'handed-over';
  /** 这个编号之前已经交到过，这次没有再打字 */
  repeated?: true;
  /** 只用于 input：拿到它的那次运行；和 `thread.memberRun` 不同时，现在这次运行没有收到 */
  memberRun?: string;
  /** 动作之后的线程 */
  thread?: ThreadNode;
}

/**
 * 新增或更新 Skill 技能请求参数
 */
export interface UpsertSkillRequest {
  /** 若提供则更新指定 Skill，否则新建 */
  id?: string;
  /** 磁盘 Markdown 文件名 */
  filename?: string;
  /** 技能名称 */
  name: string;
  /** 技能描述 */
  description?: string;
  /** 触发关键词列表 */
  triggers?: string[];
  /** 完整 Markdown 技能正文 */
  content: string;
  /** 是否启用 */
  enabled?: boolean;
  /** 是否设为前置技能 */
  isPrerequisite?: boolean;
  /** 前置技能作用域（both / supervisor / worker） */
  prerequisiteScope?: PrerequisiteScope;
}

/**
 * 导入本地 Markdown Skill 文件请求参数
 */
export interface ImportSkillRequest {
  /** 原始文件名（如 spec.md） */
  filename: string;
  /** Markdown 文件文本内容 */
  content: string;
  /** 导入后是否默认启用 */
  enabled?: boolean;
  /** 是否设为前置技能 */
  isPrerequisite?: boolean;
  /** 前置技能作用域（both / supervisor / worker） */
  prerequisiteScope?: PrerequisiteScope;
}

/**
 * 新增或更新第三方模型服务商请求参数
 */
export interface UpsertProviderRequest {
  /** 若提供则更新指定服务商，否则新建 */
  id?: string;
  /** 服务商名称 */
  name: string;
  /** 协议类型 */
  type: ProviderType;
  /** API Base URL */
  baseUrl: string;
  /** API Key（编辑时若未更改可传空或脱敏占位，由服务端处理） */
  apiKey: string;
  /** 模型 ID 列表 */
  models?: string[];
  /** 默认选中的模型 ID */
  selectedModel?: string;
}

/**
 * 创建或更新自定义 API 虚拟群成员请求参数
 */
export interface CreateCustomAgentRequest {
  /** 若提供则更新指定成员，否则新建 */
  id?: string;
  /** 成员内部名称 */
  name: string;
  /** 成员展示名称 */
  displayName: string;
  /** 关联服务商 ID */
  providerId: string;
  /** 关联模型 ID */
  modelId: string;
  /** 角色系统提示词 */
  systemPrompt?: string;
  /** 角色职责标签 */
  roleTag?: string;
}

/**
 * 第三方服务商连通性与模型拉取测试请求参数
 */
export interface TestProviderRequest {
  /** 可选已存在的服务商 ID（用于复用已保存 Key） */
  providerId?: string;
  /** 协议类型 */
  type: ProviderType;
  /** API Base URL */
  baseUrl: string;
  /** API Key */
  apiKey: string;
  /** 指定测试的模型 ID（可选） */
  modelId?: string;
}

/**
 * 第三方服务商连通性与模型拉取测试结果
 */
export interface TestProviderResult {
  /** 是否连通成功 */
  ok: boolean;
  /** 请求延迟（毫秒） */
  latencyMs?: number;
  /** 探测到的可用模型列表 */
  models?: string[];
  /** 人类可读状态说明 */
  message: string;
  /** 失败时的详细错误原因 */
  error?: string;
}

/**
 * 附件上传响应载荷
 */
export interface UploadAttachmentResponse {
  /** 新建的附件元数据 */
  attachment: Attachment;
}

/**
 * 触发本地 CLI 扫描响应载荷
 */
export interface ScanAgentsResponse {
  /** 扫描后的完整智能体列表 */
  agents: AgentInfo[];
  /** CLI 商店最新安装状态 */
  cliStore: CliStoreItem[];
}

/**
 * 一键安装 CLI 工具请求参数
 */
export interface InstallCliRequest {
  /** 目标 CLI 工具 ID */
  cliId: string;
}

/**
 * 通用 HTTP 错误响应载荷
 */
export interface ApiErrorResponse {
  /** 错误摘要信息 */
  error: string;
  /** 可选机器可读错误码 */
  code?: string;
  /** 可选详细堆栈或上下文 */
  details?: string;
}

/** What one member left in a work tree of a conversation, in words. */
export interface LeftByMember {
  /** The folder of the work tree: the member's thread, or `<thread>-r2` when that was taken. */
  thread: string;
  /** Empty when no thread of the conversation is known for the folder. */
  name: string;
  title: string;
  path: string;
  /** Lost with the folder. When not all of it was seen (`whole`), what was seen that is nowhere else; the folder stays. */
  goes: string[];
  /** What the kernel could not tell; goes with the folder too, so there may be more to lose. */
  unclear: string[];
  /** Still there afterwards; the words say where. The member's branch is always among it when the project is known. */
  stays: string[];
  /** false: not all of it was seen, so there may be more that is nowhere else, and the folder is not deleted. */
  whole: boolean;
}

/** `409 SESSION_HAS_WORK` of `DELETE /api/sessions/{id}`: nothing was deleted; `?discard=<seen>` agrees to losing exactly this. */
export interface SessionHasWork {
  error: string;
  code: 'SESSION_HAS_WORK';
  /** Digest of what is told here. */
  seen: string;
  /** The request agreed to something else: it changed since. */
  changed: boolean;
  members: LeftByMember[];
}

export interface DeleteSessionResponse {
  ok: true;
  /** What of the members is still there, and where: their branches always, and the folders that are not deleted. */
  stays: string[];
}

/**
 * 更新成本感知分层路由与手工兜底模型配置请求参数
 */
export interface UpdateModelRoutingPolicyRequest {
  enabled?: boolean;
  supervisorUseBestThinking?: boolean;
  preferFreeForWorkers?: boolean;
  fallbackToCheapForWorkers?: boolean;
  /** 判定当前模型额度耗尽的剩余百分比阈值（无限额模式默认忽略） */
  exhaustedThresholdPercent?: number;
  /** 单模型 Token 用量切流上限（0 表示无限额，>0 时超限自动降级） */
  maxTokensPerModel?: number;
  /** 是否仅在本地已安装 CLI 工具间调度子任务（不自动混入第三方 API 中转服务商） */
  workerCliOnly?: boolean;
  /** 子 Agent 单任务超时保护秒数（0 表示不限时，>0 范围建议 30~7200 秒） */
  planningTimeoutSeconds?: PlanningTimeouts;
  workerTimeoutSeconds?: number;
  /** 最大并行子 Agent 数量（范围 1–6） */
  workerConcurrency?: number;
  /** 按工作区显式批准的自动验证脚本 */
  cliReviewByWorkspace?: Record<string, boolean>;
  approvedVerificationChecksByWorkspace?: Record<string, Array<'test' | 'typecheck' | 'build'>>;
  supervisorPreferredModel?: string;
  /** 皇冠主控管理者人设（规划与直答的系统提示词） */
  supervisorSystemPrompt?: string;
  /** 主控派发给子 Agent 的统一前置交代话术 */
  workerDispatchPreface?: string;
  manualFallback?: ManualFallbackModel | null;
}

/**
 * 三级降级链路仿真演练请求参数
 */
export interface SimulateRoutingRequest {
  /** 可选临时覆盖策略，用于保存前预览仿真结果 */
  policy?: UpdateModelRoutingPolicyRequest;
}
