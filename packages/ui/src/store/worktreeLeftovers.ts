import { create } from 'zustand';
import type { WorktreeLeftovers } from '@agent-office/shared';
import { apiClient } from '../api/client';

export interface WorktreeLeftoversStoreState {
  data: WorktreeLeftovers | null;
  /** Fetch on WebSocket initial connect or reconnect. */
  onConnected: () => Promise<void>;
  /** Fetch in response to `WORKTREE_LEFTOVERS_UPDATED`; coalesces into one follow-up fetch if already in flight. */
  onSignal: () => Promise<void>;
  /** Explicit refresh (e.g., Settings modal opened). */
  refresh: () => Promise<void>;
  /** Write back fresh data from the Settings panel, invalidating any older in-flight fetch. */
  setData: (next: WorktreeLeftovers) => void;
}

export function createWorktreeLeftoversStore(
  fetcher: () => Promise<WorktreeLeftovers> = () => apiClient.worktreeLeftovers.list(),
) {
  let seq = 0;
  let inFlight = 0;
  let pendingRefetch = false;

  return create<WorktreeLeftoversStoreState>((set) => {
    const fetchNow = (): Promise<void> => {
      const mySeq = ++seq;
      inFlight += 1;
      return fetcher()
        .then(
          (next) => {
            if (mySeq === seq) {
              set({ data: next });
            }
          },
          () => {
            // Keep previous data (if any); the main window never shows fetch errors.
          },
        )
        .finally(() => {
          inFlight -= 1;
          if (inFlight === 0 && pendingRefetch) {
            pendingRefetch = false;
            void fetchNow();
          }
        });
    };

    return {
      data: null,
      onConnected: () => fetchNow(),
      onSignal: () => {
        if (inFlight > 0) {
          pendingRefetch = true;
          return Promise.resolve();
        }
        return fetchNow();
      },
      refresh: () => fetchNow(),
      setData: (next) => {
        seq += 1;
        set({ data: next });
      },
    };
  });
}

export const useWorktreeLeftovers = createWorktreeLeftoversStore();
