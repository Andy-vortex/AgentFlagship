import type { AgentInfo } from '@agent-office/shared';
import { useOfficeStore } from '../../store/useOfficeStore';
import { useMemberName } from '../../world/hooks';

export interface Supervisor {
  id: string;
  /** Not known while the members are not loaded, or when it is gone. */
  agent: AgentInfo | undefined;
  name: string;
}

/** Who leads the conversation on screen: a due sentence is answered by that member, or waits for the user (scheduleText.ts `costText`). */
export function useSupervisor(): Supervisor {
  const id = useOfficeStore((s) => s.activeSession?.supervisorAgentId ?? '');
  const agent = useOfficeStore((s) => s.agents.find((a) => a.id === id));
  const { name } = useMemberName(id);
  return { id, agent, name: name || id };
}
