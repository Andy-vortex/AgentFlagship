import type { DeliveryReceipt, RecoveryAction, RecoveryPreview } from '@agent-office/shared';
import type { StateCreator } from 'zustand';
import { apiClient } from '../api/client';
import { KernelError, asksAgain } from '../api/errors';
import type { OfficeStoreState } from './useOfficeStore';

export interface RecoverySlice {
  deliveries: DeliveryReceipt[];
  impactFocus: {key:string; threads:string[]} | null;
  deliveryFocus: string | null;
  recoveries: RecoveryPreview[];
  recoveryLoading: boolean;
  /** The kernel has answered for this session: only then does an empty list mean that there is nothing. */
  recoveriesKnown: boolean;
  recoveryPending: RecoveryPreview | null;
  recoveryError: string | null;
  recoveryErrorCode: string | null;
  /** The kernel did not take the last click: what the user agreed to had changed. */
  recoveryAskedAgain: boolean;
  resetRecoveries: () => void;
  refreshRecoveries: () => Promise<void>;
  scheduleRecoveryRefresh: () => void;
  confirmRecovery: (preview: RecoveryPreview, action: RecoveryAction, agentId?: string) => Promise<void>;
}

/**
 * Whether the receipts are read at all: until then that none waits for the user is not known, and is not to look so. `asked`:
 * the kernel is about it; `unread`: it did not tell. Without the kernel everything is from before, and says so itself.
 */
export const receiptsUnread = (s: OfficeStoreState): 'asked' | 'unread' | undefined =>
  s.wsStatus !== 'connected' || s.recoveriesKnown ? undefined : s.recoveryError ? 'unread' : 'asked';

/** What the card told of this action: the digest of the member chosen, or of the preview. */
export function shownFor(preview: RecoveryPreview, action: RecoveryAction, agentId?: string): { shown?: string } {
  const shown = action === 'reassign' ? preview.suggestion?.alternatives.find(a => a.id === agentId)?.shown
    : action === 'resume' && preview.continues ? preview.continues.shown
    : action === 'publish' || action === 'overwrite' || action === 'resume' ? preview.shown : undefined;
  return shown ? { shown } : {};
}

const empty = { impactFocus:null, deliveryFocus:null, deliveries: [], recoveries: [], recoveryLoading: false, recoveriesKnown: false, recoveryPending: null, recoveryError: null, recoveryErrorCode: null, recoveryAskedAgain: false };

export const createRecoverySlice: StateCreator<OfficeStoreState, [], [], RecoverySlice> = (set, get) => {
  let generation = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  function invalidate() {
    generation++;
    clearTimeout(timer);
    timer = undefined;
  }

  return {
    ...empty,
    resetRecoveries() {
      invalidate();
      set(empty);
    },

    // 只合并失效通知，不把普通线程事件当作已核对的任务结论。
    scheduleRecoveryRefresh() {
      if (timer || get().recoveryPending) return;
      generation++;
      set({ recoveryLoading: true });
      timer = setTimeout(() => void get().refreshRecoveries(), 250);
    },

    async refreshRecoveries() {
      const { activeSession, recoveryPending } = get();
      if (!activeSession || recoveryPending) return;
      invalidate();
      const version = generation;
      const { id, workspacePath } = activeSession;
      const current = () => version === generation && get().activeSession?.id === id &&
        get().activeSession?.workspacePath === workspacePath;
      set({ recoveryLoading: true, recoveryError: null, recoveryErrorCode: null, recoveryAskedAgain: false });
      try {
        const snapshot = await apiClient.listRecoveries(id);
        if (!current()) return;
        const previous = new Map(get().recoveries.map(item => [item.runId, item]));
        const snapshotRows = Array.isArray(snapshot) ? snapshot : snapshot.recoveries;
        const received = Array.isArray(snapshot) ? [] : snapshot.deliveries;
        const latest = new Map<string,DeliveryReceipt>();
        const saved = new Map(get().deliveries.map(d => [d.runId,d]));
        for (const item of received) {
          if (item.sessionId !== id) continue;
          const known = latest.get(item.runId) ?? saved.get(item.runId);
          latest.set(item.runId, known && known.revision > item.revision ? known : item);
        }
        const recoveries = snapshotRows
          .filter(item => item.sessionId === id && item.workspace === workspacePath)
          .map(item => {
            // 其他批次的事件不应关闭本批次确认。相同修订号也需比较现场和成员可用性。
            const prior = previous.get(item.runId);
            return prior && JSON.stringify(prior) === JSON.stringify(item) ? prior : item;
          });
        set({ deliveries:[...latest.values()], recoveries, recoveryLoading: false, recoveriesKnown: true });
      } catch (error) {
        if (current()) set({ ...empty, recoveryError: error instanceof Error ? error.message : '读取恢复记录失败' });
      }
    },

    async confirmRecovery(preview, action, agentId) {
      const { activeSession, recoveryPending, recoveryLoading, recoveries, wsStatus } = get();
      const { sessionId, workspace, runId, revision, expectedSha, suggestion } = preview;
      // 两个视图共享同一份预览和提交锁。旧确认框不能自动套用新的修订号。
      if (recoveryPending || recoveryLoading || wsStatus !== 'connected' || !recoveries.includes(preview) ||
        sessionId !== activeSession?.id || workspace !== activeSession.workspacePath || !preview.actions.includes(action)) return;
      if (action === 'reassign' && (!suggestion?.taskId || !suggestion.alternatives.some(a => a.id === agentId))) return;
      invalidate();
      set({ recoveryPending: preview, recoveryError: null, recoveryErrorCode: null });
      let failure: string | null = null;
      let failureCode: string | null = null;
      let askedAgain = false;
      try {
        await apiClient.confirmRecovery(sessionId, runId, {
          action, revision, expectedSha, idempotencyKey: crypto.randomUUID(),
          ...(action === 'reassign' || action === 'dismiss' ? { taskId: suggestion?.taskId } : {}),
          ...(action === 'reassign' ? { agentId } : {}),
          ...shownFor(preview, action, agentId),
        });
      } catch (error) {
        failure = error instanceof Error ? error.message : '操作结果未知，请重新核对';
        failureCode = error instanceof KernelError && error.code ? error.code : null;
        askedAgain = !!asksAgain(error);
      }
      if (get().recoveryPending !== preview) return;
      set({ recoveryPending: null, recoveryLoading: true });
      await get().refreshRecoveries();
      if (failure && get().activeSession?.id === sessionId && get().activeSession?.workspacePath === workspace) {
        set({ recoveryError: failure, recoveryErrorCode: failureCode, recoveryAskedAgain: askedAgain });
      }
    },
  };
};
