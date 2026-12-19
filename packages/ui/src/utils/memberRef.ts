// A member named by whatever a plan or a thread carries (an agent id like 「codex」, the @name, or the
// tool's display name), resolved to the agent id, so the screen can show the member's display name
// (world/hooks useMemberNames) instead of a lowercase id.
import type { AgentInfo } from '@agent-office/shared';

/** The agent id `ref` names, or null when no member matches. Case does not matter. */
export function resolveMemberId(agents: readonly Pick<AgentInfo, 'id' | 'name' | 'displayName'>[], ref: string | undefined | null): string | null {
  const key = (ref ?? '').trim().toLowerCase();
  if (!key) return null;
  const hit =
    agents.find((a) => a.id.toLowerCase() === key) ??
    agents.find((a) => (a.name ?? '').toLowerCase() === key) ??
    agents.find((a) => (a.displayName ?? '').toLowerCase() === key);
  return hit?.id ?? null;
}
