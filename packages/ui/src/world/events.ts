// Routes the world events from the office WebSocket to the world store.
// useOfficeStore.handleWsEvent calls routeWorldEvent first and stops when it returns true.
// The merge rules (revision, ledger id, queueing during a snapshot) live in model.ts.
import type { WorldServerEvent } from '@agent-office/shared';
import { useWorldStore } from './store.ts';

const WORLD_EVENT_TYPES: ReadonlySet<string> = new Set<WorldServerEvent['type']>([
  'WORLD_PROFILE_UPDATED',
  'MEMBER_PROFILE_UPDATED',
  'LEDGER_APPENDED',
  'WORLD_LAYOUT_UPDATED',
  'WORLD_MILESTONE',
]);

/** A world event with the fields the store reads; anything else (a malformed frame) is not. */
export function isWorldServerEvent(event: unknown): event is WorldServerEvent {
  if (!event || typeof event !== 'object') return false;
  const e = event as Record<string, unknown>;
  if (typeof e.type !== 'string' || !WORLD_EVENT_TYPES.has(e.type)) return false;
  const obj = (v: unknown) => Boolean(v) && typeof v === 'object';
  switch (e.type) {
    case 'WORLD_PROFILE_UPDATED':
      return obj(e.world) && typeof (e.world as { revision?: unknown }).revision === 'number';
    case 'MEMBER_PROFILE_UPDATED':
      return obj(e.member) && typeof (e.member as { agentId?: unknown }).agentId === 'string'
        && typeof (e.member as { revision?: unknown }).revision === 'number';
    case 'WORLD_LAYOUT_UPDATED': {
      const layout = e.layout as { revision?: unknown; placements?: unknown; decor?: unknown };
      return obj(e.layout) && typeof layout.revision === 'number' && Array.isArray(layout.placements) && obj(layout.decor);
    }
    case 'WORLD_MILESTONE':
      return Array.isArray(e.milestones) && e.milestones.every((m) => obj(m) && typeof (m as { id?: unknown }).id === 'string'
        && ((m as { agentId?: unknown }).agentId === null || typeof (m as { agentId?: unknown }).agentId === 'string'));
    default:
      return Array.isArray(e.entries) && obj(e.balances) && (e.acquired === undefined || Array.isArray(e.acquired));
  }
}

/**
 * Hand a WebSocket event to the world store. Returns true when the event is a world event type
 * (handled, or dropped as malformed), false for every other type, which the caller handles or
 * ignores as before. Never throws.
 */
export function routeWorldEvent(event: { type: string }): boolean {
  if (!event || typeof event !== 'object' || !WORLD_EVENT_TYPES.has(event.type)) return false;
  if (isWorldServerEvent(event)) useWorldStore.getState().receiveEvent(event);
  return true;
}
