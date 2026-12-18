// Member names in the command palette: the world's display name when the small world is loaded and the
// member has one there, otherwise the tool's own name, exactly as before.
import type { WorldMemberProfile } from '@agent-office/shared';
import { selectMemberDisplayName, type WorldData } from '../world/model.ts';

export type WorldMemberNames = Readonly<Record<string, Pick<WorldMemberProfile, 'displayName'>>> | null;

/** `members` is null while the world is not loaded (or the kernel has no world routes). */
export function paletteMemberName(members: WorldMemberNames, agentId: string, toolName: string): string {
  if (!members) return toolName;
  return selectMemberDisplayName({ members } as unknown as WorldData, agentId, [{ id: agentId, displayName: toolName }]);
}

/**
 * The second line of a supervisor entry: the handle used for @mentions, with the tool's name in front
 * when the member goes by another name in the world (so searching for the tool still finds it).
 */
export function paletteMemberSubtitle(shownName: string, toolName: string, handle: string): string {
  return shownName === toolName ? `@${handle}` : `${toolName} · @${handle}`;
}
