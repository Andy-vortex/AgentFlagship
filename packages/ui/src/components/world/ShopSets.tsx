// 套装 (block SW-G, design 5.4): the sets of the catalog, how much of each there is, and one of them open with its items.
// A set is only a way of putting things together: every item is bought by itself at its own price, there is no discount
// and no price for the whole. 「整套试穿」 shows all of it in the office at once and stores nothing.
import React, { useId } from 'react';
import { Check, ChevronDown, ChevronRight } from 'lucide-react';
import { ShopArt, type ItemPreviewControl } from './ShopItemRow';
import { setProgressText, type ShopSet } from './shopModel.ts';
import { seasonReturnText, type LocalDay } from './shopSeason.ts';

/** Little pictures on the card of a set. */
const SHOWN = 6;

export function ShopSets({ sets, open, onOpen, today, disabled, preview, children }: {
  sets: readonly ShopSet[];
  open: string | null;
  onOpen: (id: string | null) => void;
  today: LocalDay;
  disabled: boolean;
  /** 整套试穿 of the open set; absent when nothing of it can be shown. */
  preview?: ItemPreviewControl;
  /** The items of the open set. */
  children: React.ReactNode;
}) {
  const base = useId();
  return (
    <ul className="o3d-shop-list" aria-label="套装">
      {sets.map((set) => {
        const isOpen = set.id === open;
        const missing = new Set(set.progress.missing);
        const away = set.items.map((i) => (missing.has(i.id) ? seasonReturnText(i, today) : null)).filter((t) => t !== null);
        const share = set.progress.total ? set.progress.owned / set.progress.total : 0;
        return (
          <li key={set.id} className="o3d-shop-set" data-testid="shop-set" data-set-id={set.id} data-complete={set.progress.complete || undefined}>
            <button type="button" className="o3d-shop-set__head" data-testid="shop-set-open" aria-expanded={isOpen} aria-controls={`${base}-${set.id}`} disabled={disabled}
              onClick={() => onOpen(isOpen ? null : set.id)}>
              <span className="o3d-shop-set__title">
                {isOpen ? <ChevronDown size={14} aria-hidden="true" /> : <ChevronRight size={14} aria-hidden="true" />}
                <span className="o3d-shop-item__name">{set.name}</span>
                <span className="o3d-shop-set__count" data-testid="shop-set-progress">{set.progress.complete && <Check size={12} aria-hidden="true" />}{setProgressText(set.progress)}</span>
              </span>
              {set.description && <span className="o3d-panel__note">{set.description}</span>}
              <span className="o3d-shop-set__bar" aria-hidden="true"><span style={{ width: `${share * 100}%` }} /></span>
              {!isOpen && (
                <span className="o3d-shop-set__art" aria-hidden="true">
                  {set.items.slice(0, SHOWN).map((i) => (
                    <span key={i.id} className="o3d-shop-set__one" data-testid="shop-set-one" data-missing={missing.has(i.id) || undefined}>
                      <ShopArt item={i} />
                      <span>{missing.has(i.id) ? '未拥有' : <><Check size={10} />已有</>}</span>
                    </span>
                  ))}
                  {set.items.length > SHOWN && <span className="o3d-panel__note">+{set.items.length - SHOWN}</span>}
                </span>
              )}
              {away.length > 0 && <span className="o3d-shop-item__season">缺的里有 {away.length} 件过季了，{away[0]}</span>}
            </button>
            <div id={`${base}-${set.id}`} className="o3d-shop-set__body" hidden={!isOpen}>
              {isOpen && (
                <>
                  <div className="o3d-row">
                    <span className="o3d-panel__note o3d-row__label">一件一件买，价钱和单买一样，没有整套的折扣。</span>
                    {preview && (
                      <button type="button" className="o3d-btn o3d-btn--quiet" data-testid="shop-set-try" aria-pressed={preview.on} aria-disabled={preview.blocked ? true : undefined}
                        title={preview.blocked ?? '只是看看，不会保存'} onClick={preview.blocked ? undefined : preview.toggle}>
                        {preview.on ? '不看了' : preview.label}
                      </button>
                    )}
                  </div>
                  {preview?.blocked && <p className="o3d-panel__note o3d-shop-item__trying">{preview.blocked}。</p>}
                  {preview?.on && <p className="o3d-panel__note o3d-shop-item__trying" role="status" data-testid="shop-set-trying">{preview.note}</p>}
                  {children}
                </>
              )}
            </div>
          </li>
        );
      })}
    </ul>
  );
}
