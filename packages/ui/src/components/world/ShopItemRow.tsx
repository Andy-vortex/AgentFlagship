// One item of the shop (block B15): picture, name, price, who pays, state, and the purchase flow of this
// item (confirm, buying, bought, failed). The flow state lives in ShopPanel; this only draws it. It is one cell of the
// list (ShopList.tsx, block SW-G): a line in the narrow shop, a tile in the wide one, where what goes on with the item
// (ShopItemDetail) opens below the whole line of tiles.
import React from 'react';
import type { WorldCatalogItem } from '@agent-office/shared';
import { Award, CalendarDays, Check, Coffee, DoorOpen, Glasses, HardHat, ImageOff, Layers, Loader2, Lock, MapPinOff, Package, Shirt, Sofa, Sprout, User } from 'lucide-react';
import { itemIcon } from './itemIcons.ts';
import { catalogArt, swatchBackground } from '../../office3d/logic/catalogArt.ts';
import { contrastRatio, hexToRgb } from '../../office3d/logic/contrast.ts';
import { DecorThumb } from '../../office3d/ui/DecorThumb';
import { enterAsksToBuy, type PurchaseFlow } from './shopFlow.ts';
import { seasonText } from './shopSeason.ts';
import { ShopThumb } from './shopThumb.ts';
import { formatCoinAmount } from './walletFormat.ts';
import { canStartPurchase, equipRoute, equipSoonText, ownedCountText, payerKindText, slotLabel, spokenItem, statusText, type ShopItemStatus } from './shopModel.ts';

/** Dark or light ink for an icon on a coloured tile, whichever stands out more. */
function inkOn(color: string): string {
  const bg = hexToRgb(color);
  return contrastRatio(bg, [31, 34, 40]) >= contrastRatio(bg, [255, 255, 255]) ? '#1f2228' : '#ffffff';
}

/**
 * The picture of an item, everywhere in the shop: the item itself (shopThumb.ts), a piece of the decor, else its colour with an
 * icon of its kind, or a dashed placeholder when this build has none.
 */
export function ShopArt({ item }: { item: WorldCatalogItem }) {
  const art = catalogArt(item);
  const icon = { size: 20, 'aria-hidden': true } as const;
  if (art.kind === 'placeholder') {
    return <span className="o3d-shop-art o3d-shop-art--placeholder" title="外观制作中，暂以默认样式显示"><ImageOff {...icon} /></span>;
  }
  if (art.kind === 'decor') return <DecorThumb decor={art.decor} className="o3d-shop-art" />;
  // One of the icons imported above or in itemIcons.ts, never a new component.
  const picture = itemIcon(item) ?? (art.kind === 'color' ? Shirt : art.kind === 'character' ? User : art.kind === 'furniture' ? Sofa : art.kind === 'room' ? DoorOpen : art.kind === 'facility' ? Coffee
    : art.kind === 'thing' ? Package : art.place === 'face' ? Glasses : art.place === 'hand' ? Coffee : art.place === 'desk' ? Sprout : HardHat);
  const tinted = art.kind === 'color' || art.kind === 'wearable' || art.kind === 'facility' || art.kind === 'thing';
  const drawn = (
    <span className="o3d-shop-art" aria-hidden="true" style={tinted ? { background: swatchBackground(art), borderColor: 'transparent', color: inkOn(art.color) } : undefined}>
      {/* A pattern speaks for itself; an icon on top of it would only be hard to make out. */}
      {!(art.kind === 'color' && art.pattern) && React.createElement(picture, icon)}
    </span>
  );
  return <ShopThumb item={item} className="o3d-shop-art" fallback={drawn} />;
}

/** The note under a row at the end of the list would stand below the edge of the panel. */
function showWhole(note: HTMLElement | null): void {
  note?.scrollIntoView({ block: 'nearest' });
}

export interface ItemPreviewControl {
  label: string;
  on: boolean;
  note: string;
  /** Why it cannot be shown now. */
  blocked: string | null;
  /** `blocked` is about this item (there is no room for it): it is said in the row itself, not only on hover. */
  tell?: boolean;
  toggle: () => void;
}

interface RowProps {
  item: WorldCatalogItem;
  /** Its place in the list; the arrow keys go by it. */
  index: number;
  /** The one item of the list Tab stops at (with its buttons); the arrow keys move this. */
  current: boolean;
  /** Drawn as a tile of the wide shop, without its detail. */
  tile: boolean;
  status: ShopItemStatus;
  /** How to get it, for a milestone reward. */
  how?: string;
  ownedCount?: number;
  currency: string;
  flow: PurchaseFlow | null;
  /** Another purchase of this item and payer is on its way (e.g. from a second click elsewhere). */
  inFlight: boolean;
  /** Another item is being bought: this 买 waits (disabled), described by the element with this id. */
  waitNoteId?: string | null;
  /** Showing it in the office without buying (试穿 / 看看效果); absent for what cannot be shown that way. */
  preview?: ItemPreviewControl;
  /** The sets it belongs to; one of them opens it among the sets. */
  sets?: ReadonlyArray<{ id: string; name: string }>;
  onSet?: (id: string) => void;
  onBuy: () => void;
  onConfirm: () => void;
  onCancel: () => void;
  onEquip?: () => void;
  onArrange?: () => void;
  onWardrobe?: () => void;
  /** 「去看看」: the camera goes to it (a pet that is out today). */
  onSee?: () => void;
}

export function ShopItemRow({ item, index, current, tile, status, how, ownedCount = 0, currency, flow, inFlight, waitNoteId, preview, sets = [], onSet, onBuy, onConfirm, onCancel, onEquip, onArrange, onWardrobe, onSee }: RowProps) {
  const state = status.kind === 'reward' && how ? how : statusText(status, currency);
  const ownedLabel = ownedCountText(ownedCount);
  const kind = item.category === 'apparel' || item.category === 'gear' ? slotLabel(item.slot) : null;
  const soon = equipRoute(item) === 'soon';
  const busy = inFlight || flow?.stage === 'busy';
  const startable = canStartPurchase(status) && !busy && !flow && !waitNoteId;
  const placeholder = catalogArt(item).kind === 'placeholder';
  const season = seasonText(item);
  const stop = current ? 0 : -1;
  const why = preview?.tell ? preview.blocked : null;
  const whyId = `shop-why-${item.id}`;
  // 「未解锁：先买「大开间」」 stands in the row all the time; 买, which is off then, is described by it.
  const stateId = `shop-state-${item.id}`;
  const onKeyDown = (e: React.KeyboardEvent) => {
    if (!enterAsksToBuy(e.key, e.target === e.currentTarget, startable)) return;
    e.preventDefault();
    onBuy();
  };
  return (
    <div className="o3d-shop-item" role="gridcell" tabIndex={stop} aria-label={spokenItem(item, state, ownedCount, currency)} onKeyDown={onKeyDown}
      data-testid="shop-item" data-cell-index={index} data-item-id={item.id} data-status={status.kind} data-flow={flow ? '' : undefined}>
      <div className="o3d-shop-item__main">
        <ShopArt item={item} />
        <div className="o3d-shop-item__text">
          <div className="o3d-shop-item__name">
            {item.name}
            {kind && <span className="o3d-shop-item__kind"> · {kind}</span>}
          </div>
          {item.description && <div className="o3d-panel__note" data-testid="shop-item-about">{item.description}</div>}
          <div className="o3d-panel__note">
            {item.reward ? '不出售' : item.payer === 'free' ? '免费' : <><span className="o3d-shop-item__price">{formatCoinAmount(item.price, currency)}</span> · {payerKindText(item)}</>}
            {placeholder && ' · 外观制作中，暂以默认样式摆放'}
            {soon && <span data-testid="shop-item-equip-soon"> · 穿戴即将开放</span>}
          </div>
          {season && <div className="o3d-shop-item__season" data-testid="shop-item-season"><CalendarDays size={11} aria-hidden="true" />{season}</div>}
          {sets.length > 0 && onSet && (
            <div className="o3d-shop-item__sets">
              {sets.map((s) => (
                <button key={s.id} type="button" className="o3d-shop-item__set" data-testid="shop-item-set" data-in-set={s.id} tabIndex={stop} disabled={busy}
                  title="看看这一套" aria-label={`套装 · ${s.name}，看看这一套`} onClick={() => onSet(s.id)}>
                  <Layers size={11} aria-hidden="true" />套装 · {s.name}
                </button>
              ))}
            </div>
          )}
          <div className={`o3d-shop-item__state o3d-shop-item__state--${status.kind}`} id={stateId} data-testid="shop-item-state">
            {status.kind === 'locked' && <Lock size={11} className="inline mr-1 align-[-1px]" aria-hidden="true" />}
            {state}
            {ownedLabel && status.kind !== 'owned' && status.kind !== 'equipped' && (
              <span data-testid="shop-item-owned"> · {ownedLabel}</span>
            )}
          </div>
          {why && <div className="o3d-shop-item__why" id={whyId} data-testid="shop-item-why"><MapPinOff size={12} aria-hidden="true" /><span>{why}</span></div>}
        </div>
        {/* Where the focus waits while 买 is off: Enter on the item itself would ask to buy it. */}
        <div className="o3d-shop-item__actions" role="group" aria-label={`${item.name}的操作`} data-focus-place tabIndex={-1}>
        {(status.kind === 'owned' || status.kind === 'equipped') ? (
          <span className="o3d-shop-item__badge"><Check size={12} aria-hidden="true" />{ownedLabel ?? '已拥有'}</span>
        ) : status.kind === 'reward' ? (
          <span className="o3d-shop-item__badge" data-testid="shop-reward"><Award size={12} aria-hidden="true" />里程碑奖励</span>
        ) : item.payer !== 'free' && (
          <button
            type="button"
            className="o3d-btn o3d-shop-buy"
            data-testid="shop-buy"
            disabled={!startable}
            aria-disabled={!startable || undefined}
            tabIndex={stop}
            aria-describedby={status.kind === 'locked' ? stateId : waitNoteId && !busy ? waitNoteId : undefined}
            aria-label={`买${item.name}，${formatCoinAmount(item.price, currency)}${status.kind === 'buyable' ? '' : `，${state}`}`}
            onClick={onBuy}
          >
            {busy ? <><Loader2 size={13} className="animate-spin motion-reduce:animate-none" aria-hidden="true" />正在买</> : status.kind === 'outOfSeason' ? status.returns : '买'}
          </button>
        )}
        {onSee && !flow && (
          <button type="button" className="o3d-btn o3d-btn--quiet" data-testid="shop-see" tabIndex={stop} aria-label={`去看看${item.name}`} onClick={onSee}>去看看</button>
        )}
        {preview && (
          <button
            type="button"
            className="o3d-btn o3d-btn--quiet"
            data-testid="shop-try"
            tabIndex={stop}
            aria-pressed={preview.on}
            aria-disabled={preview.blocked ? true : undefined}
            aria-describedby={why ? whyId : undefined}
            aria-label={`${preview.on ? '不看了：' : ''}${preview.label}${item.name}`}
            title={preview.blocked ?? '只是看看，不会保存'}
            onClick={preview.blocked ? undefined : preview.toggle}
          >
            {preview.on ? '不看了' : preview.label}
          </button>
        )}
        </div>
      </div>
      {!tile && <ShopItemDetail item={item} preview={preview} flow={flow} onConfirm={onConfirm} onCancel={onCancel} onEquip={onEquip} onArrange={onArrange} onWardrobe={onWardrobe} onSee={onSee} />}
    </div>
  );
}

/**
 * What goes on with an item: that it is being tried on, and the steps of buying it. `pictured`: with its picture, for where
 * this does not stand right under the item itself (the wide shop).
 */
export function ShopItemDetail({ item, preview, flow, pictured = false, ...actions }: { pictured?: boolean } & Pick<RowProps, 'item' | 'preview' | 'flow' | 'onConfirm' | 'onCancel' | 'onEquip' | 'onArrange' | 'onWardrobe' | 'onSee'>) {
  return (
    <>
      {preview?.on && <p className="o3d-panel__note o3d-shop-item__trying" role="status" data-testid="shop-trying" ref={showWhole}>{preview.note}</p>}
      {flow && <FlowBox item={item} flow={flow} pictured={pictured} {...actions} />}
    </>
  );
}

function FlowBox({ pictured, ...props }: FlowProps & { pictured: boolean }) {
  if (!pictured) return <FlowSteps {...props} />;
  return <div className="o3d-shop-pictured"><ShopArt item={props.item} /><FlowSteps {...props} /></div>;
}

interface FlowProps {
  item: WorldCatalogItem; flow: PurchaseFlow; onConfirm: () => void; onCancel: () => void;
  onEquip?: () => void; onArrange?: () => void; onWardrobe?: () => void; onSee?: () => void;
}

/**
 * The steps themselves. `data-flow-focus` is where the focus goes by itself when a step begins: never a button that spends
 * (确认购买, 再试一次), nor one that goes on to something else (现在换上, 去换装, 去布置, 去看看). Those come after the one that only
 * closes the step, and take a press of their own.
 */
function FlowSteps({ item, flow, onConfirm, onCancel, onEquip, onArrange, onWardrobe, onSee }: FlowProps) {
  if (flow.stage === 'confirm' || flow.stage === 'busy') {
    const busy = flow.stage === 'busy';
    const textId = `${item.id}-confirm-text`;
    // The focus comes to 取消, read out with what is bought, for how much and by whom.
    return (
      <div className="o3d-shop-flow" role="group" aria-label={`确认购买${item.name}`} aria-describedby={textId} data-testid="shop-confirm">
        <p className="o3d-shop-flow__text" id={textId}>{flow.text}</p>
        <div className="o3d-row">
          <button type="button" className="o3d-btn" data-testid="shop-confirm-cancel" data-flow-focus aria-describedby={textId}
            aria-disabled={busy || undefined} onClick={busy ? undefined : onCancel}>取消</button>
          <button type="button" className="o3d-btn o3d-btn--primary" data-testid="shop-confirm-buy"
            aria-disabled={busy || undefined} aria-busy={busy} onClick={busy ? undefined : onConfirm}>
            {busy ? <><Loader2 size={13} className="animate-spin motion-reduce:animate-none" aria-hidden="true" />正在买…</> : '确认购买'}
          </button>
        </div>
      </div>
    );
  }
  if (flow.stage === 'failed') {
    const f = flow.failure;
    return (
      <div className={`o3d-shop-flow o3d-shop-flow--failed`} role="alert" data-testid={flow.unknown ? 'shop-unknown' : 'shop-error'}>
        <p className="o3d-shop-flow__head">{f.headline}</p>
        {f.detail && <p className="o3d-shop-flow__text">{f.detail}</p>}
        <p className="o3d-panel__note">{f.hint}</p>
        <div className="o3d-row">
          <button type="button" className="o3d-btn" data-testid="shop-error-dismiss" data-flow-focus onClick={onCancel}>知道了</button>
          {flow.retryable && <button type="button" className="o3d-btn o3d-btn--primary" data-testid="shop-retry" onClick={onConfirm}>再试一次</button>}
        </div>
      </div>
    );
  }
  const equip = flow.equip;
  const soon = equipRoute(item) === 'soon' && !!flow.ownedId;
  return (
    <div className="o3d-shop-flow o3d-shop-flow--done" role="status" data-testid="shop-result">
      <p className="o3d-shop-flow__head">{flow.duplicate ? `「${item.name}」之前已经买到了，这次没有再扣钱。` : `已买到「${item.name}」。`}</p>
      {flow.note && <p className="o3d-shop-flow__text">{flow.note}</p>}
      {flow.balanceText && <p className="o3d-shop-flow__text" data-testid="shop-result-balance">{flow.balanceText}</p>}
      {soon && <p className="o3d-shop-flow__text" id={`${item.id}-equip-soon`}>{equipSoonText(item.slot)}</p>}
      {onEquip && flow.ownedId && (
        equip === 'done' ? <p className="o3d-shop-flow__text">{item.category === 'gear' ? '已经用上了。' : item.category === 'decor' ? '已经换上了，刷新以后也还在。' : '已经穿上了。'}</p>
          : typeof equip === 'object' ? <p className="o3d-shop-flow__text">{equip.failed}</p>
          : <p className="o3d-shop-flow__text">现在换上？</p>
      )}
      <div className="o3d-row">
        <button type="button" className="o3d-btn" data-testid="shop-result-ok" data-flow-focus onClick={onCancel}>好的</button>
        {soon && (
          <button type="button" className="o3d-btn o3d-shop-buy" data-testid="shop-equip-soon" disabled aria-describedby={`${item.id}-equip-soon`}>
            穿上（即将开放）
          </button>
        )}
        {onEquip && flow.ownedId && equip !== 'done' && (
          <button type="button" className="o3d-btn o3d-btn--primary" data-testid="shop-equip-now" aria-disabled={equip === 'busy' || undefined} onClick={equip === 'busy' ? undefined : onEquip}>
            {equip === 'busy' ? '正在换…' : '现在换上'}
          </button>
        )}
        {onWardrobe && <button type="button" className="o3d-btn" onClick={onWardrobe}>去换装</button>}
        {(item.category === 'furniture' || item.category === 'decor') && onArrange && <button type="button" className="o3d-btn" onClick={onArrange}>去布置</button>}
        {onSee && <button type="button" className="o3d-btn" data-testid="shop-result-see" onClick={onSee}>去看看</button>}
      </div>
    </div>
  );
}

export default React.memo(ShopItemRow);
