// The picture of an item in the shop: the file scripts/make-thumbs.mjs made of the very shape the room draws. Where
// there is none (a kind without a file, an item newer than this build, a file that does not load) it shows `fallback`.
import { useState, type ReactNode } from 'react';
import type { WorldCatalogItem } from '@agent-office/shared/world';
import { THUMB_PX, thumbUrl } from '../../office3d/logic/thumbs';

/** Decorative: the item's name stands beside it. */
export function ItemThumb({ item, className, fallback }: { item: WorldCatalogItem; className?: string; fallback: ReactNode }) {
  const url = thumbUrl(item);
  const [failed, setFailed] = useState<string | null>(null);
  if (!url || failed === url) return <>{fallback}</>;
  return (
    <img
      src={url} alt="" aria-hidden="true" className={className} width={THUMB_PX} height={THUMB_PX}
      loading="lazy" decoding="async" draggable={false} style={{ objectFit: 'contain' }} onError={() => setFailed(url)}
    />
  );
}
