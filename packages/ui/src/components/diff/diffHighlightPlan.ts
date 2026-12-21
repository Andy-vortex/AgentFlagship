export const MAX_HIGHLIGHT_CHARS = 200_000;
export const MAX_HIGHLIGHT_LINES = 5_000;

export type DiffEntryStatus = 'added' | 'modified' | 'deleted';

export interface DiffPlanInput {
  path: string;
  status: DiffEntryStatus;
  diff: string;
}

export type DiffFallbackReason = null | 'empty' | 'binary' | 'too-large';

export interface DiffHighlightPlan {
  mode: 'highlight' | 'plain';
  reason: DiffFallbackReason;
  patch: string;
}

export type DiffHighlighterState = 'loading' | 'ready' | 'failed';

function isBinaryPatch(diff: string): boolean {
  const lines = diff.split(/\r?\n/);
  for (const line of lines) {
    if (line.startsWith('Binary files ') || line === 'GIT binary patch') {
      return true;
    }
  }
  return false;
}

function hasFileHeaders(diff: string): boolean {
  const lines = diff.split(/\r?\n/);
  let hasOld = false;
  let hasNew = false;
  for (const line of lines) {
    if (line.startsWith('--- ')) hasOld = true;
    if (line.startsWith('+++ ')) hasNew = true;
    if (hasOld && hasNew) return true;
  }
  return false;
}

function ensurePatchHeaders(path: string, status: DiffEntryStatus, diff: string): string {
  if (hasFileHeaders(diff)) {
    return diff;
  }
  const eol = diff.includes('\r\n') ? '\r\n' : '\n';
  const oldPath = status === 'added' ? '/dev/null' : `a/${path}`;
  const newPath = status === 'deleted' ? '/dev/null' : `b/${path}`;
  return `--- ${oldPath}${eol}+++ ${newPath}${eol}${diff}`;
}

export function planDiffView(entry: DiffPlanInput): DiffHighlightPlan {
  const raw = entry.diff ?? '';
  if (raw.trim().length === 0) {
    return { mode: 'plain', reason: 'empty', patch: '' };
  }
  if (isBinaryPatch(raw)) {
    return { mode: 'plain', reason: 'binary', patch: '' };
  }
  if (raw.length > MAX_HIGHLIGHT_CHARS) {
    return { mode: 'plain', reason: 'too-large', patch: '' };
  }
  const lineCount = raw.split(/\r?\n/).length;
  if (lineCount > MAX_HIGHLIGHT_LINES) {
    return { mode: 'plain', reason: 'too-large', patch: '' };
  }
  return {
    mode: 'highlight',
    reason: null,
    patch: ensurePatchHeaders(entry.path, entry.status, raw),
  };
}

export function shouldFallBack(state: DiffHighlighterState, plan: DiffHighlightPlan): boolean {
  return plan.mode !== 'highlight' || state !== 'ready';
}
