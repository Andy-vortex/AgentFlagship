// What the shop can show in the office before it is bought (block U3b): clothes and things on a member, decor in the
// room. Only the picture changes; nothing is stored or sent. Pure; test/office3d/itemPreview.test.ts.
import type { DecorSlot, GearSlot, WorldCatalogItem } from '@agent-office/shared/world';
import type { LookPlace } from './appearance.ts';
import { DECOR_SLOTS, lookupDecor, type DecorChoice } from './decor.ts';
import { drawnLook } from './wardrobe.ts';

export type ItemPreview =
  | { kind: 'look'; place: LookPlace | GearSlot; assetKey: string }
  | { kind: 'decor'; slot: DecorSlot; assetKey: string };

/** How to show an item in the office; null when this build cannot draw it, or it has no single place (furniture, rooms). */
export function previewOf(item: Pick<WorldCatalogItem, 'category' | 'slot' | 'decorSlot' | 'assetKey'>): ItemPreview | null {
  const { assetKey, slot, decorSlot } = item;
  if ((item.category === 'apparel' || item.category === 'gear') && slot) {
    return drawnLook(assetKey, slot) ? { kind: 'look', place: slot as LookPlace | GearSlot, assetKey } : null;
  }
  if (item.category === 'decor' && decorSlot) return lookupDecor(assetKey, decorSlot) ? { kind: 'decor', slot: decorSlot, assetKey } : null;
  return null;
}

/**
 * The decor keys of the room: the ones in use (the kernel's `layout.decor`), with the one being looked at (or
 * those of a whole set) in its place. The same object for the same keys is up to the caller (hooks/useRoomDecor.ts).
 */
export function decorChoiceOf(inUse: Partial<Record<DecorSlot, { assetKey: string }>> | null | undefined, preview: { slot: DecorSlot; assetKey: string } | ReadonlyArray<{ slot: DecorSlot; assetKey: string }> | null): DecorChoice {
  const looking = [preview ?? []].flat();
  const choice: DecorChoice = {};
  for (const slot of DECOR_SLOTS) {
    const key = looking.find(p => p.slot === slot)?.assetKey ?? inUse?.[slot]?.assetKey;
    if (key !== undefined) choice[slot] = key;
  }
  return choice;
}
