/**
 * 用户同意：读取其他工具的本机配置、执行工作区里写好的命令。
 * 两类都默认不同意；内核只有在对应记录存在时才会读取或执行。
 */

/** 可读取的其他工具配置来源（每个来源单独同意）。 */
export type ExternalSourceId =
  | 'claude'
  | 'codex'
  | 'opencode'
  | 'aider'
  | 'antigravity'
  | 'grok'
  | 'cursor'
  | 'codebuddy'
  | 'gemini'
  | 'qwen'
  | 'copilot'
  | 'kimi'
  | 'cc-switch';

export interface ExternalSourceInfo {
  id: ExternalSourceId;
  name: string;
  /** 本机上会被打开的文件（已展开为绝对路径） */
  paths: string[];
  /** 会从中取用什么，面向用户的中文说明 */
  reads: string;
  /** 文件里是否可能取用密钥 */
  includesSecrets: boolean;
  granted: boolean;
  grantedAt?: number;
}

export interface SetExternalSourceConsentRequest {
  granted: boolean;
}

export interface WorkspaceCommand {
  /** 命令在配置里的名字，例如 package.json 的脚本名 */
  name: string;
  /** 将要执行的原文 */
  command: string;
}

export type WorkspaceCommandStatus = 'pending' | 'approved' | 'refused';

export interface WorkspaceCommandRequest {
  id: string;
  workspaceKey: string;
  /** 命令来自哪个文件，例如 package.json */
  source: string;
  /** 面向用户的出处说明，例如 “package.json（提交 1a2b3c4d5e6f）” */
  origin: string;
  commands: WorkspaceCommand[];
  /** 工作区与命令内容的哈希；内容变了就是另一条记录，需要重新确认 */
  contentHash: string;
  status: WorkspaceCommandStatus;
  createdAt: number;
  decidedAt?: number;
}

export interface DecideWorkspaceCommandsRequest {
  decision: 'approve' | 'refuse';
  /** 必须与界面展示的那一份一致，防止确认的不是看到的命令 */
  contentHash: string;
}
