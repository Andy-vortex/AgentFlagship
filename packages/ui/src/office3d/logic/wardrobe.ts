// 换装 (block B15, design 6.7): what one member can put on in each place of a look, what they wear now,
// and what equipping or emptying a slot means. Equipping is free and goes through the world data layer
// (world/store.ts equip / unequip); trying on an item the member does not own only changes the picture
// (hooks/useMemberProfile.ts setLookPreview) and is never stored. Pure; test/office3d/wardrobe.test.ts.
import type { ApparelSlot, EquippedItem, OwnedItem, WorldCatalog, WorldCatalogItem, WorldMemberProfile } from '@agent-office/shared';
import { SLOTS, lookupAsset, type LookPlace } from './appearance.ts';

export const PLACE_LABEL: Record<LookPlace, string> = {
  character: '人物',
  top: '上衣',
  bottom: '下装',
  head: '头饰',
  face: '眼镜',
  desk: '工位摆件',
};

export interface WardrobeChoice {
  itemId: string;
  name: string;
  assetKey: string;
  /** This build can draw it; otherwise it is worn in the data but the default look shows. */
  drawable: boolean;
  /** The member's copy (owned choices only). */
  ownedId?: string;
  equipped: boolean;
  retired: boolean;
}

export interface WardrobeSlot {
  slot: ApparelSlot;
  label: string;
  equipped: EquippedItem | null;
  /** Copies this member owns, for this slot, in catalog order. */
  owned: WardrobeChoice[];
  /** Items of this slot the member does not own and could try on (not retired), in catalog order. */
  tryOn: WardrobeChoice[];
}

interface WardrobeData {
  members: Record<string, WorldMemberProfile>;
  inventory: readonly OwnedItem[];
  catalog: Pick<WorldCatalog, 'items'> | null;
}

/** The five equipment slots of one member, with what is owned, worn and could be tried on. */
export function wardrobeSlots(data: WardrobeData, agentId: string): WardrobeSlot[] {
  const items = data.catalog?.items ?? [];
  const byId = new Map(items.map(i => [i.id, i]));
  const equipment = data.members[agentId]?.equipment ?? {};
  const mine = data.inventory.filter(o => o.owner === `member:${agentId}`);
  return SLOTS.map((slot): WardrobeSlot => {
    const equipped = equipment[slot] ?? null;
    const owned: WardrobeChoice[] = [];
    for (const copy of mine) {
      const item = byId.get(copy.itemId);
      if (!item || item.slot !== slot) continue;
      owned.push(choice(item, slot, equipped?.ownedId === copy.id, copy.id));
    }
    owned.sort((a, b) => items.findIndex(i => i.id === a.itemId) - items.findIndex(i => i.id === b.itemId));
    const ownedIds = new Set(owned.map(o => o.itemId));
    const tryOn = items
      .filter(i => i.category === 'apparel' && i.slot === slot && !i.retired && !ownedIds.has(i.id))
      .map(i => choice(i, slot, false));
    return { slot, label: PLACE_LABEL[slot], equipped, owned, tryOn };
  });
}

function choice(item: WorldCatalogItem, place: LookPlace, equipped: boolean, ownedId?: string): WardrobeChoice {
  return {
    itemId: item.id,
    name: item.name,
    assetKey: item.assetKey,
    drawable: lookupAsset(item.assetKey, place) !== null,
    ...(ownedId ? { ownedId } : {}),
    equipped,
    retired: item.retired === true,
  };
}

/** The free characters of the catalog, with the member's current choice marked. */
export function characterChoices(data: WardrobeData, agentId: string): WardrobeChoice[] {
  const current = data.members[agentId]?.characterKey ?? null;
  return (data.catalog?.items ?? [])
    .filter(i => i.category === 'character' && !i.retired)
    .map(i => choice(i, 'character', i.id === current));
}

export type EquipStep = { kind: 'equip'; slot: ApparelSlot; ownedId: string } | { kind: 'unequip'; slot: ApparelSlot };

/** Clicking an owned item: put it on, or take it off when it is the one worn (back to the default). */
export function toggleStep(slot: ApparelSlot, equipped: EquippedItem | null, ownedId: string): EquipStep {
  return equipped?.ownedId === ownedId ? { kind: 'unequip', slot } : { kind: 'equip', slot, ownedId };
}

/** What a screen reader and the tooltip say for an owned choice. */
export function choiceLabel(c: WardrobeChoice, place: LookPlace): string {
  const state = c.equipped ? '正在穿，点一下换回默认' : '点一下穿上';
  const missing = c.drawable ? '' : '（这件还没有外观，穿上后先显示默认样子）';
  return `${PLACE_LABEL[place]}：${c.name}，${state}${missing}`;
}
