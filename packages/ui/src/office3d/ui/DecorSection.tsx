// The 装修 page of 「布置办公室」 (block U5): one group per decor place, the default look first, then what the
// company owns for it. A click uses it at once (shown before the kernel answers, taken back if it refuses; the
// panel's head says so).
import { useMemo } from 'react';
import { useWorldLayout } from '../../world/hooks.ts';
import { useWorldStore } from '../../world/store.ts';
import { decorPlaces, unusedDecor } from '../logic/decorChoices.ts';
import { lookupDecor } from '../logic/decor.ts';
import { DecorThumb } from './DecorThumb';

export function DecorSection({ onOpenShop }: { onOpenShop?: () => void }) {
  const inventory = useWorldStore(s => s.inventory);
  const catalog = useWorldStore(s => s.catalog);
  const layout = useWorldLayout();
  const places = useMemo(() => decorPlaces(inventory, catalog, layout?.decor ?? {}), [inventory, catalog, layout]);
  const waiting = unusedDecor(places);
  const store = useWorldStore.getState;
  return (
    <section aria-label="装修" data-testid="office3d-decor" className="o3d-shop-body">
      <div className="o3d-panel__note">
        {waiting > 0 ? `仓库里有 ${waiting} 件装修，可以换上。` : '公司买的装修在这里换。'}每个位置用一件，随时能换回默认。
      </div>
      {places.map(place => (
        <div key={place.slot} data-testid={`office3d-decor-${place.slot}`}>
          <div className="o3d-panel__title">{place.label}</div>
          <div className="o3d-decor-choices" role="group" aria-label={place.label}>
            <button type="button" className="o3d-btn" aria-pressed={place.isDefault} disabled={!layout}
              onClick={() => { if (!place.isDefault) void store().clearDecor(place.slot); }}>默认</button>
            {place.choices.map(c => {
              const drawn = lookupDecor(c.item.assetKey, place.slot);
              return (
              <button key={c.item.id} type="button" className="o3d-btn" data-decor-item={c.item.id} aria-pressed={c.inUse} disabled={!layout}
                title={c.placeholder ? '外观制作中，暂以默认样式显示' : undefined}
                onClick={() => { if (!c.inUse) void store().chooseDecor(place.slot, c.ownedId); }}>
                {drawn && <DecorThumb decor={drawn} className="o3d-decor-thumb" />}
                {c.item.name}{c.placeholder && <span className="o3d-shop-item__kind">（外观制作中）</span>}
              </button>
              );
            })}
          </div>
          {place.choices.length === 0 && <div className="o3d-panel__note">公司还没买{place.label}的装修。</div>}
        </div>
      ))}
      {onOpenShop && <button type="button" className="o3d-btn" style={{ alignSelf: 'flex-start' }} onClick={onOpenShop}>去商店看装修</button>}
    </section>
  );
}
