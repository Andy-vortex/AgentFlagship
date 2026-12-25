/** 预览只携带核对摘要。客户端不能提交新的执行指令、路径或路由策略。 */
/** `overwrite`：仅本地文件夹，用成员的版本换下冲突的文件，用户的版本先存一份。 */
export type RecoveryAction = 'prepare' | 'resume' | 'publish' | 'overwrite' | 'end' | 'reassign' | 'dismiss';
export interface RecoveryRequest {
  action: RecoveryAction;
  revision: number;
  expectedSha: string;
  idempotencyKey: string;
  taskId?: string;
  agentId?: string;
  /** 写回文件夹（`publish` / `overwrite`）时必须带：`RecoveryPreview.shown`，原样带回。 */
  shown?: string;
}
export interface RecoveryTask {
  id: string;
  title: string;
  status: 'reuse' | 'pending' | 'retry' | 'blocked' | 'waiting' | 'running';
  reason: string;
  agentId: string;
  attempts: number;
  remaining: number;
  sha?: string;
  files: string[];
  worktree?: string;
  diff?: string;
  checkpoint?: { agentId: string; exitCode: number };
}
export interface RecoverySuggestion {
  kind: 'exit' | 'offline' | 'dependency' | 'evidence';
  reason: string;
  taskId?: string;
  affected: string[];
  preserved: string[];
  alternatives: {id: string; name: string}[];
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
  /** 能写回文件夹时才有：内核算的“所见摘要”，确认写回时原样带回。 */
  shown?: string;
}
