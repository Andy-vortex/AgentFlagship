// Where the shop finds the small picture of an item. The pictures are made by scripts/make-thumbs.mjs from the same
// geometry as the room and shipped with the app; what has none is named in thumbExemption with the reason.
// test/office3d/thumbs.test.ts holds the catalog, the files and this list together. Pure.
import type { WorldCatalogItem } from '@agent-office/shared/world';
import { ASSET_KEY_PATTERN } from './appearance.ts';

/** Pixels of a square picture; shown at half that or less, so it is sharp on a dense screen. */
export const THUMB_PX = 96;
/** Folder of the pictures inside the models folder. */
export const FROM_MODELS = 'thumbs';

/** Why an item of this kind has no picture file. */
const EXEMPT: Partial<Record<WorldCatalogItem['category'], string>> = {
  decor: 'painted live by ui/DecorThumb.tsx with the very painters of the room: a file would be a second truth',
  room: 'the office itself grows; there is no single thing to show, the shop draws an icon',
};

/** The reason `item` has no picture file; null when it must have one. */
export function thumbExemption(item: Pick<WorldCatalogItem, 'category'>): string | null {
  return EXEMPT[item.category] ?? null;
}

export function thumbFile(assetKey: string): string {
  return `${assetKey}.png`;
}

/**
 * Address of the picture of `item`, or null when its kind has none. An item newer than this build gets an address
 * without a file behind it: components/world/ItemThumb.tsx then shows its fallback.
 */
export function thumbUrl(item: Pick<WorldCatalogItem, 'category' | 'assetKey'>): string | null {
  if (thumbExemption(item) || !ASSET_KEY_PATTERN.test(item.assetKey)) return null;
  return `/models/${FROM_MODELS}/${thumbFile(item.assetKey)}`;
}
