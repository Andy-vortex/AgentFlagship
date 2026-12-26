// 换装 (block B15, design 6.7): what one member can put on in each place of a look, what they wear now,
// and what equipping or emptying a slot means. Equipping is free and goes through the world data layer
// (world/store.ts equip / unequip); trying on an item the member does not own only changes the picture
// (hooks/useMemberProfile.ts setLookPreview) and is never stored. Also what the search finds and what an outfit is. Pure; test/office3d/wardrobe.test.ts.
import type { EquipmentSlot, EquippedItem, OwnedItem, WorldCatalog, WorldCatalogItem, WorldMemberProfile } from '@agent-office/shared';
import { EQUIPMENT_SLOTS, GEAR_SLOTS, isApparelSlot } from '@agent-office/shared/world';
import type { Spot } from './layout.ts';
import type { OfficePlan } from './officePlan.ts';
import type { OutfitEnd } from './outfitChange.ts';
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
  price: number;
  /** Given for a milestone, never sold. */
  reward: boolean;
  description?: string;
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
    price: item.price,
    reward: item.reward === true,
    ...(item.description ? { description: item.description } : {}),
  };
}

/** Towards the camera's usual side, like the people at the board (logic/layout.ts). */
const FACE_VIEWER = 0.45;
/** From the back wall to the free floor between the board and the lounge, and from there to the corridor. */
const MIRROR = { z: 1.85, toCorridor: 0.6 };
/** Nobody waits longer than this for somebody to come and be dressed, however far away their desk is. */
export const DRESSING_WALK_SECONDS = 2;

/**
 * Where somebody stands while they are being dressed. At a desk only their back is seen, and the desks in front hide
 * the clothes, so they come to the free floor beside the corridor and turn to the viewer. Who can be seen from the
 * front already (at the board, at the coffee bar, on the sofa) stays there.
 */
export function dressingSpot(spot: Spot, plan: Pick<OfficePlan, 'origin' | 'corridorX'>): Spot {
  if (spot.kind !== 'desk' && Math.cos(spot.rotationY) > 0.3) return spot;
  const z = plan.origin.z + MIRROR.z;
  return { x: plan.corridorX - MIRROR.toCorridor, z, kind: 'waiting', rotationY: FACE_VIEWER, pose: 'stand', way: [{ x: plan.corridorX, z }] };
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

// ---- Finding things ---------------------------------------------------------------------------------

/** Which of a place's things the grid shows. */
export type OwnedFilter = 'all' | 'owned' | 'missing';

export interface PlacedChoice { slot: EquipmentSlot; choice: WardrobeChoice }

const squeeze = (text: string) => text.toLowerCase().replace(/\s+/g, '');

/**
 * What the grid lists: the things of one place, what the member has first; with something typed, whatever fits it in
 * every place (by name, by description, by the place's own word, so 「帽」 and 「头饰」 both find hats).
 */
export function wardrobeResults(slots: readonly WardrobeSlot[], place: EquipmentSlot | null, query: string, filter: OwnedFilter): PlacedChoice[] {
  const words = query.trim().split(/\s+/).map(squeeze).filter(Boolean);
  return slots
    .filter(s => words.length > 0 || s.slot === place)
    .flatMap(s => [...(filter === 'missing' ? [] : s.owned), ...(filter === 'owned' ? [] : s.tryOn)].map(choice => ({ slot: s.slot, choice })))
    .filter(({ slot, choice }) => {
      const text = squeeze(choice.name + (choice.description ?? '') + PLACE_LABEL[slot]);
      return words.every(w => text.includes(w));
    });
}

/** What a screen reader says for a thing in the grid: name, place, price, whether it is theirs, and what a click does. */
export function cellLabel(c: WardrobeChoice, place: EquipmentSlot, price: string, trying: boolean): string {
  if (c.ownedId) return `${choiceLabel(c, place).replace('，', '，已有，')}`;
  const what = c.drawable ? (trying ? '正在试，点一下不试了' : '点一下试试看，不会保存') : '这一版还画不出来，试不了';
  return `${PLACE_LABEL[place]}：${c.name}，${c.reward ? '里程碑奖励，不出售' : price}，还没有，${what}`;
}

// ---- Whole outfits ----------------------------------------------------------------------------------

export interface WardrobeSet {
  id: string;
  name: string;
  description: string;
  /** In the order of the places. */
  pieces: PlacedChoice[];
  owned: number;
  /** Everything of it is worn. */
  worn: boolean;
}

/** The outfits of the catalog as this member sees them. A set is only a tag on its pieces: nothing is stored about it. */
export function wardrobeSets(catalog: Pick<WorldCatalog, 'items' | 'sets'> | null, slots: readonly WardrobeSlot[]): WardrobeSet[] {
  const tagged = new Map((catalog?.items ?? []).map(i => [i.id, i.sets ?? []]));
  return (catalog?.sets ?? []).map(({ id, name, description }): WardrobeSet => {
    const pieces = slots.flatMap(s => {
      // Several copies of one thing are one piece: the worn one, or else the first.
      const mine = s.owned.filter(c => tagged.get(c.itemId)?.includes(id));
      const one = mine.find(c => c.equipped) ?? mine[0] ?? s.tryOn.find(c => tagged.get(c.itemId)?.includes(id));
      return one ? [{ slot: s.slot, choice: one }] : [];
    });
    return {
      id, name, description: description ?? '', pieces, owned: pieces.filter(p => p.choice.ownedId).length,
      worn: pieces.length > 0 && pieces.every(p => p.choice.equipped),
    };
  }).filter(s => s.pieces.length > 0);
}

/** What 「穿上整套」 does: the pieces to put on (all or none, logic/outfitChange.ts), and those still to buy. Never buys anything. */
export function outfitSteps(set: WardrobeSet): { equip: Array<{ slot: EquipmentSlot; ownedId: string; name: string }>; missing: string[] } {
  return {
    equip: set.pieces.flatMap(({ slot, choice }) => (choice.ownedId && !choice.equipped ? [{ slot, ownedId: choice.ownedId, name: choice.name }] : [])),
    missing: set.pieces.filter(p => !p.choice.ownedId).map(p => p.choice.name),
  };
}

/** Every piece of an outfit this build can draw, for trying it on at once. */
export function outfitLook(set: WardrobeSet): Array<{ place: LookPlace; assetKey: string }> {
  return set.pieces.filter(p => drawnLook(p.choice.assetKey, p.slot)).map(p => ({ place: p.slot as LookPlace, assetKey: p.choice.assetKey }));
}

const quoted = (names: readonly string[]) => names.map(n => `「${n}」`).join('');

/** What came of 「穿上整套」 for `who`: all of `pieces` are on, or none is. */
export function outfitResult(who: string, set: Pick<WardrobeSet, 'name'>, end: OutfitEnd, pieces: readonly string[], missing: readonly string[]): { text: string; failed: boolean } {
  if (end.kind === 'worn') {
    return { text: missing.length === 0 ? `${who}穿好了整套「${set.name}」：${quoted(pieces)}。` : `${who}穿上了${quoted(pieces)}。还差${quoted(missing)}，买了才能穿。`, failed: false };
  }
  const why = end.piece ? `「${end.piece}」没换上：${end.reason}。` : '';
  if (end.kind === 'stuck' && end.unanswered) {
    return { text: `${why}${who}没换成整套「${set.name}」。没能确认已经换回原来的样子，${quoted(end.left)}可能还穿着；过一会儿请再点一次。`, failed: true };
  }
  if (end.kind === 'stuck') return { text: `${why}${who}没换成整套「${set.name}」，${quoted(end.left)}也没能换回去，可能还穿着；连上后再换一次就好。`, failed: true };
  return { text: `${why}${who}没换成整套「${set.name}」，已换回原来的样子。`, failed: end.piece !== null };
}

// ---- Work that comes in meanwhile -------------------------------------------------------------------

/** Who is being dressed, whether they were working when that began, and whether work has come since. */
export interface DressingWork { memberId: string | null; working: boolean; came: boolean }

/** Somebody being dressed stays until the panel closes, so the panel says when work has come for them. */
export function dressingWork(last: DressingWork, memberId: string | null, working: boolean): DressingWork {
  if (memberId !== last.memberId) return { memberId, working, came: false };
  if (!memberId || working === last.working) return last;
  return { memberId, working, came: working };
}

export const workCameText = (name: string) => `${name}有新任务了，换好就回去。`;

/** Where an arrow key goes in a grid of `count` cells in rows of `columns`; null: not a key of the grid. */
export function gridStep(key: string, at: number, count: number, columns: number): number | null {
  if (count === 0) return null;
  const to = { ArrowRight: at + 1, ArrowLeft: at - 1, ArrowDown: at + columns, ArrowUp: at - columns, Home: 0, End: count - 1 }[key];
  if (to === undefined) return null;
  // Down from the last full row lands on the last cell; past an end one stays.
  if (key === 'ArrowDown' && to >= count) return Math.floor(at / columns) < Math.floor((count - 1) / columns) ? count - 1 : at;
  return to < 0 || to >= count ? at : to;
}
