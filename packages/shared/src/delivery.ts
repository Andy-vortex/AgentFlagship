/** 交接单允许离线保存。禁止添加工作区、目标原文、命令输出或模型消息。 */
export type DeliveryReason = 'ACTIVE' | 'RETURNED' | 'WORK_INCOMPLETE' | 'CHECK_PERMISSION'
  | 'REVIEW_UNAVAILABLE' | 'REVIEW_NOT_PERMITTED' | 'REVIEW_RANK' | 'MISSING_DEPENDENCY' | 'INCOMPLETE_DIFF' | 'INSUFFICIENT_EVIDENCE'
  /** The review has no result because Git did not answer in time, or failed or could not run. Nothing is known against the work. */
  | 'REVIEW_GIT_SILENT' | 'REVIEW_GIT_FAILED'
  | 'REWORK' | 'TARGET_CHANGED'
  /** Git gave no answer: the result may be in the project or not. Never to be shown as not merged. */
  | 'TARGET_UNKNOWN'
  /** The review passed, and no plan stands behind the run (a member was sent straight away): nothing merges it or writes it back. */
  | 'PASSED_NOT_MERGED'
  | 'AWAITING_MERGE' | 'MERGED' | 'NO_CODE' | 'INTERRUPTED' | 'CANCELLED'
  /** The user ended one of its tasks; the others went on, and nothing of the run is merged. */
  | 'TASK_ENDED';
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
  /** `unknown`: Git did not say; the reason is `TARGET_UNKNOWN`. */
  integration: 'pending' | 'merged' | 'none' | 'unknown';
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
  /** Tasks whose member stopped at its account's usage limit: their delivery may be half of it. */
  unfinished?: string[];
  /**
   * A merge of it was begun and nobody knows that it came to an end: files in the project's folder may be half
   * done. Never to be shown with advice to save or commit what is there. Only while the result is not merged.
   */
  mergeLeft?: true;
  /** Local folder projects: files of this delivery that the user has changed since the plan was approved. */
  userChanged?: string[];
  /** Only on a run of a local folder project. */
  targetKind?: 'localFolder';
  writeBack?: WriteBack;
}

/**
 * What became of a result in the user's local folder. Only the user starts one: by approving the plan,
 * or by a click in the recovery list. Paths are relative with `/`; lists hold at most 500 entries.
 */
export interface WriteBack {
  /** The write-back's own id, needed to undo it; empty when there was nothing to write. */
  id?: string;
  /**
   * `written`: in the folder. `unfinished`: stopped in the middle, the next try or start ends it.
   * `restored`: cut off by a restart and put back. All others: nothing was written.
   */
  state: 'writing' | 'written' | 'conflict' | 'refused' | 'busy' | 'unfinished' | 'restored' | 'failed' | 'stopped';
  at: number;
  /** For the user, in full. */
  message: string;
  files?: { path: string; kind: 'added' | 'modified' | 'deleted' }[];
  fileCount?: number;
  /** Files the user changed meanwhile and the run did not; `null`: could not be told. */
  userChangedElsewhere?: string[] | null;
  conflicts?: { path: string; text: string; canUseMember?: boolean }[];
  /** The recovery list offers `overwrite`. */
  canOverwrite?: boolean;
  /** Where the user's versions are that an `overwrite` replaced. */
  replaced?: string | null;
  busy?: string[];
  /** Files the system did not let the program read, replace, or create beside (permission denied / non-writable folder). */
  denied?: string[];
  /** Files the user changed while it was written; they have the user's content. */
  kept?: string[];
  /** Files the user chose to keep their own version of during conflict resolution; member changes were not written for them. */
  keptByUser?: string[];
  /** Total count of files kept by the user (present when `keptByUser` is set, even if truncated at 500). */
  keptByUserCount?: number;
  /** With `unfinished`: files that may have a member's content and are not put back yet. */
  notRestored?: string[];
  /** With `unfinished`: not known to have stopped halfway; its end could not be confirmed or read, as the message says. */
  unconfirmed?: boolean;
  /** The user has to say first whether the folder that is there is theirs (设置 → 本地文件夹). */
  askFolder?: boolean;
  /** Full paths of copies of what had to make room meanwhile. */
  rescued?: string[];
  completedAfterRestart?: boolean;
  /** In a receipt: the record needed to undo it is still there (the last 20 of a project, 30 days). */
  undoAvailable?: boolean;
  /**
   * `kept`: files the user changed after the write-back, left as they are. `mayLeave`: it stopped in the middle, its
   * record cannot be read and it could not be done again; `message` says what every file is now, and the user may keep
   * the folder like that (`leaveUndo`). `left`: they did.
   */
  undo?: { id: string; state: 'writing' | 'undone'; at?: number; message?: string; kept?: string[]; rescued?: string[]; mayLeave?: boolean; left?: boolean } | null;
}

export interface UndoWriteBackRequest {
  revision: number;
  writeBackId: string;
  /** Undo nothing: keep the folder as it is. The `id` of the undo with `mayLeave` that the user was shown. */
  leaveUndo?: string;
}

export interface ConflictContentRequest {
  /** Exact relative path key from `WriteBack.conflicts`. */
  path: string;
}

export interface ConflictFileSide {
  /** `present`: file exists and was read; `absent`: file does not exist on this side; `unreadable`: cannot be read. */
  status: 'present' | 'absent' | 'unreadable';
  /** Total byte size when `status` is `present`; `null` otherwise. */
  size: number | null;
  /** UTF-8 text preview (at most 64 KiB) when displayable; `null` when absent, unreadable, binary, non-UTF-8, or sensitive. */
  content: string | null;
  /** Whether `content` was truncated at the 64 KiB preview limit. */
  truncated: boolean;
  /** Truthful Chinese explanation when content is not shown or cannot be read; `null` when text is shown. */
  reason: string | null;
}

export interface ConflictContentResponse {
  path: string;
  /** Conflict reason recorded on the write-back receipt. */
  conflictReason: string;
  /** Whether this conflict row allows choosing the member's version. */
  canUseMember: boolean;
  /** 64-char lowercase hex SHA-256 credential; `null` when `canUseMember` is false or either side is unreadable. */
  seen: string | null;
  /** Truthful Chinese explanation when `seen` is `null`; `null` when `seen` is issued. */
  seenUnavailableReason: string | null;
  user: ConflictFileSide;
  member: ConflictFileSide;
}

/** `code` of a refused write-back or undo. The message says what is where. */
export const WRITE_BACK_ERROR_CODES = [
  'WRITEBACK_CONFLICT',
  'WRITEBACK_FILE_BUSY',
  'WRITEBACK_FAILED',
  'WRITEBACK_UNDO_FAILED',
  'OVERWRITE_SELECTION_INVALID',
  'OVERWRITE_SELECTION_REQUIRED',
  'OVERWRITE_SELECTION_MISMATCH',
  'OVERWRITE_NOT_ALLOWED_FOR_FILE',
  'OVERWRITE_SEEN_STALE',
] as const;

/**
 * `code` of a stop that did not take effect (409 of stop-all and of a thread's `abort`). The message
 * is the sentence for the user.
 */
export const STOP_ERROR_CODES = [
  /** The result is in the project or in the user's folder already, or on its way there on their own click. */
  'ALREADY_MERGED',
  /** The task is over or being handed in; only the whole run can still be stopped. */
  'TASK_NOT_STOPPABLE',
] as const;

export interface VerificationPlan {
  sha: string;
  manager: string;
  locks: string[];
  scripts: string[];
  lockHash?: string;
  eligible: boolean;
  note: string;
  /** Git gave no answer: the lists hold only what was read before that, and an empty one means nothing. */
  unread?: boolean;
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
