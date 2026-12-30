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
  quarantined: boolean;
  kind: WorktreeLeftoverKind;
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
