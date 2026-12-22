// The 装修 page of 「布置办公室」 (block U5): for each decor place the default look and the decor the company owns
// for it. Pure; test/office3d/decorChoices.test.ts.
import { DECOR_SLOTS, type DecorSlot, type OwnedItem, type WorldCatalog, type WorldCatalogItem, type WorldLayout } from '@agent-office/shared/world';
import { isPlaceholder } from './catalogArt.ts';

export const DECOR_SLOT_LABEL: Record<DecorSlot, string> = { floor: '地板', wall: '墙面', light: '灯饰', window: '窗外' };

export interface DecorChoice {
  /** The copy to use: the one in use, else the first the company bought. */
  ownedId: string;
  item: WorldCatalogItem;
  inUse: boolean;
  /** This build cannot draw it yet: it can be chosen, and the room keeps its default look. */
  placeholder: boolean;
}

export interface DecorPlace {
  slot: DecorSlot;
  label: string;
  /** Nothing chosen: the default look. */
  isDefault: boolean;
  choices: DecorChoice[];
}

/** Every place that has something to choose or something on sale; the others are left out. */
export function decorPlaces(
  inventory: readonly OwnedItem[],
  catalog: Pick<WorldCatalog, 'items'> | null,
  decor: WorldLayout['decor'],
): DecorPlace[] {
  const items = new Map((catalog?.items ?? []).map(i => [i.id, i]));
  return DECOR_SLOTS.flatMap((slot): DecorPlace[] => {
    const used = decor[slot];
    const choices: DecorChoice[] = [];
    for (const copy of inventory) {
      const item = items.get(copy.itemId);
      if (copy.owner !== 'treasury' || item?.category !== 'decor' || item.decorSlot !== slot) continue;
      if (choices.some(c => c.item.id === item.id)) continue;
      const inUse = used?.itemId === item.id;
      choices.push({ ownedId: inUse ? used.ownedId : copy.id, item, inUse, placeholder: isPlaceholder(item) });
    }
    const onSale = (catalog?.items ?? []).some(i => i.category === 'decor' && i.decorSlot === slot && !i.retired);
    return choices.length || onSale || used ? [{ slot, label: DECOR_SLOT_LABEL[slot], isDefault: !used, choices }] : [];
  });
}

/** Decor the company has and does not use. */
export function unusedDecor(places: readonly DecorPlace[]): number {
  return places.reduce((n, p) => n + p.choices.filter(c => !c.inUse).length, 0);
}
