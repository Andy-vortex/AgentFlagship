import { create } from 'zustand';
import type { Workbench, WorkbenchAction } from '@agent-office/shared';
import { apiClient } from '../api/client';
import { describeFailure, unansweredHeadline } from '../api/errors';

type State = { board?: Workbench; error?: string };
export const useWorkbench = create<State>(() => ({}));
let pending = Promise.resolve();
let refreshTimer: ReturnType<typeof setTimeout> | undefined;
let refreshing = false;

// Serialize mutations: a slow focus response cannot overwrite a newer selection.
export function updateBoard(action?: WorkbenchAction) {
  pending = pending.then(async () => {
    try {
      const board = await apiClient.workbench(action);
      useWorkbench.setState({ board, error: undefined });
    } catch (err) {
      const f = describeFailure(action ? 'updateWorkbench' : 'refreshWorkbench', err);
      const error = f.unsure
        ? `${unansweredHeadline(f)}${action ? '（不确定有没有生效）' : ''}`
        : f.headline;
      useWorkbench.setState({ error });
    }
  });
  return pending;
}
export function refreshBoardSoon() {
  // Only the mounted project bar subscribes to overview updates. A recovery-only
  // client must not start an extra background read on every socket reconnect.
  if (refreshTimer || !useWorkbench.getState().board) return;
  refreshTimer = setTimeout(async () => {
    refreshTimer = undefined;
    if (refreshing) { refreshBoardSoon(); return; }
    refreshing = true;
    try { await updateBoard(); } finally { refreshing = false; }
  }, 350);
}
