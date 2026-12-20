// What the buttons of the office do. Navigation only: nothing here approves, merges, retries or sends.
import { deskSignals, type DeskAction } from '../utils/deskSignals';
import { useOfficeStore } from '../store/useOfficeStore';

/** Opens the place in the 2D interface where the user handles a pending item (same as before the rewrite). */
export async function openDeskAction(action: DeskAction): Promise<void> {
  let state = useOfficeStore.getState();
  if (state.activeSession?.id !== action.sessionId || state.wsStatus !== 'connected') return;
  if (action.type === 'receipt') {
    // External Git commits do not emit a kernel event or change the stored run revision.
    // Read the live projection before leaving the office, never an old green receipt.
    if (state.recoveryPending) return;
    const { activeSession, viewMode } = state;
    await state.refreshRecoveries();
    state = useOfficeStore.getState();
    if (state.activeSession?.id !== action.sessionId || state.activeSession.workspacePath !== activeSession.workspacePath ||
        state.wsStatus !== 'connected' || !state.stageFloatOpen || state.viewMode !== viewMode ||
        state.recoveryLoading || state.recoveryPending || state.recoveryError) return;
  }
  const live = deskSignals(action.sessionId, state.messages, state.threads, state.deliveries, true);
  const target = live.actions.find(a => a.key === action.key);
  if (!target) return;
  state.closeStageFloat();
  if (target.type === 'thread') {
    state.selectThread(target.threadId, true, true, 'terminal');
  } else if (target.type === 'approval') {
    useOfficeStore.setState({ planFocus: target.messageId, historyDrawerOpen: false });
  } else {
    useOfficeStore.setState({ deliveryFocus: target.runId, selectedRunId: target.runId, historyDrawerOpen: false });
    requestAnimationFrame(() => {
      const current = useOfficeStore.getState();
      if (current.activeSession?.id !== target.sessionId || current.deliveryFocus !== target.runId) return;
      const card = Array.from(document.querySelectorAll<HTMLElement>('[data-delivery-run]'))
        .find(el => el.dataset.deliveryRun === target.runId && el.getClientRects().length > 0);
      card?.scrollIntoView({ block: 'center' });
      card?.focus({ preventScroll: true });
    });
  }
}

/** 「看过程」: selects the member's thread and opens its live terminal output in the inspector. */
export function openProcess(threadId: string): void {
  useOfficeStore.getState().selectThread(threadId, true, true, 'terminal');
}

/** 「找他」: puts an @mention of the member into the message box. */
export function mention(mentionName: string): void {
  useOfficeStore.getState().requestInsertMention(mentionName);
}
