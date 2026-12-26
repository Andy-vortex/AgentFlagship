// The search and the filters of the shop (block SW-G, design 6.1). The search stands at the top and stays there; the
// filters are behind a button in the narrow shop and always open beside the goods in the wide one. Only what the tab
// has something for is offered (no 「应季限定」 where nothing is seasonal). What each of them does: shopFilter.ts.
import React from 'react';
import { Search, SlidersHorizontal } from 'lucide-react';
import { SHOP_SORTS, filterCount, type PRICE_BANDS, type ShopFilter, type ShopSort } from './shopFilter.ts';

export function ShopSearch({ filter, onChange, inputRef, filtersId, open, onToggle }: {
  filter: ShopFilter;
  onChange: (next: Partial<ShopFilter>) => void;
  inputRef: React.RefObject<HTMLInputElement>;
  filtersId: string;
  open: boolean;
  /** Absent in the wide shop, where the filters are always open. */
  onToggle?: () => void;
}) {
  const on = filterCount(filter);
  return (
    <div className="o3d-shop-search" role="search">
      <label className="o3d-shop-search__field">
        <Search size={13} aria-hidden="true" />
        <input
          ref={inputRef}
          type="search"
          className="o3d-input"
          data-testid="shop-search"
          aria-label="搜索商品"
          aria-keyshortcuts="/"
          placeholder="搜名字、说明或种类"
          title="按 / 可以直接跳到这里"
          value={filter.query}
          onChange={(e) => onChange({ query: e.target.value })}
        />
      </label>
      {onToggle && (
        <button type="button" className="o3d-btn" data-testid="shop-filters-toggle" aria-expanded={open} aria-controls={filtersId} onClick={onToggle}>
          <SlidersHorizontal size={13} aria-hidden="true" />筛选{on > 0 && ` ${on}`}
        </button>
      )}
    </div>
  );
}

interface FilterOffer {
  /** Whether somebody pays here at all (not on the free 人物 tab). */
  sold: boolean;
  prices: ReadonlyArray<(typeof PRICE_BANDS)[number]>;
  seasonal: { now: number; past: number };
  sets: ReadonlyArray<{ id: string; name: string }>;
}

export function ShopFilters({ id, filter, offer, disabled, onChange }: {
  id: string;
  filter: ShopFilter;
  offer: FilterOffer;
  disabled: boolean;
  onChange: (next: Partial<ShopFilter>) => void;
}) {
  const toggle = (testId: string, label: string, on: boolean, next: Partial<ShopFilter>) => (
    <button type="button" className="o3d-btn" data-testid={testId} aria-pressed={on} disabled={disabled} onClick={() => onChange(next)}>{label}</button>
  );
  return (
    <div id={id} className="o3d-shop-filters" role="group" aria-label="筛选和排序" data-testid="shop-filters">
      {offer.sold && (
        <div className="o3d-shop-groups" role="group" aria-label="按有没有">
          {toggle('shop-filter-affordable', '买得起', filter.affordable, { affordable: !filter.affordable })}
          {toggle('shop-filter-missing', '还没有的', filter.own === 'missing', { own: filter.own === 'missing' ? 'all' : 'missing' })}
          {toggle('shop-filter-owned', '已拥有', filter.own === 'owned', { own: filter.own === 'owned' ? 'all' : 'owned' })}
        </div>
      )}
      {offer.prices.length > 0 && (
        <div className="o3d-shop-groups" role="group" aria-label="按价格">
          {offer.prices.map((b) => (
            <React.Fragment key={b.id}>{toggle(`shop-filter-price-${b.id}`, b.label, filter.price === b.id, { price: filter.price === b.id ? null : b.id })}</React.Fragment>
          ))}
        </div>
      )}
      {(offer.seasonal.now > 0 || offer.seasonal.past > 0) && (
        <div className="o3d-shop-groups" role="group" aria-label="按季节">
          {offer.seasonal.now > 0 && toggle('shop-filter-season', `应季限定 ${offer.seasonal.now}`, filter.season === 'now', { season: filter.season === 'now' ? 'all' : 'now' })}
          {offer.seasonal.past > 0 && toggle('shop-filter-past', `往季 ${offer.seasonal.past}`, filter.season === 'past', { season: filter.season === 'past' ? 'all' : 'past' })}
        </div>
      )}
      {offer.sets.length > 0 && (
        <label className="o3d-shop-filters__pick">
          <span className="o3d-panel__note">套装</span>
          <select className="o3d-select" data-testid="shop-filter-set" value={filter.set ?? ''} disabled={disabled} onChange={(e) => onChange({ set: e.target.value || null })}>
            <option value="">不限</option>
            {offer.sets.map((s) => <option key={s.id} value={s.id}>{s.name}</option>)}
          </select>
        </label>
      )}
      <label className="o3d-shop-filters__pick">
        <span className="o3d-panel__note">排序</span>
        <select className="o3d-select" data-testid="shop-sort" value={filter.sort} disabled={disabled} onChange={(e) => onChange({ sort: e.target.value as ShopSort })}>
          {SHOP_SORTS.map((s) => <option key={s.id} value={s.id}>{s.label}</option>)}
        </select>
      </label>
    </div>
  );
}
