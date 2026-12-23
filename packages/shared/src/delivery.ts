/** 交接单允许离线保存。禁止添加工作区、目标原文、命令输出或模型消息。 */
export type DeliveryReason = 'ACTIVE' | 'RETURNED' | 'WORK_INCOMPLETE' | 'CHECK_PERMISSION'
  | 'REVIEW_UNAVAILABLE' | 'REVIEW_NOT_PERMITTED' | 'REVIEW_RANK' | 'MISSING_DEPENDENCY' | 'INCOMPLETE_DIFF' | 'INSUFFICIENT_EVIDENCE'
  | 'REWORK' | 'TARGET_CHANGED' | 'AWAITING_MERGE' | 'MERGED' | 'NO_CODE' | 'INTERRUPTED' | 'CANCELLED';
export interface DeliveryReceipt {
  usage?: import('./accounting.js').CallSummary;
  preflight?: VerificationPlan;
  coverage?: DiffCoverage;
  impact?: ReviewImpact[];
  quality?: QualityReport;
  sessionId: string;
  runId: string;
  revision: number;
  reason: DeliveryReason;
  execution: 'working' | 'returned' | 'incomplete' | 'unknown';
  review: 'waiting' | 'passed' | 'rework' | 'blocked' | 'none';
  integration: 'pending' | 'merged' | 'none';
  completed: number;
  total: number;
  baseline?: string;
  candidate?: string;
  branch?: string;
  target?: string;
  authorized: string[];
  verified: string[];
  canCheck: boolean;
  attention: boolean;
  /** Local folder projects: files of this delivery that the user has changed since the plan was approved. */
  userChanged?: string[];
}

export interface VerificationPlan {
  sha: string;
  manager: string;
  locks: string[];
  scripts: string[];
  lockHash?: string;
  eligible: boolean;
  note: string;
  results?: { name: string; status: 'passed'|'failed'|'missing'|'unknown'; exitCode: number|null }[];
}
export interface DiffBlock { sha: string; index: number; bytes: number; digest: string; files?: number[] }
export interface DiffCoverage {
  sha: string;
  bytes?: number;
  files: { name: string; from?: string; bytes?: number; binary: boolean; removed: boolean }[];
  inventoryComplete: boolean;
  readable: boolean;
  blocks: DiffBlock[];
  expected: number;
  constraints: string[];
}
export interface ReviewImpact {
  sha: string;
  criterion: string;
  label?: string;
  direct: string[];
  downstream: string[];
  threads: string[];
}

/** 仅在本机查看原验收标准、成员和文件；离线导出另做白名单投影。 */
export interface QualityReport {
  sha: string;
  reviewer: string;
  round: number;
  state: 'passed' | 'conflict' | 'incomplete' | 'rework' | 'unchecked';
  rows: {id:string; owner:string; label:string; diff:boolean; checks:string[];
    status:'passed'|'missing'|'cited'|'rework'}[];
  tasks: {id:string; member:string; commit:string; files:string[]; fileCount:number|null;
    downstream:string[]; threads:string[]; attempts:number; directRework:boolean; repeatedForDependency:boolean}[];
}
