// 换装 (block B15, design 6.7): what one member can put on in each place of a look, what they wear now,
// and what equipping or emptying a slot means. Equipping is free and goes through the world data layer
// (world/store.ts equip / unequip); trying on an item the member does not own only changes the picture
// (hooks/useMemberProfile.ts setLookPreview) and is never stored. Pure; test/office3d/wardrobe.test.ts.
import type { EquipmentSlot, EquippedItem, OwnedItem, WorldCatalog, WorldCatalogItem, WorldMemberProfile } from '@agent-office/shared';
import { EQUIPMENT_SLOTS, GEAR_SLOTS, isApparelSlot } from '@agent-office/shared/world';
import { LOOK_SLOTS, lookupAsset, type AppearanceEntry, type LookPlace } from './appearance.ts';
import { lookupGear, type GearEntry } from './gear.ts';

/** A place 「换装」 changes: the base character or one of the nine equipment slots. */
export type WardrobePlace = LookPlace | EquipmentSlot;

export const PLACE_LABEL: Record<WardrobePlace, string> = {
  character: '人物',
  top: '上衣',
  bottom: '下装',
  head: '头饰',
  face: '脸部饰品',
  desk: '工位摆件',
  hand: '手持',
  chair: '椅子',
  monitor: '显示器',
  deskset: '桌面',
};

/** How this build draws an item in a place; null when it cannot (yet): the default look shows then. */
export function drawnLook(assetKey: string, place: WardrobePlace): AppearanceEntry | GearEntry | null {
  if (isGearPlace(place)) return lookupGear(assetKey, place);
  return place === 'character' || (LOOK_SLOTS as readonly string[]).includes(place) ? lookupAsset(assetKey, place as LookPlace) : null;
}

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
  slot: EquipmentSlot;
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

/**
 * The equipment slots of one member, with what is owned, worn and could be tried on. The five of ApparelSlot are
 * always there; 手持, 椅子, 显示器 and 桌面 only while there is something for them (the catalog sells it, or the
 * member has it), so nobody meets an empty drawer.
 */
export function wardrobeSlots(data: WardrobeData, agentId: string): WardrobeSlot[] {
  const items = data.catalog?.items ?? [];
  const byId = new Map(items.map(i => [i.id, i]));
  const equipment = data.members[agentId]?.equipment ?? {};
  const mine = data.inventory.filter(o => o.owner === `member:${agentId}`);
  return EQUIPMENT_SLOTS.map((slot): WardrobeSlot => {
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
      .filter(i => (i.category === 'apparel' || i.category === 'gear') && i.slot === slot && !i.retired && !ownedIds.has(i.id))
      .map(i => choice(i, slot, false));
    return { slot, label: PLACE_LABEL[slot], equipped, owned, tryOn };
  }).filter(s => isApparelSlot(s.slot) || s.equipped || s.owned.length > 0 || s.tryOn.length > 0);
}

function choice(item: WorldCatalogItem, place: WardrobePlace, equipped: boolean, ownedId?: string): WardrobeChoice {
  return {
    itemId: item.id,
    name: item.name,
    assetKey: item.assetKey,
    drawable: drawnLook(item.assetKey, place) !== null,
    ...(ownedId ? { ownedId } : {}),
    equipped,
    retired: item.retired === true,
  };
}

export type EquipStep = { kind: 'equip'; slot: EquipmentSlot; ownedId: string } | { kind: 'unequip'; slot: EquipmentSlot };

/** Clicking an owned item: put it on, or take it off when it is the one worn (back to the default). */
export function toggleStep(slot: EquipmentSlot, equipped: EquippedItem | null, ownedId: string): EquipStep {
  return equipped?.ownedId === ownedId ? { kind: 'unequip', slot } : { kind: 'equip', slot, ownedId };
}

/** Chair, screen and desk: things on the member's desk, so they are used, not worn. */
export function isGearPlace(place: WardrobePlace): boolean {
  return (GEAR_SLOTS as readonly string[]).includes(place);
}

/** What a screen reader and the tooltip say for an owned choice. */
export function choiceLabel(c: WardrobeChoice, place: WardrobePlace): string {
  const gear = isGearPlace(place);
  const state = c.equipped ? `正在${gear ? '用' : '穿'}，点一下换回默认` : gear ? '点一下用上' : '点一下穿上';
  const missing = c.drawable ? '' : `（这件还没有外观，${gear ? '用' : '穿'}上后先显示默认样子）`;
  return `${PLACE_LABEL[place]}：${c.name}，${state}${missing}`;
}
