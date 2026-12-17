// Profile of a member (display name, real tool name, avatar, character model). Until profiles can be
// edited, the display name is the tool's own name. The character model is chosen from the member id
// so it stays the same across sessions; members on screen share a model only when all 8 are in use.
import { useMemo } from 'react';
import { getCliTheme } from '../../utils/cliTheme';
import { useOfficeStore } from '../../store/useOfficeStore';
import { assignCharacterModels, buildProfile, type MemberProfile } from '../logic/profile.ts';

/**
 * Profiles for the given members. Models are assigned across every known agent plus these ids, so a
 * member gets the same person here, in the card and in any other caller.
 */
export function useMemberProfiles(ids: readonly string[], toolNames?: ReadonlyMap<string, string>): Map<string, MemberProfile> {
  const agents = useOfficeStore(s => s.agents);
  const key = ids.join('\n');
  return useMemo(() => {
    const list = key ? key.split('\n') : [];
    const models = assignCharacterModels([...agents.map(a => a.id), ...list]);
    const byId = new Map(agents.map(a => [a.id, a]));
    const out = new Map<string, MemberProfile>();
    for (const id of list) {
      const agent = byId.get(id);
      const toolName = agent?.displayName || agent?.name || toolNames?.get(id) || id;
      const theme = getCliTheme(`${id} ${toolName}`, agent?.kind);
      out.set(id, buildProfile({ id, toolName, kind: agent?.kind }, models.get(id)!, theme));
    }
    return out;
  }, [agents, key, toolNames]);
}

/** Profile of one member (`cliId` is the agent id). */
export function useMemberProfile(cliId: string): MemberProfile | undefined {
  return useMemberProfiles([cliId]).get(cliId);
}
