import { useMemo } from 'react';
import type { AgentInfo, PlanPayload, ThreadNode } from '@agent-office/shared';
import { useOfficeStore } from '../store/useOfficeStore';
import { deskSignals } from '../utils/deskSignals';
import { groupThreadsIntoRuns } from '../utils/threadBatches';
import type { MemberNow } from '../utils/memberState';
import { latestPlan, memberPresence, presenceBeforeDisconnect, type MemberPresence } from '../utils/teamVoice';
import { deriveMembers } from '../office3d/logic/members.ts';

export interface TeamMember {
  agent: AgentInfo;
  isLeader: boolean;
  presence: MemberPresence;
  /** Before the disconnect too: whom the presence is told of. */
  now?: MemberNow;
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
  const deliveries = useOfficeStore((s) => s.deliveries);
  // Without the kernel the sentences are the state from before the disconnect and say so.
  const connected = useOfficeStore((s) => s.wsStatus === 'connected');

  const leader = useMemo(
    () =>
      agents.find((a) => a.id === activeSession?.supervisorAgentId) ??
      agents.find((a) => a.isSupervisor) ??
      agents[0],
    [agents, activeSession?.supervisorAgentId],
  );
  const sessionId = activeSession?.id;
  const planStatus = activeSession?.planStatus ?? 'IDLE';
  const latestThreads = useMemo(() => {
    const own = sessionId ? threads.filter((t) => t.sessionId === sessionId) : threads;
    return groupThreadsIntoRuns(own)[0]?.threads ?? [];
  }, [threads, sessionId]);
  const plan = useMemo(() => latestPlan(messages), [messages]);
  // Derive live member states through office3d/logic/members.ts so the left rail agrees with 3D and the roster.
  // Always pass connected: true here so presenceBeforeDisconnect can prefix 「断开前：」 onto the pre-disconnect state.
  const officeById = useMemo(() => {
    const signals = deskSignals(sessionId, messages, threads, deliveries, true);
    const derived = deriveMembers({
      agents,
      threads: latestThreads,
      supervisorAgentId: leader?.id,
      planStatus,
      signals,
      connected: true,
    });
    return new Map(derived.map((m) => [m.id, m]));
  }, [sessionId, planStatus, agents, deliveries, latestThreads, leader?.id, messages, threads]);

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
        const presence = memberPresence({ agent, isLeader, latestThreads, plan, officeMember: officeById.get(agent.id) });
        return { agent, isLeader, now: officeById.get(agent.id)?.now, presence: connected ? presence : presenceBeforeDisconnect(presence) };
      }),
    };
  }, [agents, connected, leader, latestThreads, officeById, plan]);
}
