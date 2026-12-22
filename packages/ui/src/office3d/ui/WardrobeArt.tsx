// The small picture of a thing in 「换装」, in the grid and in the outfits. The one place that decides what it is: once
// components/world/ItemThumb.tsx (block SW-E, a picture per thing) is in, only the marked line changes, to
//   <ItemThumb item={item} className="o3d-shop-art" fallback={<ShopArt item={item} />} />
import type { WorldCatalogItem } from '@agent-office/shared';
import { ShopArt } from '../../components/world/ShopItemRow';

export function WardrobeArt({ item }: { item: WorldCatalogItem }) {
  return <ShopArt item={item} />; // <- this line
}
