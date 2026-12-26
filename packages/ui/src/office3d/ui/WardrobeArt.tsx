// The small picture of a thing in 「换装」, in the grid and in the outfits: the same as in the shop, made of the shape and
// the pattern the office draws (scripts/make-thumbs.mjs). Without one, the icon and the colour.
import type { WorldCatalogItem } from '@agent-office/shared';
import { ItemThumb } from '../../components/world/ItemThumb';
import { ShopArt } from '../../components/world/ShopItemRow';

export function WardrobeArt({ item }: { item: WorldCatalogItem }) {
  return <ItemThumb item={item} className="o3d-shop-art" fallback={<ShopArt item={item} />} />;
}
