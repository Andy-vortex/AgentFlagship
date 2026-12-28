import type { ThreadNode, WsServerEvent } from '@agent-office/shared';
import { threadNow, type Signals } from './memberState.ts';
import { isPaused, partlyAmong, shownStatus, stateNamed, type ShownStatus } from './shownStatus.ts';

export type FlowEvent = Extract<WsServerEvent, {type: 'THREAD_HANDOFF' | 'BATCH_REVIEW_UPDATED'}>;

export function recordFlowEvent(events: FlowEvent[], incoming: FlowEvent): FlowEvent[] {
  const previous = events.find(e => e.sessionId === incoming.sessionId && e.runId === incoming.runId &&
    (incoming.type === 'BATCH_REVIEW_UPDATED' ? e.type === incoming.type :
      e.type === incoming.type && e.fromThreadId === incoming.fromThreadId && e.toThreadId === incoming.toThreadId));
  if (previous && previous.timestamp > incoming.timestamp) return events;
  return [...events.filter(e => e !== previous), incoming].slice(-512);
}

/** The edge from the supervisor to a member: its state, and what is written on it. */
export function flowEdge(t: ThreadNode): { status: ShownStatus; label: string | null } {
  const status = shownStatus(t);
  return { status, label: t.status === 'PENDING' ? t.latestLine || '等待派发' : stateNamed(status).edge };
}

export function flowSummary(threads: ThreadNode[], events: FlowEvent[], signals: Signals | null) {
  const nodes = new Map(threads.map(t => [t.id, t]));
  const reviews: Extract<FlowEvent, {type: 'BATCH_REVIEW_UPDATED'}>[] = [];
  const handoffs: Extract<FlowEvent, {type: 'THREAD_HANDOFF'}>[] = [];
  for (const event of events) {
    const matches = (t?: ThreadNode) => t?.sessionId === event.sessionId && t.runId === event.runId;
    if (event.type === 'BATCH_REVIEW_UPDATED') {
      if (threads.some(matches)) reviews.push(event);
    } else if (event.fromThreadId !== event.toThreadId && matches(nodes.get(event.fromThreadId)) && matches(nodes.get(event.toThreadId))) {
      handoffs.push(event);
    }
  }
  const running = threads.filter(t => threadNow(t, signals).tone === 'working');
  return {
    total: threads.length,
    members: new Set(running.map(t => t.agentId).filter(Boolean)).size,
    running: running.length,
    paused: threads.filter(isPaused).length,
    partly: partlyAmong(threads),
    waiting: threads.filter(t => t.status === 'PENDING').length,
    handoffs, reviews,
  };
}

export function tokenSourceLabel(source: ThreadNode['tokenSource']) {
  return source ? { estimated: '估算', api: 'API', cli: 'CLI', mixed: '混合' }[source] : '来源未知';
}
