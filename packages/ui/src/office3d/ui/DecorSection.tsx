// The 装修 page of 「布置办公室」 (block U5): one group per decor place, the default look first, then what the
// company owns for it. A click uses it at once (shown before the kernel answers, taken back if it refuses). Until it
// is stored its place says so, and the panel's foot says how it ended.
import { useMemo } from 'react';
import { useWorldLayout } from '../../world/hooks.ts';
import { useWorldStore } from '../../world/store.ts';
import { decorPlaces, unusedDecor } from '../logic/decorChoices.ts';
import { lookupDecor } from '../logic/decor.ts';
import { SAVING_STATE, type Saving } from '../logic/arrangeSaid.ts';
import { DecorThumb } from './DecorThumb';
import type { Act } from './ArrangePanel';

export function DecorSection({ act, saving, onOpenShop }: { act: (a: Act) => void; saving: ReadonlyMap<string, Saving>; onOpenShop?: () => void }) {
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
      {places.map(place => {
        const unsure = saving.get(place.slot);
        const Icon = unsure && SAVING_STATE[unsure].Icon;
        const use = (name: string, saved: Act['saved']) => act({ target: place.slot, doing: `正在换上${name}…`, done: () => `${place.label}换成${name}了。`, lost: `「${name}」没换上`, saved });
        return (
        <div key={place.slot} data-testid={`office3d-decor-${place.slot}`}>
          <div className="o3d-panel__title">{place.label}{unsure && Icon && <span className="o3d-grid-item__state o3d-decor-saving"><Icon size={12} aria-hidden="true" />{SAVING_STATE[unsure].label}</span>}</div>
          <div className="o3d-decor-choices" role="group" aria-label={place.label}>
            <button type="button" className="o3d-btn" aria-pressed={place.isDefault} disabled={!layout}
              onClick={() => { if (!place.isDefault) use('默认的样子', store().clearDecor(place.slot)); }}>默认</button>
            {place.choices.map(c => {
              const drawn = lookupDecor(c.item.assetKey, place.slot);
              return (
              <button key={c.item.id} type="button" className="o3d-btn" data-decor-item={c.item.id} aria-pressed={c.inUse} disabled={!layout}
                title={c.placeholder ? '外观制作中，暂以默认样式显示' : undefined}
                onClick={() => { if (!c.inUse) use(c.item.name, store().chooseDecor(place.slot, c.ownedId)); }}>
                {drawn && <DecorThumb decor={drawn} className="o3d-decor-thumb" />}
                {c.item.name}{c.placeholder && <span className="o3d-shop-item__kind">（外观制作中）</span>}
              </button>
              );
            })}
          </div>
          {place.choices.length === 0 && <div className="o3d-panel__note">公司还没买{place.label}的装修。</div>}
        </div>
        );
      })}
      {onOpenShop && <button type="button" className="o3d-btn" style={{ alignSelf: 'flex-start' }} onClick={onOpenShop}>去商店看装修</button>}
    </section>
  );
}
