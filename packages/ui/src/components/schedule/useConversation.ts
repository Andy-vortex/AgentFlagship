import { useOfficeStore } from '../../store/useOfficeStore';
import type { Conversation } from './scheduleText.ts';

/** The kernel's `ACTIVE_THREAD_STATUSES`: a member that has one of these keeps a scheduled run away. */
const AT_WORK = ['PENDING', 'DISPATCHING', 'RUNNING', 'REVIEWING', 'REWORKING'];

/** What the gate of a scheduled run looks at in the conversation on screen, as it stands now. */
export function useConversation(): Conversation {
  const approval = useOfficeStore((s) => s.activeSession?.requirePlanApproval ?? false);
  const planWaits = useOfficeStore((s) => s.messages.some((m) => m.type === 'PLAN_APPROVAL_CARD' && m.planPayload?.status === 'PENDING'));
  const working = useOfficeStore((s) => s.activeSession?.planStatus === 'PLANNING' || s.activeSession?.planStatus === 'EXECUTING'
    || s.threads.some((t) => t.sessionId === s.activeSession?.id && AT_WORK.includes(t.status)));
  return { approval, planWaits, working };
}
