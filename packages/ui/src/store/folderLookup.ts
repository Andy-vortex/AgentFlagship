import type { PlanApproveRequest, PlanPayload, TeamChoice } from '@agent-office/shared';
import { apiClient } from '../api/client';
import { createFolderLookup } from '../utils/localFolderProject';

/** What the user chose on the card, named as the approval names it. */
export type Chosen = Pick<PlanApproveRequest, 'dispatchSelection'> & { teamChoice?: Pick<TeamChoice, 'stamp'> };

/**
 * A plan card that waits for the user, as it stands: another folder, another version of the plan or another choice of
 * members on it is another question, whose answer is not there yet. So the approve button goes off with each of them.
 */
export const cardKey = (workspace: string, sessionId: string, plan: Pick<PlanPayload, 'planId' | 'revisionCount'>, messageId: string, chosen?: Chosen): string =>
  JSON.stringify([workspace, sessionId, plan.planId, messageId, plan.revisionCount, chosen ?? null]);

/**
 * What the kernel has to tell on a plan card beside the plan, and the digest its approval brings back: one lookup for
 * the app. The cards read it, the office WebSocket (useOfficeStore) tells it of changes.
 */
export const folderLookup = createFolderLookup((key, signal) => {
  const [, sessionId, planId, messageId, , chosen] = JSON.parse(key) as [string, string, string, string, number, Chosen | null];
  return apiClient.planCard(sessionId, planId, messageId, signal, chosen ?? undefined);
});
