// 换装 (block B15, design 6.7): pick a member and the camera moves in on them (the view passes the
// member to CameraRig as the focus, nothing in the rig changes). Each place of the look lists what the
// member owns; a click puts it on, a second click takes it off (back to the default). Equipping goes
// through the world data layer: the person changes at once (optimistic) and changes back if the kernel
// refuses. Items not owned can be tried on: only the picture changes (setLookPreview), nothing is
// stored, and closing the panel takes it off.
import { useCallback, useEffect, useId, useMemo, useRef, useState, type RefObject } from 'react';
import type { EquipmentSlot } from '@agent-office/shared';
import { Loader2, X } from 'lucide-react';
import { useOfficeStore } from '../../store/useOfficeStore';
import { useWorldStore } from '../../world/store.ts';
import { describeWorldFailure, type WorldApiError } from '../../world/api.ts';
import { memberNameText, selectMemberName } from '../../world/model.ts';
import { useMemberName } from '../../world/hooks.ts';
import { characterChoices } from '../../components/world/memberProfileForm.ts';
import { shopMembers } from '../../components/world/shopModel.ts';
import { useDialogFocus } from '../../components/world/useDialogFocus.ts';
import type { LookPlace } from '../logic/appearance.ts';
import { PLACE_LABEL, choiceLabel, drawnLook, isGearPlace, toggleStep, wardrobeSlots, type WardrobeChoice, type WardrobePlace } from '../logic/wardrobe.ts';
import { setLookPreview, type LookPreview } from '../hooks/useMemberProfile';

export interface WardrobePanelProps {
  memberId: string;
  /** Members on screen in the office, for the member picker (the world's known members are added). */
  memberIds: readonly string[];
  onPickMember: (memberId: string) => void;
  onClose: () => void;
  returnTo: RefObject<HTMLElement | null>;
  /** Opens the shop on the clothes tab for this member. */
  onOpenShop?: (memberId: string) => void;
}

type Busy = { place: WardrobePlace; key: string } | null;

export function WardrobePanel({ memberId, memberIds, onPickMember, onClose, returnTo, onOpenShop }: WardrobePanelProps) {
  const world = useWorldStore();
  const agents = useOfficeStore(s => s.agents);
  const panelRef = useRef<HTMLDivElement | null>(null);
  const titleId = useId();
  const [busy, setBusy] = useState<Busy>(null);
  const [message, setMessage] = useState<{ text: string; failed: boolean } | null>(null);
  const [trying, setTrying] = useState<LookPreview | null>(null);
  const alive = useRef(true);
  useEffect(() => () => { alive.current = false; }, []);

  const closeRef = useRef(onClose);
  useEffect(() => { closeRef.current = onClose; }, [onClose]);
  const stableClose = useCallback(() => closeRef.current(), []);
  // '.o3d': a click on the office's toolbar or picture leaves Esc to this panel (review fix 3).
  useDialogFocus(panelRef, true, stableClose, returnTo, '.o3d');

  // The try-on is only a picture: it goes when the member changes or the panel closes.
  useEffect(() => { setLookPreview(trying); }, [trying]);
  useEffect(() => () => setLookPreview(null), []);
  // The connection to the kernel dropped: a try-on goes (it belongs to the world on screen, review fix 10).
  const connected = useOfficeStore(s => s.wsStatus === 'connected');
  if (!connected && trying) setTrying(null);
  const noLookId = useId();
  const [shownFor, setShownFor] = useState(memberId);
  if (shownFor !== memberId) {
    setShownFor(memberId);
    setTrying(null);
    setMessage(null);
  }

  // Names follow the office's rule everywhere (world/hooks.ts useMemberName): 「小林」 in sentences, 「小林（Claude Code）」 as a label.
  const memberName = useMemberName(memberId);
  const name = memberName.name;
  const label = memberNameText(memberName);
  const members = useMemo(() => {
    const list = shopMembers(world.members, agents);
    for (const id of memberIds) if (!list.some(m => m.agentId === id)) list.push({ agentId: id, name: memberNameText(selectMemberName(world, id, agents)) });
    return list;
  }, [world, agents, memberIds]);
  const slots = useMemo(() => wardrobeSlots(world, memberId), [world, memberId]);
  // The same choices as the profile panel's 「人物」 field (memberProfileForm.ts characterChoices): 默认 first, a
  // retired character only for the member using it, a current character the catalog lacks as 「现在用的人物」.
  const current = world.members[memberId]?.characterKey ?? null;
  const characters = useMemo(() => characterChoices(world.catalog?.items, current), [world.catalog, current]);
  const ready = world.status === 'ready' && !!world.catalog;

  const run = async (place: WardrobePlace, key: string, done: string, act: () => Promise<{ ok: true } | { ok: false; error: WorldApiError }>, action: 'equipItem' | 'unequipItem' | 'updateMemberProfile') => {
    if (busy) return;
    setTrying(null);
    setBusy({ place, key });
    setMessage(null);
    const outcome = await act();
    if (!alive.current) return;
    setBusy(null);
    setMessage(outcome.ok ? { text: done, failed: false } : { text: describeWorldFailure(action, outcome.error).headline + '。已换回原来的样子。', failed: true });
  };

  const clickOwned = (slot: EquipmentSlot, c: WardrobeChoice) => {
    const s = slots.find(x => x.slot === slot);
    if (!c.ownedId || !s) return;
    const step = toggleStep(slot, s.equipped, c.ownedId);
    if (step.kind === 'equip') {
      void run(slot, c.itemId, `${name}${isGearPlace(slot) ? '用' : '穿'}上了${c.name}。`, () => useWorldStore.getState().equip(memberId, slot, step.ownedId), 'equipItem');
    } else {
      void run(slot, c.itemId, `${name}的${PLACE_LABEL[slot]}换回默认了。`, () => useWorldStore.getState().unequip(memberId, slot), 'unequipItem');
    }
  };

  const clearSlot = (slot: EquipmentSlot) => {
    void run(slot, 'default', `${name}的${PLACE_LABEL[slot]}换回默认了。`, () => useWorldStore.getState().unequip(memberId, slot), 'unequipItem');
  };

  const pickCharacter = (itemId: string | null, label: string) => {
    void run('character', itemId ?? 'default', itemId ? `${name}换成了${label}。` : `${name}换回默认的人物了。`,
      () => useWorldStore.getState().updateMemberProfile(memberId, { characterKey: itemId }), 'updateMemberProfile');
  };

  const tryOn = (slot: EquipmentSlot, c: WardrobeChoice) => {
    // Something this build can draw is in a place of the look (drawnLook), so the preview can show it.
    if (busy || !connected || !drawnLook(c.assetKey, slot)) return;
    const place = slot as LookPlace;
    const same = trying && trying.place === place && trying.assetKey === c.assetKey;
    setMessage(null);
    setTrying(same ? null : { agentId: memberId, place, assetKey: c.assetKey });
  };

  const triedItem = trying ? slots.flatMap(s => s.tryOn).find(c => c.assetKey === trying.assetKey) : undefined;
  const spinner = (place: WardrobePlace, key: string) => busy && busy.place === place && busy.key === key
    ? <Loader2 size={12} className="animate-spin motion-reduce:animate-none" aria-hidden="true" /> : null;

  return (
    <div
      ref={panelRef}
      className="o3d-panel o3d-wardrobe ao-panel-scroll"
      role="dialog"
      aria-modal="false"
      aria-labelledby={titleId}
      tabIndex={-1}
      data-testid="wardrobe-panel"
      data-member={memberId}
    >
      <div className="o3d-row">
        <h2 id={titleId} className="o3d-panel__title o3d-row__label" style={{ margin: 0 }}>换装 · {label}</h2>
        <button type="button" className="o3d-btn o3d-card__close" aria-label="关闭换装" onClick={onClose}>
          <X size={14} aria-hidden="true" />
        </button>
      </div>
      <label className="o3d-row">
        <span className="o3d-panel__note">给谁换</span>
        <select className="o3d-select" data-testid="wardrobe-member-select" data-autofocus value={memberId} aria-disabled={busy ? true : undefined}
          onChange={e => { if (!busy) onPickMember(e.target.value); }}>
          {members.map(m => <option key={m.agentId} value={m.agentId}>{m.name}</option>)}
        </select>
      </label>
      <div className="o3d-panel__note">点已拥有的东西就穿上，再点一次换回默认。换装不花钱。没买的可以先试穿，只是看看，不会保存。</div>
      {!ready ? (
        <p className="o3d-panel__note o3d-row" data-testid="wardrobe-loading">
          <Loader2 size={13} className="animate-spin motion-reduce:animate-none" aria-hidden="true" />正在读取衣柜…
        </p>
      ) : (
        <>
          <section className="o3d-wardrobe__place" aria-label="人物">
            <div className="o3d-panel__title">人物</div>
            <div className="o3d-wardrobe__choices">
              {characters.map(c => {
                const on = c.key === current;
                return (
                  <button key={c.key ?? 'default'} type="button" className="o3d-btn" data-testid={`wardrobe-character-${c.key ?? 'default'}`}
                    aria-pressed={on} aria-disabled={busy ? true : undefined}
                    aria-label={`人物：${c.name}${on ? '，正在用' : ''}`} onClick={() => { if (!on) pickCharacter(c.key, c.name); }}>
                    {spinner('character', c.key ?? 'default')}{c.name}
                  </button>
                );
              })}
              {characters.length === 0 && <span className="o3d-panel__note">目录里还没有人物。</span>}
            </div>
          </section>
          {slots.map(s => (
            <section key={s.slot} className="o3d-wardrobe__place" aria-label={s.label} data-testid={`wardrobe-slot-${s.slot}`}>
              <div className="o3d-panel__title">{s.label}</div>
              <div className="o3d-wardrobe__choices">
                <button type="button" className="o3d-btn" aria-pressed={!s.equipped} disabled={!s.equipped} aria-disabled={busy ? true : undefined}
                  aria-label={`${s.label}：默认${s.equipped ? '，点一下换回默认' : '，正在用'}`} onClick={() => clearSlot(s.slot)}>
                  {spinner(s.slot, 'default')}默认
                </button>
                {s.owned.map(c => (
                  <button key={c.ownedId} type="button" className="o3d-btn" data-testid="wardrobe-owned" data-item-id={c.itemId}
                    aria-pressed={c.equipped} aria-disabled={busy ? true : undefined} aria-label={choiceLabel(c, s.slot)} title={choiceLabel(c, s.slot)}
                    onClick={() => clickOwned(s.slot, c)}>
                    {spinner(s.slot, c.itemId)}{c.name}{!c.drawable && '（占位）'}
                  </button>
                ))}
              </div>
              {s.owned.length === 0 && <div className="o3d-panel__note">还没有买过{s.label}。</div>}
              {s.tryOn.length > 0 && (
                <div className="o3d-wardrobe__choices" role="group" aria-label={`试穿${s.label}`}>
                  <span className="o3d-panel__note">试穿</span>
                  {s.tryOn.map(c => {
                    const on = !!trying && trying.place === s.slot && trying.assetKey === c.assetKey;
                    const drawable = !!drawnLook(c.assetKey, s.slot);
                    // Without a look the button stays reachable and says so in words (review fix 12).
                    return (
                      <button key={c.itemId} type="button" className="o3d-btn o3d-btn--quiet" data-testid="wardrobe-try" data-item-id={c.itemId}
                        aria-pressed={on} aria-disabled={busy || !drawable || !connected ? true : undefined}
                        aria-describedby={drawable ? undefined : noLookId}
                        title={drawable ? `试穿${c.name}（不会保存）` : undefined}
                        onClick={() => tryOn(s.slot, c)}>
                        {c.name}{!drawable && '（暂无外观）'}
                      </button>
                    );
                  })}
                </div>
              )}
            </section>
          ))}
        </>
      )}
      {slots.some(s => s.tryOn.some(c => !drawnLook(c.assetKey, s.slot))) && (
        <p className="o3d-panel__note" id={noLookId} style={{ margin: 0 }}>标「暂无外观」的还画不出来，试穿看不出变化；买了以后先显示默认样子。</p>
      )}
      {!connected && <p className="o3d-panel__note" role="status" style={{ margin: 0 }}>和本地服务断开了，暂时不能试穿；连上后再试。</p>}
      {trying && (
        <div className="o3d-shop-flow" role="status" data-testid="wardrobe-trying">
          <p className="o3d-shop-flow__text">正在试穿「{triedItem?.name ?? trying.assetKey}」：没买，不会保存。</p>
          <div className="o3d-row">
            {onOpenShop && <button type="button" className="o3d-btn o3d-btn--primary" onClick={() => onOpenShop(memberId)}>去买这件</button>}
            <button type="button" className="o3d-btn" onClick={() => setTrying(null)}>不试了</button>
          </div>
        </div>
      )}
      <p className={message?.failed ? 'o3d-shop-flow__head' : 'o3d-panel__note'} role={message?.failed ? 'alert' : 'status'} data-testid="wardrobe-message" style={{ margin: 0 }}>
        {message?.text ?? ''}
      </p>
    </div>
  );
}
