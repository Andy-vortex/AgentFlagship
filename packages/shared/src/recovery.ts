/** 一个任务可以由谁、用什么模型来做。清单按顺序：前一个在忙或不可用才轮到后一个 */
export interface LineupEntry {
  agentId: string;
  agentName: string;
  targetKind: 'cli' | 'api';
  providerId?: string;
  /** 会告诉工具（或向服务商请求）用的模型和它的档位，以后不会再换；`ownDefault` 时没有 */
  modelId?: string;
  /** 这次的思考档用 `modelId` 换掉的那个模型：成员设置里选的是它 */
  insteadOf?: string;
  tier?: import('./model-routing.js').ModelTier;
  /** 用工具自己的默认模型，内核不知道是哪个 */
  ownDefault?: true;
  /** 主控：只在没有别的成员时才自己做 */
  onlyAlone?: true;
  /** 你指定的成员现在不能用：任务会等它，不换人 */
  waits?: true;
}
/** 预览只携带核对摘要。客户端不能提交新的执行指令、路径或路由策略。 */
/** `overwrite`：仅本地文件夹，逐个冲突文件表态（用成员的版本或保留我的版本），一次定完。 */
export type RecoveryAction = 'prepare' | 'resume' | 'publish' | 'overwrite' | 'end' | 'reassign' | 'dismiss';
export interface OverwriteDecision {
  path: string;
  choice: 'useMember' | 'keepMine';
  /** `choice` 为 `'useMember'` 时必填：来自 `conflict-content` 接口的 64 位小写十六进制 SHA-256 凭据；`'keepMine'` 时不得携带。 */
  seen?: string;
}
export interface RecoveryRequest {
  action: RecoveryAction;
  revision: number;
  expectedSha: string;
  idempotencyKey: string;
  taskId?: string;
  agentId?: string;
  /**
   * 写回文件夹或 Git 项目有职位提示时的 `publish` / `overwrite`、以及继续（`resume`）时必须带
   * `RecoveryPreview.shown`（续做带 `continues.shown`），改派（`reassign`）时必须带所选成员那一项的 `shown`，原样带回。
   */
  shown?: string;
  /** `action === 'overwrite'` 时必填：与当前冲突名单逐字节一一对应的逐文件表态。 */
  decisions?: OverwriteDecision[];
}
export interface RecoveryTask {
  id: string;
  title: string;
  status: 'reuse' | 'pending' | 'retry' | 'blocked' | 'waiting' | 'running';
  reason: string;
  agentId: string;
  attempts: number;
  remaining: number;
  /** 说不准还能启动几次时才有：成员每次都异常退出时的次数、一次都不异常退出时的次数。没有这一项时，`remaining` 就是准数 */
  remainingRange?: [least: number, most: number];
  sha?: string;
  files: string[];
  worktree?: string;
  diff?: string;
  checkpoint?: { agentId: string; exitCode: number };
  /** 能继续时才有：点了继续以后，这个任务可以由谁、用什么模型来做 */
  routes?: LineupEntry[];
  /** 和上次点头的清单不一样时才有：上次点头的那份 */
  agreed?: LineupEntry[];
}
export interface RecoverySuggestion {
  kind: 'exit' | 'offline' | 'dependency' | 'evidence';
  reason: string;
  taskId?: string;
  affected: string[];
  preserved: string[];
  /**
   * `routes`：改派给这个成员以后会用的模型。`shown`：点了改派要带回的摘要。
   * `remaining`：这个成员还能做几次；没有这一项就是任务自己的 `remaining`
   */
  alternatives: {id: string; name: string; routes: LineupEntry[]; shown: string; remaining?: number}[];
  /** 能做、但职位不让接手的成员，和要给用户看的原因。只在职位限制生效、而且真有这样的成员时才有 */
  refused?: {id: string; name: string; message: string}[];
}
/** 停在 CHECK_PERMISSION 等用户确认工作区命令时才有：列出基底提交上的命令与当前状态，不新增同意按钮。 */
export interface RecoveryCommandConsent {
  status: import('./consent.js').WorkspaceCommandStatus;
  source: string;
  origin: string;
  commands: import('./consent.js').WorkspaceCommand[];
}

export interface RecoveryPreview {
  sessionId: string;
  workspace: string;
  runId: string;
  goal: string;
  phase: string;
  revision: number;
  expectedSha: string;
  candidateBranch?: string;
  reason: string;
  tasks: RecoveryTask[];
  actions: RecoveryAction[];
  suggestion?: RecoverySuggestion;
  /** 只在本地文件夹项目上出现：`publish` 是写回用户的文件夹。 */
  targetKind?: 'localFolder';
  writeBack?: import('./delivery.js').WriteBack;
  /** 能写回文件夹、能继续，或 Git 项目有职位提示（`positionNotice`）时才有：内核算的“所见摘要”，确认时原样带回。 */
  shown?: string;
  /** 有成员因为账号的用量或付款问题停下时才有：交付可能没做完，点合入或写回之前要让用户看到的整句说明。 */
  unfinished?: string;
  /** 职位限制生效且现在已不许改其中文件时才有：完整越界文件名单和原因，点合入或写回前的确认框里会全部列出并算进 `shown`。 */
  positionNotice?: { taskId: string; files: string[]; reason: string }[];
  /**
   * 能“续做”时才有：`resume` 会从现在这份交付往下，把 `tasks` 里的任务各重做最多一次、复核一次，其余保留。
   * 没有得到复核通过的新交付时，这一轮回到点之前的样子，只少了用掉的次数；做出来的东西留着，在哪里写在消息和 `reason` 里。
   * 用户自己停止（整轮或其中一个任务）会结束这一轮：原来那份和做到一半的都留着，在哪里写在消息里。
   * 点它要带回的是这里的 `shown`，不是外层的。
   */
  continues?: { tasks: string[]; shown: string };
  /** 停在 CHECK_PERMISSION 等用户确认工作区命令时才有：列出基底提交上的命令与当前状态。 */
  commandConsent?: RecoveryCommandConsent;
}
