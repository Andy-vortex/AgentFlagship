// What the UI can show for a catalog item (block B15): the character model, the colour of a top or
// bottom, a procedural wearable or desk ornament, a furniture model, or nothing yet (a placeholder).
// The kernel's catalog is the only list of items and prices; this file only knows which appearance
// keys this build can draw. A key it does not know is a placeholder: the shop still lists the item
// (name, price, a placeholder tile) and the 3D office falls back to the default look, never an error.
// Pure (no three, no React); covered by test/office3d/catalogArt.test.ts.
import type { ApparelSlot, WorldCatalogItem } from '@agent-office/shared';
import { lookupAsset, type LookPlace } from './appearance.ts';
import { FURNITURE_MODELS, OPTIONAL_PIECES, type FurnitureModel } from './furniture.ts';

/** Models that are part of every desk and never sold. */
const ROOM_FIXTURES: ReadonlySet<string> = new Set(['desk', 'computerKeyboard', 'computerMouse', 'computerScreen']);

/** `coatRackStanding` → `coat-rack-standing`, `plantSmall2` → `plant-small-2`. */
function kebab(name: string): string {
  return name.replace(/([a-z])([A-Z0-9])/g, '$1-$2').toLowerCase();
}

/**
 * Furniture asset keys this build can draw: `furniture.<model name in kebab case>.default` for every
 * licensed furniture model except the desk set (the catalog's naming, world-catalog.json 2027.1).
 */
export const FURNITURE_BY_ASSET_KEY: Readonly<Record<string, FurnitureModel>> = Object.freeze(Object.fromEntries(
  Object.entries(FURNITURE_MODELS)
    .filter(([name]) => !ROOM_FIXTURES.has(name))
    .map(([name, model]) => [`furniture.${kebab(name)}.default`, model]),
));

/** Size a model is drawn at on the floor (the Kenney plant is a desk plant; the bear is large). */
export function furnitureScale(model: string): number {
  return OPTIONAL_PIECES.find(p => p.model === model)?.scale ?? 1;
}

export function furnitureModelOf(assetKey: string | null | undefined): FurnitureModel | null {
  if (typeof assetKey !== 'string' || !Object.prototype.hasOwnProperty.call(FURNITURE_BY_ASSET_KEY, assetKey)) return null;
  return FURNITURE_BY_ASSET_KEY[assetKey];
}

export type CatalogArt =
  | { kind: 'character'; label: string }
  | { kind: 'color'; color: string }
  | { kind: 'wearable'; color: string; place: 'head' | 'face' | 'desk' }
  | { kind: 'furniture'; model: FurnitureModel }
  | { kind: 'placeholder' };

type ArtItem = Pick<WorldCatalogItem, 'category' | 'assetKey'> & { slot?: ApparelSlot };

/** How to show an item: from the appearance registry or the furniture models; anything else is a placeholder. */
export function catalogArt(item: ArtItem): CatalogArt {
  if (item.category === 'character') {
    const entry = lookupAsset(item.assetKey, 'character');
    return entry ? { kind: 'character', label: entry.label } : { kind: 'placeholder' };
  }
  if (item.category === 'apparel' && item.slot) {
    const entry = lookupAsset(item.assetKey, item.slot as LookPlace);
    if (entry?.kind === 'palette') return { kind: 'color', color: entry.color };
    if (entry?.kind === 'procedural') return { kind: 'wearable', color: entry.color, place: entry.place };
    return { kind: 'placeholder' };
  }
  if (item.category === 'furniture') {
    const model = furnitureModelOf(item.assetKey);
    return model ? { kind: 'furniture', model } : { kind: 'placeholder' };
  }
  // Decor and room expansions are not drawn by this build yet.
  return { kind: 'placeholder' };
}

export function isPlaceholder(item: ArtItem): boolean {
  return catalogArt(item).kind === 'placeholder';
}

/** Asset keys of the items this build cannot draw yet, each once, in catalog order. */
export function placeholderAssetKeys(items: readonly ArtItem[]): string[] {
  return [...new Set(items.filter(isPlaceholder).map(i => i.assetKey))];
}
