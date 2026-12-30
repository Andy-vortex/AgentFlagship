// Reads the store once for the whole view and turns it into members: same sources as the 2D view.
import { useMemo } from 'react';
import { deskSignals } from '../../utils/deskSignals';
import { newestRun } from '../../utils/threadBatches';
import { useOfficeStore } from '../../store/useOfficeStore';
import { deriveMembers, type OfficeMember } from '../logic/members.ts';
import { batchNames } from '../logic/inbox.ts';

export interface OfficeData {
  members: OfficeMember[];
  signals: ReturnType<typeof deskSignals>;
  connected: boolean;
  impacted: ReadonlySet<string>;
  /** What each receipt's batch is called on the pending strip (logic/inbox.ts), by run id. */
  batches: ReadonlyMap<string, string>;
}

export function useOfficeData(): OfficeData {
  const activeSession = useOfficeStore(s => s.activeSession);
  const agents = useOfficeStore(s => s.agents);
  const threads = useOfficeStore(s => s.threads);
  const messages = useOfficeStore(s => s.messages);
  const deliveries = useOfficeStore(s => s.deliveries);
  const connected = useOfficeStore(s => s.wsStatus === 'connected');
  const impact = useOfficeStore(s => s.impactFocus);

  const sessionId = activeSession?.id;
  const signals = useMemo(() => deskSignals(sessionId, messages, threads, deliveries, connected),
    [sessionId, messages, threads, deliveries, connected]);

  // What everybody is at now, so the newest run, also while the chart shows an older one.
  const current = useMemo(() => threads.filter(t => t.sessionId === sessionId), [threads, sessionId]);
  const latestThreads = useMemo(() => newestRun(current), [current]);

  const members = useMemo(() => deriveMembers({
    agents,
    threads: latestThreads,
    supervisorAgentId: activeSession?.supervisorAgentId,
    planStatus: activeSession?.planStatus ?? 'IDLE',
    signals,
    connected,
  }), [agents, latestThreads, activeSession?.supervisorAgentId, activeSession?.planStatus, signals, connected]);

  const impacted = useMemo(() => {
    const set = new Set<string>();
    if (!impact) return set;
    for (const m of members) if (m.threadId && impact.threads.includes(m.threadId)) set.add(m.id);
    // Those of an older run too: they are named one by one.
    for (const t of current) if (impact.threads.includes(t.id)) set.add(t.agentId);
    return set;
  }, [impact, members, current]);

  const batches = useMemo(() => batchNames(sessionId, deliveries, messages, threads), [sessionId, deliveries, messages, threads]);

  return { members, signals, connected, impacted, batches };
}
