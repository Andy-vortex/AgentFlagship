import type { AgentInfo, ThreadNode, ThreadStatus } from '@agent-office/shared';

/**
 * What a thread is shown as. That the kernel has a member paused is a state of its own, not an addition to RUNNING, and
 * neither is a task that the user ended a kind of failure: every place that says in words, with an icon or by moving what a
 * member is doing takes it from here (test/shown-status.test.ts lists the places that look at the kernel's own status
 * instead, and why).
 */
export type ShownStatus = ThreadStatus | 'PAUSED' | 'ENDED';

/** What a task that the user ended is called, wherever its state is told. */
export const ENDED_WORD = '已中止';

type Told = Pick<ThreadNode, 'status' | 'paused' | 'reworkReason'> & { receipt?: Pick<NonNullable<ThreadNode['receipt']>, 'summary'> };

/** Whether the user ended this task, by the reason that the kernel writes then, or by its receipt (all of them stopped at once). */
export function endedByUser(t: Omit<Told, 'paused'>): boolean {
  return t.status === 'FAILED' && (t.reworkReason === '用户手动终止' || t.receipt?.summary === '任务已被用户手动终止');
}

const AT_WORK: ReadonlySet<ShownStatus> = new Set(['DISPATCHING', 'RUNNING', 'REVIEWING', 'REWORKING']);

export function shownStatus(t: Told): ShownStatus {
  if (endedByUser(t)) return 'ENDED';
  return t.paused && AT_WORK.has(t.status) ? 'PAUSED' : t.status;
}

/** Somebody is doing it right now: not queued, not over, not paused. */
export const isAtWork = (t: Told): boolean => AT_WORK.has(shownStatus(t));

/** Some of its processes stand and the others go on: a pause or a resume that was done in part. It is at work, too. */
export const isPartlyPaused = (t: Pick<ThreadNode, 'status' | 'partlyPaused'>): boolean => !!t.partlyPaused && AT_WORK.has(t.status);

export const isPaused = (t: Told): boolean => shownStatus(t) === 'PAUSED';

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
