// What of the small world the office plan needs, from the world data the page already has (block U1).
// THE one place that turns world data into the office's world: derives the level from the treasury's
// ROOM_CHAIN inventory (matching WorldLayout.level, since room purchases update inventory via LEDGER_APPENDED).
import type { OwnedItem } from '@agent-office/shared';
import { DEFAULT_OFFICE_WORLD, MAX_LEVEL, type OfficeLevel, type OfficeWorld, type SeatInfo } from './officePlan.ts';

/** Room expansions in the order the kernel sells them; the kernel refuses them out of order. */
export const ROOM_CHAIN = ['room.open-plan', 'room.lounge', 'room.meeting-room', 'room.rooftop', 'room.lobby', 'room.executive'] as const;

/** How many of ROOM_CHAIN the treasury owns, counted from the first one (a gap stops the count). */
export function officeLevelOf(inventory: readonly Pick<OwnedItem, 'itemId' | 'owner'>[]): OfficeLevel {
  const owned = new Set<string>();
  for (const item of inventory) {
    if (item.owner === 'treasury') owned.add(item.itemId);
  }
  let level = 0;
  for (const id of ROOM_CHAIN) {
    if (!owned.has(id)) break;
    level++;
  }
  return level as OfficeLevel;
}

/** Level 0 unless the world is ready; facilities = treasury-owned item ids starting with 'facility.'. */
export function officeWorldOf(status: string, inventory: readonly Pick<OwnedItem, 'itemId' | 'owner'>[]): OfficeWorld {
  if (status !== 'ready') return DEFAULT_OFFICE_WORLD;
  const facilities = new Set<string>();
  for (const item of inventory) {
    if (item.owner === 'treasury' && item.itemId.startsWith('facility.')) facilities.add(item.itemId);
  }
  return { level: officeLevelOf(inventory), facilities };
}

/**
 * Test-only page switch, like __AO_OFFICE3D_TEAM__: a whole number 0–6 on window.__AO_OFFICE3D_LEVEL__,
 * else null. Only the page's own code can set it; it is never stored, never sent, and never reads from
 * the kernel or the URL.
 */
export function levelOverride(globalObject: unknown): OfficeLevel | null {
  const v = (globalObject as { __AO_OFFICE3D_LEVEL__?: unknown } | undefined)?.__AO_OFFICE3D_LEVEL__;
  return typeof v === 'number' && Number.isInteger(v) && v >= 0 && v <= MAX_LEVEL ? (v as OfficeLevel) : null;
}

/** Nobody has a position: everyone sits by the plain rule (positions come from logic/positions.ts). */
export const NO_SEAT_HINTS: ReadonlyMap<string, SeatInfo> = new Map();
