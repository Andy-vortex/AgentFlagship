import type { AgentInfo, ThreadNode, ThreadStatus } from '@agent-office/shared';

/**
 * What a thread is shown as. That the kernel has a member paused is a state of its own, not an addition to RUNNING: every
 * place that says in words, with an icon or by moving what a member is doing takes it from here (test/shown-status.test.ts
 * lists the places that look at the kernel's own status instead, and why).
 */
export type ShownStatus = ThreadStatus | 'PAUSED';

const AT_WORK: ReadonlySet<ShownStatus> = new Set(['DISPATCHING', 'RUNNING', 'REVIEWING', 'REWORKING']);

export function shownStatus(t: Pick<ThreadNode, 'status' | 'paused'>): ShownStatus {
  return t.paused && AT_WORK.has(t.status) ? 'PAUSED' : t.status;
}

/** Somebody is doing it right now: not queued, not over, not paused. */
export const isAtWork = (t: Pick<ThreadNode, 'status' | 'paused'>): boolean => AT_WORK.has(shownStatus(t));

export const isPaused = (t: Pick<ThreadNode, 'status' | 'paused'>): boolean => shownStatus(t) === 'PAUSED';

/** A run in which nobody goes on because whoever is at it is paused. */
export function isRunPaused({ sessionId, runId }: { sessionId: string; runId: string }, threads: readonly ThreadNode[]): boolean {
  // The kernel does not name the run of a thread: then nobody of the whole conversation may go on.
  const own = threads.filter((t) => (t.runId ? t.runId === runId : t.sessionId === sessionId));
  return own.some(isPaused) && !own.some(isAtWork);
}

const AGENT_AT_WORK = new Set(['RUNNING', 'REWORKING', 'PLANNING', 'AWAITING_PLAN_APPROVAL']);

/** Whether a member is busy. The kernel calls it RUNNING while its process is there, which a paused one's is. */
export function isAgentBusy(agent: Pick<AgentInfo, 'id' | 'status' | 'currentTaskPaused'>, threads: readonly ThreadNode[]): boolean {
  const own = threads.filter((t) => t.agentId === agent.id);
  if (own.some(isAtWork)) return true;
  if (agent.status === 'RUNNING' || agent.status === 'REWORKING') return !agent.currentTaskPaused && !own.some(isPaused);
  return AGENT_AT_WORK.has(agent.status);
}

/** 「03:07」, 「1:02:07」: how long since `since`. */
export function clockSince(since: number, now: number): string {
  const s = Math.max(0, Math.floor((now - since) / 1000));
  const two = (n: number) => String(n).padStart(2, '0');
  return `${s >= 3600 ? `${Math.floor(s / 3600)}:` : ''}${two(Math.floor(s / 60) % 60)}:${two(s % 60)}`;
}
