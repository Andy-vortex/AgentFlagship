/** Member work-tree leftovers reported by `GET /api/worktree-leftovers`. */

export type WorktreeLeftoverChecked = 'not-yet' | 'not-updated' | 'done';

export type WorktreeLeftoverState = 'left' | 'gone' | 'used' | 'removing' | 'half' | 'removed';

export type WorktreeLeftoverKind = 'member' | 'candidate' | 'stray';

export interface WorktreeLeftover {
  path: string;
  place: string;
  nowAt: string | null;
  session: string | null;
  sessionTitle: string | null;
  thread: string | null;
  repository: string | null;
  why: string;
  foundAt: number;
  state: WorktreeLeftoverState;
  note: string | null;
  confirmedAt: number | null;
  touched: boolean;
  stillRegistered: boolean;
  stillOver: boolean;
  underWay: boolean;
  quarantined: boolean | null;
  kind: WorktreeLeftoverKind;
  notRemovableHere: string | null;
}

export interface WorktreeLeftovers {
  checked: WorktreeLeftoverChecked;
  checkedAt: number | null;
  why: string | null;
  nothing: boolean;
  listPath: string;
  brokenFiles: string[];
  brokenError: string | null;
  entries: WorktreeLeftover[];
}

export interface WorktreeLeftoverReport {
  lost: string[];
  stays: string[];
  unclear: string[];
  seen: string | null;
  nothing: boolean;
  files: number | null;
  bytes: number | null;
}

export interface WorktreeLeftoverInspectRequest {
  path: string;
}

export interface WorktreeLeftoverInspectResponse {
  entry: WorktreeLeftover;
  report: WorktreeLeftoverReport;
}

export interface WorktreeLeftoverRemoveRequest {
  path: string;
  seen: string;
}

export interface WorktreeLeftoverRemoveResponse {
  ok: boolean;
  rest: string | null;
  entry: WorktreeLeftover | null;
}

export interface WorktreeLeftoverStrikeOutRequest {
  path: string;
}

export interface WorktreeLeftoverStrikeOutResponse {
  ok: boolean;
  rest: string | null;
}

/** Server-to-client WebSocket signal that `GET /api/worktree-leftovers` may have changed. */
export type WorktreeLeftoversServerEvent = { type: 'WORKTREE_LEFTOVERS_UPDATED' };
