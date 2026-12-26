// What became of a line for a member after its answer had said that nobody knows yet (`THREAD_INPUT_SETTLED`, ws.md). It is
// told to every page; whoever sent the line here takes it in (components/injectionDrafts.ts).
import type { WsServerEvent } from '@agent-office/shared';

export type SettledInput = Extract<WsServerEvent, { type: 'THREAD_INPUT_SETTLED' }>;

const listeners = new Set<(event: SettledInput) => void>();

export function onSettledInput(listener: (event: SettledInput) => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export function routeSettledInput(event: WsServerEvent): boolean {
  if (event.type !== 'THREAD_INPUT_SETTLED') return false;
  for (const listener of listeners) listener(event);
  return true;
}
