import { apiClient } from '../api/client';
import { createFolderLookup } from '../utils/localFolderProject';

/** A plan card that waits for the user, in the folder of its session: another folder is another question. */
export const cardKey = (workspace: string, sessionId: string, planId: string, messageId: string): string =>
  JSON.stringify([workspace, sessionId, planId, messageId]);

/**
 * What the kernel has to tell on a plan card beside the plan, and the digest its approval brings back: one lookup for
 * the app. The cards read it, the office WebSocket (useOfficeStore) tells it of changes.
 */
export const folderLookup = createFolderLookup((key, signal) => {
  const [, sessionId, planId, messageId] = JSON.parse(key) as string[];
  return apiClient.planCard(sessionId, planId, messageId, signal);
});
