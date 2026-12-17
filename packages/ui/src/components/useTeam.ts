import { useMemo } from 'react';
import type { AgentInfo, PlanPayload, ThreadNode } from '@agent-office/shared';
import { useOfficeStore } from '../store/useOfficeStore';
import { groupThreadsIntoRuns } from '../utils/threadBatches';
import { latestPlan, memberPresence, type MemberPresence } from '../utils/teamVoice';

export interface TeamMember {
  agent: AgentInfo;
  isLeader: boolean;
  presence: MemberPresence;
}

export interface TeamView {
  leader?: AgentInfo;
  /** 名单：带队的在最前，然后是能叫到的，最后是没配置好的在线模型 */
  members: TeamMember[];
  /** 没装的本机工具只计数，不占名单 */
  notInstalled: number;
  latestThreads: ThreadNode[];
  plan?: PlanPayload;
}

export function useTeam(): TeamView {
  const agents = useOfficeStore((s) => s.agents);
  const activeSession = useOfficeStore((s) => s.activeSession);
  const threads = useOfficeStore((s) => s.threads);
  const messages = useOfficeStore((s) => s.messages);

  const leader = useMemo(
    () =>
      agents.find((a) => a.id === activeSession?.supervisorAgentId) ??
      agents.find((a) => a.isSupervisor) ??
      agents[0],
    [agents, activeSession?.supervisorAgentId],
  );
  const latestThreads = useMemo(() => groupThreadsIntoRuns(threads)[0]?.threads ?? [], [threads]);
  const plan = useMemo(() => latestPlan(messages), [messages]);

  return useMemo(() => {
    const visible = agents.filter((a) => a.installed || a.kind === 'api');
    const ordered = [...visible].sort((a, b) => {
      const lead = Number(b.id === leader?.id) - Number(a.id === leader?.id);
      if (lead) return lead;
      const ready = Number(b.installed) - Number(a.installed);
      if (ready) return ready;
      return a.displayName.localeCompare(b.displayName);
    });
    return {
      leader,
      latestThreads,
      plan,
      notInstalled: agents.filter((a) => a.kind === 'cli' && !a.installed).length,
      members: ordered.map((agent) => {
        const isLeader = agent.id === leader?.id;
        return { agent, isLeader, presence: memberPresence({ agent, isLeader, latestThreads, plan }) };
      }),
    };
  }, [agents, leader, latestThreads, plan]);
}
