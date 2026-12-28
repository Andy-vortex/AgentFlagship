import type { ThinkingLevel } from './complexity.js';
import type { PartlyPaused } from './protocol.js';

/**
 * 智能体类型：本地 CLI 工具或第三方 API 模型角色
 */
export type AgentKind = 'cli' | 'api';

/**
 * 智能体实时运行状态
 */
export type AgentStatus =
  | 'IDLE'
  | 'PLANNING'
  | 'AWAITING_PLAN_APPROVAL'
  /** No plan waits, only a due sentence nobody began (planPayload.heldTurn). */
  | 'AWAITING_TURN_START'
  | 'RUNNING'
  | 'REWORKING'
  | 'OFFLINE';

/**
 * 智能体模型额度数据来源
 */
export type AgentQuotaSource =
  | 'live-api'
  | 'rate-limit-header'
  | 'cli-config'
  | 'pty-parsed'
  | 'session-budget';

/**
 * 智能体当前使用的模型与剩余额度遥测快照
 */
export interface AgentModelQuota {
  /** 当前使用的底层模型标识（例如 claude-sonnet-4-20250514 / gpt-4o） */
  modelId: string;
  /** 是否为无限额按量实时计量模式（默认 true，不展示固定剩余百分比） */
  unlimited?: boolean;
  /** 剩余额度百分比（仅当真实余额接口返回时可选存在） */
  remainingPercent?: number;
  /** 剩余可用 Token 数量 */
  remainingTokens?: number;
  /** 模型上下文/限流/预算 Token 上限 */
  limitTokens?: number;
  /** 当前会话累计消耗 Token 数量 */
  usedTokens?: number;
  /** 输入消耗 Token 统计 */
  promptTokens?: number;
  /** 输出消耗 Token 统计 */
  completionTokens?: number;
  /** 面向 UI 展示的简明剩余额度文案（如 84% / $12.40 / 182k） */
  remainingLabel?: string;
  /** 限流重置时间戳（毫秒） */
  resetAt?: number;
  /** 最近一次动态调度匹配的思考强度档位 */
  thinkingLevel?: ThinkingLevel;
  /** 遥测数据来源 */
  source: AgentQuotaSource;
  /** 最近更新时间戳（毫秒） */
  updatedAt: number;
}

/**
 * 办公室内可调度的智能体信息
 */
export interface AgentInfo {
  /** 智能体唯一标识 */
  id: string;
  /** 智能体内部标识名称 */
  name: string;
  /** 界面展示名称 */
  displayName: string;
  /** 智能体类型（CLI 工具或 API 模型） */
  kind: AgentKind;
  /** 本地是否已安装或 API 是否已就绪 */
  installed: boolean;
  /** CLI 可执行文件绝对路径 */
  executablePath?: string;
  /** 已探测到的版本号 */
  version?: string;
  /** 关联的服务商配置 ID（仅 API 类型） */
  providerId?: string;
  /** 当前使用或绑定的底层模型 ID（CLI 与 API 通用） */
  modelId?: string;
  /** 派任务时会告诉它的模型；CLI 没有这一项就是用它自己的默认模型，内核不知道是哪个；API 成员没有就是 modelId */
  taskModel?: string;
  /** 当前模型使用量与剩余额度实时遥测 */
  quota?: AgentModelQuota;
  /** 当前运行状态 */
  status: AgentStatus;
  /** 是否为当前选中的皇冠主控 */
  isSupervisor: boolean;
  /** 当前任务整体进度（0-100） */
  progress: number;
  /** 正在执行的任务标题 */
  currentTaskTitle?: string;
  /** 这个任务被用户暂停着（不在暂停时没有这一项） */
  currentTaskPaused?: boolean;
  /** 这个任务只有一部分停着（和 currentTaskPaused 不会同时有；内容同线程的 partlyPaused） */
  currentTaskPartlyPaused?: PartlyPaused;
  /** 角色标签（如架构师、测试工程师等） */
  roleTag?: string;
  /** 对应的 npm/pip 包名（仅 CLI 类型） */
  cliPackage?: string;
}

/**
 * 多模态附件分类
 */
export type AttachmentKind = 'document' | 'image' | 'code';

/**
 * 上传至会话的多模态附件元数据
 */
export interface Attachment {
  /** 附件唯一标识 */
  id: string;
  /** 所属会话 ID */
  sessionId: string;
  /** 磁盘存储文件名 */
  filename: string;
  /** 原始上传文件名 */
  originalName: string;
  /** MIME 类型 */
  mimeType: string;
  /** 文件字节大小 */
  size: number;
  /** 附件分类 */
  kind: AttachmentKind;
  /** 本机磁盘绝对路径 */
  localPath: string;
  /** 前端可访问的 HTTP 预览路径 */
  url: string;
  /** 文本摘要或截断预览内容 */
  previewText?: string;
  /** 创建时间戳（毫秒） */
  createdAt: number;
}

/**
 * 前置技能生效作用域：主控规划 / 子 Agent 执行 / 全链路
 */
export type PrerequisiteScope = 'both' | 'supervisor' | 'worker';

/**
 * 本地 Skill 技能库条目（对应 ~/.agenthub/skills/*.md 或工作区 .agenthub/skills/*.md）
 */
export interface SkillItem {
  /** 技能唯一标识 */
  id: string;
  /** 对应 Markdown 文件名 */
  filename: string;
  /** 技能名称 */
  name: string;
  /** 技能用途描述 */
  description: string;
  /** 自动匹配的触发关键词列表 */
  triggers: string[];
  /** Skill 完整 Markdown 正文 */
  content: string;
  /** 是否启用该技能 */
  enabled: boolean;
  /** 是否为前置技能（工程任务规划与派发前自动优先挂载，不挤占领域技能匹配槽位） */
  isPrerequisite?: boolean;
  /** 前置技能作用域（仅当 isPrerequisite 为 true 时生效，默认 both） */
  prerequisiteScope?: PrerequisiteScope;
  /** 技能来源（全局 ~/.agenthub/skills 或当前工作区 .agenthub/skills） */
  source?: 'global' | 'workspace';
  /** 最后更新时间戳（毫秒） */
  updatedAt: number;
}

/**
 * 第三方模型服务商协议类型
 */
export type ProviderType = 'openai-compatible' | 'anthropic';

/**
 * 第三方模型服务商配置
 */
export interface ProviderConfig {
  /** 服务商唯一标识 */
  id: string;
  /** 服务商显示名称 */
  name: string;
  /** API 兼容协议类型 */
  type: ProviderType;
  /** 接口基础地址 */
  baseUrl: string;
  /** 原始 API Key（服务端存储，向前端返回时可脱敏或配合 maskedApiKey 使用） */
  apiKey: string;
  /** 脱敏展示用的 API Key */
  maskedApiKey?: string;
  /** 已拉取或配置的可用模型列表 */
  models: string[];
  /** 默认选中的模型 ID */
  selectedModel?: string;
  /** 是否已通过连通性校验 */
  isVerified: boolean;
  /** 最后更新时间戳（毫秒） */
  updatedAt: number;
}

/**
 * 基于第三方服务商创建的自定义 API 虚拟群成员配置
 */
export interface CustomAgentConfig {
  /** 自定义智能体唯一标识 */
  id: string;
  /** 内部名称（用于 @ 点名匹配） */
  name: string;
  /** 界面展示名称 */
  displayName: string;
  /** 绑定的服务商 ID */
  providerId: string;
  /** 绑定的模型 ID */
  modelId: string;
  /** 专属系统提示词 */
  systemPrompt?: string;
  /** 角色职责标签 */
  roleTag?: string;
  /** 创建时间戳（毫秒） */
  createdAt: number;
}

/**
 * CLI 招聘商店条目定义与本地安装状态
 */
export interface CliStoreItem {
  scannedAt?: number;
  /** CLI 工具唯一标识 */
  id: string;
  /** 工具名称 */
  name: string;
  /** 界面展示名称 */
  displayName: string;
  /** 软件包名称 */
  packageName: string;
  /** 安装命令 */
  installCommand: string;
  /** in-app：确认后由应用通过包管理器安装；manual：需用户复制命令到自己的终端执行 */
  installMode?: 'in-app' | 'manual';
  /** manual 时说明原因 */
  installNote?: string;
  /** 本地可执行二进制名 */
  binaryName: string;
  /** 工具说明 */
  description: string;
  /** 本机是否已安装 */
  installed: boolean;
  /** 已探测到的本机路径 */
  executablePath?: string;
  /** 已探测到的版本信息 */
  version?: string;
  /** 是否正在安装中 */
  installing?: boolean;
  /** 当前安装进度百分比（0-100） */
  installProgress?: number;
}

/**
 * CLI 一键安装实时进度事件载荷
 */
export interface CliInstallProgress {
  /** 目标 CLI ID */
  cliId: string;
  /** 安装阶段状态 */
  status: 'STARTING' | 'INSTALLING' | 'COMPLETED' | 'FAILED';
  /** 安装进度百分比（0-100） */
  progress: number;
  /** 最新终端日志行 */
  logLine: string;
  /** 安装成功后的可执行文件路径 */
  executablePath?: string;
  /** 安装失败时的错误信息 */
  error?: string;
}

/**
 * 会话全局方案执行状态
 */
export type PlanStatus =
  | 'IDLE'
  | 'PLANNING'
  | 'AWAITING_PLAN_APPROVAL'
  /** No plan waits, only a due sentence nobody began (planPayload.heldTurn). */
  | 'AWAITING_TURN_START'
  | 'EXECUTING'
  | 'COMPLETED';

/**
 * 历史会话摘要信息
 */
export interface SessionSummary {
  /** 会话唯一标识 */
  id: string;
  /** 会话标题 */
  title: string;
  /** 绑定的本地工作区路径 */
  workspacePath: string;
  /** 当前皇冠主控智能体 ID */
  supervisorAgentId: string;
  /** 是否开启两阶段方案确认门禁 */
  requirePlanApproval: boolean;
  /** 当前方案执行状态 */
  planStatus: PlanStatus;
  /** 会话全局完成度（0-100） */
  progress: number;
  /** 超长会话早期对话的持久化滚动摘要（前情提要） */
  rollingSummary?: string;
  /** 已被纳入 rollingSummary 的历史消息条数 */
  summarizedCount?: number;
  /** 创建时间戳（毫秒） */
  createdAt: number;
  /** 更新时间戳（毫秒） */
  updatedAt: number;
}

/**
 * 项目级长期记忆分类：用户偏好 / 架构决策 / 避坑经验 / 通用经验
 */
export type ProjectMemoryCategory = 'preference' | 'architecture' | 'pitfall' | 'experience';

/**
 * 项目级长期经验记忆条目
 */
export interface ProjectMemory {
  /** 记忆条目唯一标识 */
  id: string;
  /** 关联的工作区路径 */
  workspacePath: string;
  /** 提炼后的项目规范或经验摘要 */
  ruleSummary: string;
  /** 记忆分类（默认 experience） */
  category?: ProjectMemoryCategory;
  /** 是否置顶（置顶项跨会话强制优先注入） */
  pinned?: boolean;
  /** 最后更新时间戳（毫秒） */
  updatedAt: number;
}

/** Adapter presence is not proof of authentication, quota or a successful task. */
export function supportsWorkspaceRole(id: string) {
  return ['claude','codex','opencode','aider','antigravity','grok','cursor','codebuddy','gemini','qwen','kimi','copilot'].includes(id);
}

export function cliRoles(item: Pick<CliStoreItem,'id'|'installed'|'scannedAt'|'version'>) {
  const worker = supportsWorkspaceRole(item.id);
  const supervisor = item.id === 'claude';
  const reason = !item.scannedAt ? '尚未扫描' : !item.installed ? '未安装' : !worker ? '无专用执行适配'
    : !item.version ? '版本未知' : '角色未独立实测';
  const state = (supported:boolean) => !supported ? '未适配' : !item.scannedAt ? '未知' : !item.installed ? '不可用' : '已适配';
  return {plan:state(supervisor),write:state(worker),check:state(worker),review:state(supervisor),reason};
}
