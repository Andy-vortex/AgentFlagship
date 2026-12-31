// Pure state machine and helpers for per-file write-back conflict resolution (L9C-UI).
// Keep this file free of React/DOM imports so unit tests can load it directly.
import type {
  ConflictContentResponse,
  OverwriteDecision,
  RecoveryAction,
  RecoveryPreview,
  WriteBack,
} from '@agent-office/shared';
import { countText, shownPath, wholePath } from './model.ts';

export type ConflictEntry = NonNullable<WriteBack['conflicts']>[number];
export type PositionNoticeEntry = NonNullable<RecoveryPreview['positionNotice']>[number];
export type ConflictChoice = 'undecided' | 'useMember' | 'keepMine';

export interface ConflictConfirmSignature {
  shows: string;
  guardName: string;
}

/**
 * Canonical, order-independent, value-based normalization for `preview.positionNotice`.
 * Trims leading/trailing whitespace on `reason` (preserving internal whitespace),
 * sorts each notice's `files`, and sorts notices deterministically so both signing
 * and rendering (`PositionNotice.tsx`) use the exact same canonical order and text.
 */
export function normalizePositionNotices(
  notices: readonly PositionNoticeEntry[] | undefined,
): PositionNoticeEntry[] {
  if (!notices?.length) return [];
  return notices
    .map((n) => ({
      taskId: n.taskId,
      reason: n.reason.trim(),
      files: [...n.files].sort(),
    }))
    .sort((a, b) => {
      if (a.taskId !== b.taskId) return a.taskId < b.taskId ? -1 : 1;
      if (a.reason !== b.reason) return a.reason < b.reason ? -1 : 1;
      const af = JSON.stringify(a.files);
      const bf = JSON.stringify(b.files);
      return af < bf ? -1 : af > bf ? 1 : 0;
    });
}

/**
 * Canonical, order-independent, value-based signature for `preview.positionNotice`.
 * Returns the same string for `undefined` and `[]`, and for distinct object references
 * carrying the same content (taskId, trimmed reason, and sorted file list).
 */
export function positionNoticeSignature(
  notices: readonly PositionNoticeEntry[] | undefined,
): string {
  const normalized = normalizePositionNotices(notices);
  if (!normalized.length) return '[]';
  return JSON.stringify(normalized.map((n) => [n.taskId, n.reason, n.files] as const));
}

/**
 * Computes both the second-press signature (`shows`) and the cooldown guard
 * signature (`guardName`) for `ConflictDecide`.
 */
export function conflictConfirmSignature(args: {
  runId: string;
  revision: number;
  summaryLine: string;
  decisionsKey: string;
  shown: string | undefined;
  positionNotice: readonly PositionNoticeEntry[] | undefined;
  unfinishedNote?: string;
}): ConflictConfirmSignature {
  const noticeKey = positionNoticeSignature(args.positionNotice);
  const shownKey = args.shown ?? '';
  const unfinishedKey = (args.unfinishedNote ?? '').trim();
  const shows = JSON.stringify([
    args.runId,
    args.revision,
    args.summaryLine.trim(),
    args.decisionsKey,
    shownKey,
    noticeKey,
    unfinishedKey,
  ]);
  const guardName = `conflict-overwrite ${args.runId} ${args.revision} ${args.decisionsKey} ${shownKey} ${noticeKey} ${unfinishedKey}`;
  return { shows, guardName };
}

/**
 * Computes both `shows` and `guardName` for `RecoveryConfirmation` (publish / write-back, resume, reassign).
 */
export function recoveryConfirmSignature(args: {
  action: RecoveryAction;
  runId: string;
  revision: number;
  expectedSha: string;
  targetKind?: RecoveryPreview['targetKind'];
  goal?: string;
  workspace?: string;
  candidateBranch?: string;
  agentId?: string;
  shown: string | undefined;
  positionNotice: readonly PositionNoticeEntry[] | undefined;
  unfinishedNote?: string;
}): ConflictConfirmSignature {
  const noticeKey = args.action === 'publish' ? positionNoticeSignature(args.positionNotice) : '[]';
  const shownKey = args.shown ?? '';
  const agentKey = args.agentId ?? '';
  const unfinishedKey = (args.unfinishedNote ?? '').trim();
  const targetKindKey = args.targetKind ?? '';
  const goalKey = (args.goal ?? '').trim();
  const workspaceKey = (args.workspace ?? '').trim();
  const branchKey = (args.candidateBranch ?? '').trim();
  const shows = JSON.stringify([
    args.action,
    args.runId,
    args.revision,
    args.expectedSha,
    targetKindKey,
    goalKey,
    workspaceKey,
    branchKey,
    agentKey,
    shownKey,
    noticeKey,
    unfinishedKey,
  ]);
  const guardName = `recovery-confirm ${args.action} ${args.runId} ${args.revision} ${args.expectedSha} ${targetKindKey} ${JSON.stringify([goalKey, workspaceKey, branchKey])} ${agentKey} ${shownKey} ${noticeKey} ${unfinishedKey}`;
  return { shows, guardName };
}

export type ConflictContentState =
  | { status: 'idle' }
  | { status: 'loading'; previousSeen: string | null }
  | { status: 'loaded'; data: ConflictContentResponse; expanded: boolean }
  | { status: 'error'; message: string; unsure: boolean };

export interface ConflictRowState {
  /** Exact relative path byte-for-byte from `preview.writeBack.conflicts[].path`. */
  path: string;
  /** Conflict reason recorded by the kernel. */
  text: string;
  /** Whether the conflict row allows choosing the member's version. */
  canUseMember: boolean;
  /** Current user decision for this file. */
  choice: ConflictChoice;
  /** The `seen` credential captured from the currently displayed content when `useMember` was chosen. */
  seenForChoice: string | null;
  /** Read-only two-side content state for this row. */
  content: ConflictContentState;
  /** Row-level truthful notice (e.g. content changed after re-read, or stale on submit). */
  notice: string | null;
}

export interface ConflictBanner {
  kind: 'info' | 'warning' | 'unsure' | 'error';
  text: string;
}

export interface ConflictDecideState {
  scopeKey: string;
  rows: ConflictRowState[];
  banner: ConflictBanner | null;
}

export const INCOMPLETE_CONTENT_NOTE =
  '这个文件的内容没有（完整）显示在这里，决定前请先在你自己的编辑器里打开看看';

export const CONTENT_CHANGED_NOTE = '内容变了，请重新决定';
export const SCOPE_CHANGED_NOTE = '冲突名单或版本变了，之前的表态已作废，请重新查看并决定。';
export const MISMATCH_NOTE = '名单变了，请重新看一遍';
export const UNSURE_SUBMIT_NOTE = '不知道写没写成，已重新核对，请以当前卡片和交付回执为准。';
export const UNSURE_READ_NOTE = '不知道读没读到，请点「重新读取」再试一次。';
export const NOT_SUBMITTED_NOTE = '这一下没有提交，卡片刚刚更新过或连接断开了，请核对后再按一次';
export const INVALID_SUBMIT_NOTE = '当前还有文件正在读取或表态未完成，这次没有提交，请核对后再确认。';
export const SENT_UNTRACKED_NOTE =
  '这一下已经发出去了，但当前状态已切换，这边不再跟进结果；请以当前卡片和交付回执为准，不要直接再按一次。';

/** Stable key for `(runId, revision, conflicts)`: any change invalidates all prior decisions. */
export function conflictScopeKey(
  runId: string,
  revision: number,
  conflicts: readonly ConflictEntry[],
): string {
  return JSON.stringify([
    runId,
    revision,
    conflicts.map((c) => [c.path, c.text, c.canUseMember !== false]),
  ]);
}

export function createConflictDecideState(
  runId: string,
  revision: number,
  conflicts: readonly ConflictEntry[],
  banner: ConflictBanner | null = null,
): ConflictDecideState {
  return {
    scopeKey: conflictScopeKey(runId, revision, conflicts),
    rows: conflicts.map((c) => ({
      path: c.path,
      text: c.text,
      canUseMember: c.canUseMember !== false,
      choice: 'undecided',
      seenForChoice: null,
      content: { status: 'idle' },
      notice: null,
    })),
    banner,
  };
}

/** Keeps existing state when `(runId, revision, conflicts)` is unchanged; otherwise resets all decisions and explains why. */
export function syncConflictScope(
  state: ConflictDecideState,
  runId: string,
  revision: number,
  conflicts: readonly ConflictEntry[],
): ConflictDecideState {
  const nextKey = conflictScopeKey(runId, revision, conflicts);
  if (state.scopeKey === nextKey) return state;
  return createConflictDecideState(runId, revision, conflicts, {
    kind: 'warning',
    text: SCOPE_CHANGED_NOTE,
  });
}

/** Whether `useMember` can be selected for `row` right now, and the visible reason when it cannot. */
export function canSelectUseMember(row: ConflictRowState): { allowed: boolean; reason: string | null } {
  if (!row.canUseMember) {
    return {
      allowed: false,
      reason: row.text ? `不能改用成员的版本：${row.text}` : '这个文件不能改用成员的版本',
    };
  }
  if (row.content.status !== 'loaded' || !row.content.expanded) {
    return {
      allowed: false,
      reason: '先点「查看两边内容」看过后再选',
    };
  }
  if (!row.content.data.canUseMember) {
    return {
      allowed: false,
      reason: row.content.data.seenUnavailableReason || '这个文件不能改用成员的版本',
    };
  }
  if (!row.content.data.seen) {
    return {
      allowed: false,
      reason: row.content.data.seenUnavailableReason || '暂时无法核对内容，不能改用成员的版本',
    };
  }
  return { allowed: true, reason: null };
}

/**
 * True when `seen` was issued but at least one side's text content was not shown in full
 * (sensitive file, binary/non-UTF-8 file, or truncated at 64 KiB).
 */
export function hasIncompleteDisplay(data: ConflictContentResponse): boolean {
  if (!data.seen) return false;
  const sideIncomplete = (side: ConflictContentResponse['user']) =>
    side.truncated || (side.status === 'present' && side.content === null);
  return sideIncomplete(data.user) || sideIncomplete(data.member);
}

export function startContentLoad(state: ConflictDecideState, path: string): ConflictDecideState {
  return {
    ...state,
    rows: state.rows.map((row) => {
      if (row.path !== path) return row;
      const previousSeen =
        row.content.status === 'loaded'
          ? row.content.data.seen
          : row.content.status === 'loading'
            ? row.content.previousSeen
            : row.seenForChoice;
      return {
        ...row,
        content: { status: 'loading', previousSeen },
        notice: null,
      };
    }),
  };
}

export function applyContentLoaded(
  state: ConflictDecideState,
  path: string,
  data: ConflictContentResponse,
): ConflictDecideState {
  return {
    ...state,
    rows: state.rows.map((row) => {
      if (row.path !== path) return row;
      const previousSeen =
        row.content.status === 'loading'
          ? row.content.previousSeen
          : row.content.status === 'loaded'
            ? row.content.data.seen
            : row.seenForChoice;
      const nextCanUseMember = data.canUseMember;
      const seenChanged = previousSeen !== null && previousSeen !== data.seen;
      const mustReset =
        row.choice === 'useMember' && (!nextCanUseMember || !data.seen || seenChanged);
      return {
        ...row,
        canUseMember: nextCanUseMember,
        content: { status: 'loaded', data, expanded: true },
        choice: mustReset ? 'undecided' : row.choice,
        seenForChoice: mustReset ? null : row.choice === 'useMember' ? data.seen : null,
        notice: seenChanged ? CONTENT_CHANGED_NOTE : null,
      };
    }),
  };
}

export function applyContentError(
  state: ConflictDecideState,
  path: string,
  message: string,
  unsure: boolean,
): ConflictDecideState {
  return {
    ...state,
    rows: state.rows.map((row) => {
      if (row.path !== path) return row;
      const resetChoice = row.choice === 'useMember';
      return {
        ...row,
        content: { status: 'error', message: unsure ? UNSURE_READ_NOTE : message, unsure },
        choice: resetChoice ? 'undecided' : row.choice,
        seenForChoice: resetChoice ? null : row.seenForChoice,
      };
    }),
  };
}

export function toggleContentExpanded(state: ConflictDecideState, path: string): ConflictDecideState {
  return {
    ...state,
    rows: state.rows.map((row) => {
      if (row.path !== path || row.content.status !== 'loaded') return row;
      return {
        ...row,
        content: { ...row.content, expanded: !row.content.expanded },
      };
    }),
  };
}

export function chooseForRow(
  state: ConflictDecideState,
  path: string,
  choice: 'useMember' | 'keepMine',
): ConflictDecideState {
  return {
    ...state,
    rows: state.rows.map((row) => {
      if (row.path !== path) return row;
      if (choice === 'keepMine') {
        return {
          ...row,
          choice: 'keepMine',
          seenForChoice: null,
          notice: null,
        };
      }
      if (!canSelectUseMember(row).allowed || row.content.status !== 'loaded' || !row.content.data.seen) {
        return row;
      }
      return {
        ...row,
        choice: 'useMember',
        seenForChoice: row.content.data.seen,
        notice: null,
      };
    }),
  };
}

/** Safe-direction batch helper: marks every conflict row as `keepMine`. Never marks `useMember`. */
export function chooseAllKeepMine(state: ConflictDecideState): ConflictDecideState {
  return {
    ...state,
    rows: state.rows.map((row) => ({
      ...row,
      choice: 'keepMine',
      seenForChoice: null,
      notice: null,
    })),
  };
}

export interface DecisionSummary {
  total: number;
  decided: number;
  useMemberCount: number;
  keepMineCount: number;
  undecidedCount: number;
  loadingCount: number;
  allDecided: boolean;
  canConfirm: boolean;
  confirmBlockedReason: string | null;
}

function hasValidUseMemberSeen(row: ConflictRowState): boolean {
  return (
    row.content.status === 'loaded' &&
    row.content.data.canUseMember &&
    Boolean(row.content.data.seen) &&
    row.seenForChoice === row.content.data.seen
  );
}

export function summarizeDecisions(state: ConflictDecideState): DecisionSummary {
  let useMemberCount = 0;
  let keepMineCount = 0;
  const loadingRows: ConflictRowState[] = [];
  const failedUndecidedRows: ConflictRowState[] = [];
  const staleUndecidedRows: ConflictRowState[] = [];
  const invalidUseMemberRows: ConflictRowState[] = [];

  for (const row of state.rows) {
    if (row.content.status === 'loading') loadingRows.push(row);
    if (row.choice === 'useMember') {
      useMemberCount += 1;
      if (row.content.status !== 'loading' && !hasValidUseMemberSeen(row)) {
        invalidUseMemberRows.push(row);
      }
    } else if (row.choice === 'keepMine') {
      keepMineCount += 1;
    } else {
      if (row.content.status === 'error') failedUndecidedRows.push(row);
      else if (row.notice) staleUndecidedRows.push(row);
    }
  }
  const total = state.rows.length;
  const decided = useMemberCount + keepMineCount;
  const undecidedCount = total - decided;
  const allDecided = total > 0 && undecidedCount === 0;

  let confirmBlockedReason: string | null = null;
  if (total === 0) {
    confirmBlockedReason = '当前没有需要处理的冲突文件。';
  } else if (loadingRows.length > 0) {
    confirmBlockedReason =
      loadingRows.length === 1
        ? `${shownPath(loadingRows[0].path)} 正在重新读取，读完后再确认。`
        : `${shownPath(loadingRows[0].path)} 等 ${countText(loadingRows.length)} 个文件正在重新读取，读完后再确认。`;
  } else if (invalidUseMemberRows.length > 0) {
    confirmBlockedReason = `${shownPath(invalidUseMemberRows[0].path)} 的表态已失效，请重新查看两边内容并决定后再确认。`;
  } else if (undecidedCount > 0) {
    if (failedUndecidedRows.length > 0) {
      const first = failedUndecidedRows[0];
      const unsure = first.content.status === 'error' && first.content.unsure;
      const reason = unsure ? '还没读到内容' : '读取失败';
      confirmBlockedReason =
        undecidedCount === 1
          ? `${shownPath(first.path)} ${reason}，请重新读取或改选「留我的」后再确认。`
          : `${shownPath(first.path)} ${reason}，且共有 ${countText(undecidedCount)} 个文件还没决定，全部表态后才能确认。`;
    } else if (staleUndecidedRows.length > 0) {
      confirmBlockedReason =
        undecidedCount === 1
          ? `${shownPath(staleUndecidedRows[0].path)} 的表态已失效，请重新决定后再确认。`
          : `还有 ${countText(undecidedCount)} 个文件还没决定（含 ${shownPath(staleUndecidedRows[0].path)} 表态已失效），全部表态后才能确认。`;
    } else {
      confirmBlockedReason = `还有 ${countText(undecidedCount)} 个文件还没决定，全部表态后才能确认。`;
    }
  }

  return {
    total,
    decided,
    useMemberCount,
    keepMineCount,
    undecidedCount,
    loadingCount: loadingRows.length,
    allDecided,
    canConfirm: confirmBlockedReason === null,
    confirmBlockedReason,
  };
}

/**
 * Returns `null` if and only if `buildOverwriteDecisions(conflicts, state)` will return a valid payload;
 * otherwise returns the truthful reason why confirmation is currently disabled.
 */
export function confirmBlocker(
  conflicts: readonly ConflictEntry[],
  state: ConflictDecideState,
): string | null {
  if (conflicts.length === 0 || state.rows.length !== conflicts.length) {
    return '冲突名单正在更新，请重新核对后再确认。';
  }
  const byPath = new Map(state.rows.map((row) => [row.path, row]));
  for (const conflict of conflicts) {
    if (!byPath.has(conflict.path)) {
      return '冲突名单正在更新，请重新核对后再确认。';
    }
  }
  return summarizeDecisions(state).confirmBlockedReason;
}

export function confirmSummaryText(useMemberCount: number, keepMineCount: number): string {
  if (useMemberCount === 0) {
    return `将保留 ${keepMineCount} 个你的版本（成员对它们的改动不会写进你的文件夹）；成员改了、你没改过的其他文件照常写进你的文件夹。`;
  }
  return `将把 ${useMemberCount} 个文件换成成员的版本（你的版本会先存一份，撤销这次写回可以恢复），保留 ${keepMineCount} 个你的版本（成员对它们的改动不会写进你的文件夹）；成员改了、你没改过的其他文件照常写进你的文件夹。`;
}

/**
 * Builds the `decisions` payload with paths taken byte-for-byte from `conflicts` (same count and order),
 * and `seen` taken exclusively from the currently displayed content response.
 * Returns `null` if any file is loading, undecided, or missing a valid current `seen`.
 */
export function buildOverwriteDecisions(
  conflicts: readonly ConflictEntry[],
  state: ConflictDecideState,
): OverwriteDecision[] | null {
  if (conflicts.length === 0 || state.rows.length !== conflicts.length) return null;
  if (state.rows.some((row) => row.content.status === 'loading')) return null;
  const byPath = new Map(state.rows.map((row) => [row.path, row]));
  const decisions: OverwriteDecision[] = [];
  for (const conflict of conflicts) {
    const row = byPath.get(conflict.path);
    if (!row || row.choice === 'undecided') return null;
    if (row.choice === 'keepMine') {
      decisions.push({ path: conflict.path, choice: 'keepMine' });
      continue;
    }
    if (!hasValidUseMemberSeen(row) || row.content.status !== 'loaded' || !row.content.data.seen) {
      return null;
    }
    decisions.push({
      path: conflict.path,
      choice: 'useMember',
      seen: row.content.data.seen,
    });
  }
  return decisions;
}

/** Extracts conflict row paths mentioned in a kernel error message (bullet `- path` or quoted `“path”`). */
export function extractMentionedPaths(
  message: string | undefined,
  rows: readonly ConflictRowState[],
): Set<string> {
  const matched = new Set<string>();
  if (!message) return matched;
  const candidates = new Map<string, string>();
  for (const row of rows) {
    candidates.set(row.path, row.path);
    candidates.set(wholePath(row.path), row.path);
    candidates.set(shownPath(row.path), row.path);
  }
  for (const line of message.split(/\r?\n/)) {
    const bullet = line.match(/^\s*-\s+(.+?)\s*$/);
    if (bullet) {
      const raw = bullet[1];
      const withoutReason = raw.replace(/（[^（）]*）\s*$/, '');
      const hit = candidates.get(raw) ?? candidates.get(withoutReason);
      if (hit) matched.add(hit);
    }
  }
  for (const m of message.matchAll(/“([^”]+)”/g)) {
    const hit = candidates.get(m[1]);
    if (hit) matched.add(hit);
  }
  return matched;
}

/**
 * Applies the detached outcome (request was already sent, but the pending slot changed so this
 * view is no longer tracking its result). Resets all decisions so the confirm button is disabled
 * and the user cannot blindly submit a second time against files that may already have changed.
 */
export function applySubmitDetached(state: ConflictDecideState): ConflictDecideState {
  return {
    ...state,
    banner: { kind: 'unsure', text: SENT_UNTRACKED_NOTE },
    rows: state.rows.map((row) => ({
      ...row,
      choice: 'undecided',
      seenForChoice: null,
      content: { status: 'idle' },
      notice: null,
    })),
  };
}

/** Applies a kernel rejection (or unanswered transport failure) to the conflict decision state. */
export function applySubmitRejection(
  state: ConflictDecideState,
  code: string | null,
  message: string,
  unsure: boolean,
): ConflictDecideState {
  if (unsure) {
    return {
      ...state,
      banner: { kind: 'unsure', text: UNSURE_SUBMIT_NOTE },
    };
  }

  if (code === 'OVERWRITE_SEEN_STALE') {
    const mentioned = extractMentionedPaths(message, state.rows);
    const resetTargets =
      mentioned.size > 0
        ? mentioned
        : new Set(state.rows.filter((r) => r.choice === 'useMember').map((r) => r.path));
    return {
      ...state,
      banner: { kind: 'warning', text: message },
      rows: state.rows.map((row) => {
        if (!resetTargets.has(row.path)) return row;
        return {
          ...row,
          choice: 'undecided',
          seenForChoice: null,
          content: { status: 'idle' },
          notice: '看过之后文件可能变了，或暂时没法读取，请重新查看两边内容再决定',
        };
      }),
    };
  }

  if (
    code === 'OVERWRITE_SELECTION_MISMATCH' ||
    code === 'OVERWRITE_SELECTION_REQUIRED' ||
    code === 'OVERWRITE_SELECTION_INVALID' ||
    code === 'RECOVERY_CONFLICT'
  ) {
    return {
      ...state,
      banner: { kind: 'warning', text: MISMATCH_NOTE },
      rows: state.rows.map((row) => ({
        ...row,
        choice: 'undecided',
        seenForChoice: null,
        content: { status: 'idle' },
        notice: null,
      })),
    };
  }

  if (code === 'OVERWRITE_NOT_ALLOWED_FOR_FILE') {
    const mentioned = extractMentionedPaths(message, state.rows);
    const resetTargets =
      mentioned.size > 0
        ? mentioned
        : new Set(state.rows.filter((r) => r.choice === 'useMember').map((r) => r.path));
    return {
      ...state,
      banner: { kind: 'error', text: message },
      rows: state.rows.map((row) => {
        if (!resetTargets.has(row.path)) return row;
        return {
          ...row,
          choice: 'undecided',
          seenForChoice: null,
          notice: message,
        };
      }),
    };
  }

  if (code === 'SHOWN_CHANGED' || code === 'SHOWN_MISSING') {
    return {
      ...state,
      banner: { kind: 'warning', text: message },
    };
  }

  return {
    ...state,
    banner: { kind: 'error', text: message },
  };
}
