import type { ChatMessage, TimelinePage } from '@agent-office/shared';
// Runtime values come straight from the file: the package entry re-exports with .js suffixes,
// which node --experimental-strip-types (the UI test runner) cannot resolve. Same as world/api.ts.
import { TIMELINE_SIZE, isTimelineNoise } from '../../../shared/src/protocol.ts';

interface WindowState { messages: ChatMessage[]; history?: TimelinePage }

export function isVisible(m: ChatMessage) {
  return m.type !== 'THREAD_CARD' && !(m.type === 'SYSTEM_EVENT' && isTimelineNoise(m.content));
}

export function isPinned(m: ChatMessage) {
  return m.planPayload?.status === 'PENDING' || m.streaming || (m.type === 'SUPERVISOR_PLAN' && !m.planPayload);
}

export function viewingPast(history: TimelinePage) {
  return history.start + history.ids.length < history.total;
}

// Page requests read persisted messages, not in-flight text chunks from this socket.
export function carryStreams(current: ChatMessage[], incoming: ChatMessage[], history: TimelinePage) {
  const streams = new Map(current.filter(m => m.streaming).map(m => [m.id, m]));
  if (!streams.size) return { messages: incoming, history };
  const versions = { ...history.versions };
  for (const id of streams.keys()) delete versions[id];
  const messages = incoming.map(m => {
    const live = streams.get(m.id);
    streams.delete(m.id);
    return live ?? m;
  });
  messages.push(...streams.values());
  messages.sort((a, b) => a.timestamp - b.timestamp);
  return { messages, history: { ...history, versions } };
}

export function restoreWindow(current: ChatMessage[], incoming: ChatMessage[], order: string[]) {
  const byId = new Map(current.map(m => [m.id, m]));
  for (const m of incoming) byId.set(m.id, m);
  const result: ChatMessage[] = [];
  for (const id of order) {
    const message = byId.get(id);
    if (!message) return null;
    result.push(message);
  }
  return result;
}

// Only database snapshots prove persisted content. Invalidate fingerprints on all live edits.
export function liveWindow(state: WindowState, incoming: ChatMessage, added: boolean): WindowState {
  const { history, messages } = state;
  const exists = messages.some(m => m.id === incoming.id);
  const next = exists ? messages.map(m => m.id === incoming.id ? incoming : m) : [...messages, incoming];
  if (!history) return { messages: next };
  const versions = { ...history.versions };
  delete versions[incoming.id];
  const ids = history.ids.slice();
  let { start, total } = history;
  if (added && !exists && isVisible(incoming)) {
    total++;
    if (!viewingPast(history)) {
      ids.push(incoming.id);
      if (ids.length > TIMELINE_SIZE) {
        ids.shift();
        start++;
      }
    }
  }
  const retained = new Set(ids);
  const visible = next.filter(m => retained.has(m.id) || (isVisible(m) && isPinned(m)));
  const known = new Set(visible.map(m => m.id));
  for (const id of Object.keys(versions)) if (!known.has(id)) delete versions[id];
  return { messages: visible, history: { ids, start, total, versions } };
}
