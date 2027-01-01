// The member profile panel (design 6.1, 6.4): who a member is (MemberProfileHead.tsx) over up to three pages: the
// form (display name, tone, catchphrase, character, things at the desk), 「成长」 and 「职位」. A modal panel on
// the right, 380 wide, under the top bar.
// Data comes only from the world store (world/hooks.ts) and saves through its updateMemberProfile.
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { X } from 'lucide-react';
import type { WorldMemberProfile } from '@agent-office/shared';
import { useOfficeStore } from '../../store/useOfficeStore';
import { describeWorldFailure } from '../../world/api.ts';
import { useMemberDisplayName, useMemberProfile, useWorldStatus } from '../../world/hooks';
import { useWorldStore } from '../../world/store.ts';
import type { UiError } from '../../api/errors.ts';
import { Dialog } from '../Dialog';
import { FormFailure } from '../FormFailure';
import { GUARD_COOLING_CLASS, GuardLabel } from '../GuardLabel';
import { oneClickPerBurst } from '../oneClick.ts';
import { agreesTo, useGuardCooling, whyNot } from '../pressOrigin.ts';
import { useSecondPress } from '../secondPress.ts';
import { joinWithName } from '../uiNames.ts';
import {
  canSave,
  changedElsewhere,
  characterChoices,
  closeNeedsConfirm,
  draftFromProfile,
  sameDraft,
  submitProfile,
  TONE_NOTE,
  TONE_PRIVACY,
  type ProfileDraft,
} from './memberProfileForm.ts';
import { closeMemberProfile, useProfilePanel, type ProfileTab } from './memberProfileEntry.ts';
import { useOrgSync } from '../../org/hooks';
import { useOrgStore } from '../../org/store.ts';
import { tabList } from '../tabList.ts';
import type { ReturnTarget } from '../dialogLogic.ts';
import { DeskThings, ProfileTextField, TonePicker, VoicePreview } from './ProfileFields';
import { MemberGrowthTab } from './MemberGrowthTab';
import { MemberPositionTab } from './MemberPositionTab';
import { MemberProfileHead } from './MemberProfileHead';
import { goToShop } from './shopEntry.ts';
import { CharacterPicker } from './CharacterPicker';
import { HabitPicker } from './HabitPicker';
import { habitChoices, habitSource } from './habitSeam.ts';

/** Mounted once in App: renders the panel for whichever member an entry point opened. */
export const MemberProfileHost: React.FC = () => {
  const agentId = useProfilePanel((s) => s.agentId);
  const tab = useProfilePanel((s) => s.tab);
  const opener = useProfilePanel((s) => s.opener);
  const fallback = useProfilePanel((s) => s.fallback);
  const status = useWorldStatus();
  // A kernel without world routes (for example after reconnecting to an older one): the panel goes, quietly.
  useEffect(() => {
    if (agentId && status === 'unavailable') closeMemberProfile();
  }, [agentId, status]);
  if (!agentId || status === 'unavailable') return null;
  return <MemberProfilePanel key={agentId} agentId={agentId} initialTab={tab} onClose={closeMemberProfile} returnFocus={[opener, fallback]} />;
};

const TABS: ReadonlyArray<[ProfileTab, string]> = [['form', '资料'], ['growth', '成长'], ['position', '职位']];

type Notice =
  | { kind: 'saved' }
  | { kind: 'conflict'; error: UiError }
  | { kind: 'failed'; error: UiError };

interface PanelProps {
  agentId: string;
  onClose: () => void;
  initialTab?: ProfileTab;
  /** Where focus goes back on close, in order (the entry point's control, then a sure place). */
  returnFocus?: ReturnTarget[];
}

/**
 * On the shared components/Dialog.tsx: role=dialog with the title as its name, focus into the first field,
 * Tab kept inside, Esc (or a click on the dimmed page) closes (asking first when there are unsaved changes;
 * a second Esc while asking keeps editing), focus back to the entry point that opened it.
 */
export const MemberProfilePanel: React.FC<PanelProps> = ({ agentId, onClose, initialTab = 'form', returnFocus }) => {
  useOrgSync();
  const hasOrg = useOrgStore((s) => s.org !== null);
  const [chosenTab, setTab] = useState<ProfileTab>(initialTab);
  const tab = chosenTab === 'position' && !hasOrg ? 'form' : chosenTab;
  const current = useMemberProfile(agentId);
  const name = useMemberDisplayName(agentId);
  const tool = useOfficeStore((s) => s.agents.find((a) => a.id === agentId)?.displayName) || agentId;
  const update = useWorldStore((s) => s.updateMemberProfile);
  const catalogItems = useWorldStore((s) => s.catalog?.items);

  // Editing starts from the profile on screen when the panel opens; until it is there, from the latest copy.
  const [pinned, setBase] = useState<WorldMemberProfile | null>(current);
  const base = pinned ?? current;
  const [ownDraft, setDraft] = useState<ProfileDraft | null>(null);
  const draft = ownDraft ?? draftFromProfile(base);
  const [saving, setSaving] = useState(false);
  const [notice, setNotice] = useState<Notice | null>(null);
  const [confirming, setConfirming] = useState(false);
  const [discardNotTaken, setDiscardNotTaken] = useState('');
  const savingRef = useRef(false);
  const discardGuardName = confirming ? `profile-discard ${agentId}` : '';
  const discardCooling = useGuardCooling(discardGuardName);
  const discardShowing = confirming ? `discard:${agentId}` : '';
  const onDiscardChanged = useCallback(() => setDiscardNotTaken(''), []);
  const second = useSecondPress<string>(confirming ? [discardShowing] : [], onDiscardChanged);
  const mounted = useRef(true);
  const firstFieldRef = useRef<HTMLInputElement>(null);
  const tabRef = useRef<HTMLButtonElement>(null);
  const keepEditingRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  useEffect(() => {
    if (confirming) keepEditingRef.current?.focus({ preventScroll: true });
  }, [confirming]);

  // 「人物」: catalog characters plus 「默认」; no field at all while the catalog has none (or is not loaded).
  const characters = useMemo(() => characterChoices(catalogItems, base?.characterKey ?? null), [catalogItems, base?.characterKey]);
  const habits = habitSource();
  const form = base ? { base, draft, saving } : null;
  const saveable = form ? canSave(form) : false;
  const elsewhere = base ? changedElsewhere(base, current, saving) : false;

  const requestClose = () => {
    if (form && closeNeedsConfirm(form)) setConfirming(true);
    else onClose();
  };

  /** Where unsaved text would be lost, it is asked about first (the button can be pressed again). */
  const leaveFor = (go: () => void) => {
    if (form && closeNeedsConfirm(form)) return setConfirming(true);
    onClose();
    go();
  };

  const edit = (patch: Partial<ProfileDraft>) => {
    setDraft({ ...draft, ...patch });
    if (notice?.kind === 'saved') setNotice(null);
  };

  const reloadLatest = () => {
    if (!current) return;
    setBase(current);
    setDraft(draftFromProfile(current));
    setNotice(null);
    firstFieldRef.current?.focus({ preventScroll: true });
  };

  const save = async (e?: React.FormEvent) => {
    e?.preventDefault();
    if (!base || savingRef.current || !canSave({ base, draft, saving: false })) return;
    savingRef.current = true;
    setSaving(true);
    setNotice(null);
    const submitted = draft;
    const result = await submitProfile(update, agentId, base, draft);
    savingRef.current = false;
    if (!mounted.current) return;
    setSaving(false);
    if (result.kind === 'saved') {
      const latest = useWorldStore.getState().members[agentId] ?? base;
      setBase(latest);
      // Text typed while saving stays; otherwise show the stored (trimmed) values.
      setDraft((d) => (d === null || sameDraft(d, submitted) ? draftFromProfile(latest) : d));
      setNotice({ kind: 'saved' });
    } else if (result.kind === 'conflict') {
      setNotice({ kind: 'conflict', error: describeWorldFailure('updateMemberProfile', result.error) });
    } else if (result.kind === 'failed') {
      setNotice({ kind: 'failed', error: describeWorldFailure('updateMemberProfile', result.error) });
    }
  };

  const tabs = tabList<ProfileTab>({
    keys: hasOrg ? ['form', 'growth', 'position'] : ['form', 'growth'], active: tab, onSelect: setTab, idPrefix: 'member-profile', label: '成员资料的几页',
  });
  const openOrg = () => leaveFor(() => useOfficeStore.getState().openSettings('org'));

  const titleId = 'member-profile-title';
  const noteId = 'member-profile-tone-note';

  return (
    <Dialog
      open
      onClose={() => (confirming ? setConfirming(false) : requestClose())}
      labelledBy={titleId}
      placement="right"
      initialFocus={initialTab === 'form' ? firstFieldRef : tabRef}
      reclaimFocus
      returnFocus={returnFocus}
      testId="member-profile-panel"
      panelData={{ 'data-member': agentId }}
      // Below the top bar at every width, like the ledger drawer (block P3c; it used to cover the bar below 1280px).
      layerClassName="top-10 z-50"
      backdropClassName="bg-ao-scrim"
      className="w-[380px] max-w-full bg-ao-surface border-l border-ao-hairline shadow-ao-drawer flex flex-col min-h-0"
    >
        <div className="shrink-0 px-4 py-3 border-b border-ao-hairline flex items-start gap-2">
          <div className="flex-1 min-w-0">
            <h2 id={titleId} className="text-ao-title font-semibold text-ao-primary truncate">
              {joinWithName(tab === 'form' ? ['修改', name, '的资料'] : [name, '的资料'])}
            </h2>
            <p className="text-ao-caption text-ao-muted truncate" data-testid="member-profile-tool">
              工具：{tool}
            </p>
          </div>
          <button
            type="button"
            aria-label="关闭成员资料"
            data-testid="member-profile-close"
            onClick={requestClose}
            className="h-7 w-7 rounded-md flex items-center justify-center text-ao-muted hover:text-ao-primary ao-btn-quiet cursor-pointer shrink-0"
          >
            <X className="w-4 h-4" aria-hidden="true" />
          </button>
        </div>

        {!base ? (
          <div className="flex-1 p-4 text-ao-body text-ao-muted" role="status">
            暂时读不到这位成员的资料。关掉后稍等一下再打开。
          </div>
        ) : (
          <>
          <MemberProfileHead agentId={agentId} onOpenOrg={openOrg} />
          <div {...tabs.list} className="shrink-0 px-4 pt-2 border-b border-ao-hairline flex items-center gap-1">
            {TABS.filter(([key]) => key !== 'position' || hasOrg).map(([key, label]) => (
              <button
                key={key} type="button" ref={key === tab ? tabRef : undefined} data-testid={`member-profile-tab-${key}`} {...tabs.tab(key)} onClick={() => setTab(key)}
                className={`h-8 px-3 -mb-px border-b-2 text-ao-body cursor-pointer transition-colors duration-ao-fast ${
                  key === tab ? 'border-[var(--ao-accent)] text-ao-primary font-medium' : 'border-transparent text-ao-secondary hover:text-ao-primary'}`}
              >
                {label}
              </button>
            ))}
          </div>
          {/* Unsaved text is kept while another page is looked at; the save row then stays in sight. */}
          <form onSubmit={(e) => void save(e)} className="flex-1 min-h-0 flex flex-col" noValidate>
            {/* key: each page starts at its top. */}
            <div key={tab} data-testid="member-profile-scroll" className="flex-1 min-h-0 overflow-y-auto px-4 py-3 ao-panel-scroll" {...tabs.panel()}>
              {tab === 'growth' ? <MemberGrowthTab agentId={agentId} /> : tab === 'position' ? <MemberPositionTab agentId={agentId} onOpenOrg={openOrg} /> : (
              <div className="space-y-4">
              {!base.known && (
                <p data-testid="member-profile-uninstalled" className="px-3 py-2 rounded-md bg-ao-subtle border border-ao-hairline text-ao-caption text-ao-secondary">
                  这位成员已经卸载了。它的资料和钱包还留着，重新装上后会接着用；现在改的资料也会保存。
                </p>
              )}

              {notice?.kind !== 'conflict' && elsewhere && (
                <div role="status" data-testid="member-profile-elsewhere" className="px-3 py-2 rounded-md border border-ao-hairline bg-ao-subtle space-y-1">
                  <p className="text-ao-caption text-ao-secondary">
                    这份资料刚在别处改过。你填的内容还在，保存时只会改你动过的项；也可以先看看最新的。
                  </p>
                  <button type="button" data-testid="member-profile-reload" onClick={reloadLatest} className="h-7 px-2 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer">
                    用最新的重新编辑
                  </button>
                </div>
              )}

              <ProfileTextField
                id="profile-display-name"
                field="displayName"
                label="显示名"
                value={draft.displayName}
                placeholder={tool}
                hint={`留空就显示工具名「${tool}」。`}
                onChange={(displayName) => edit({ displayName })}
                inputRef={firstFieldRef}
              />

              <TonePicker value={draft.tonePreset} onChange={(tonePreset) => edit({ tonePreset })} describedBy={noteId} />

              <ProfileTextField
                id="profile-tone-text"
                field="toneText"
                label="语气补充（可不填）"
                value={draft.toneText}
                placeholder="例如：先说结论，再说理由"
                hint="一行字，补充上面选的语气。"
                onChange={(toneText) => edit({ toneText })}
              />

              <ProfileTextField
                id="profile-catchphrase"
                field="catchphrase"
                label="口头禅（可不填）"
                value={draft.catchphrase}
                placeholder="例如：稳了"
                hint="成员偶尔会说一次。"
                onChange={(catchphrase) => edit({ catchphrase })}
              />

              <VoicePreview tone={draft.tonePreset} catchphrase={draft.catchphrase} />

              <div id={noteId} data-testid="member-profile-tone-note" className="text-ao-caption text-ao-muted space-y-1">
                <p>{TONE_NOTE}</p>
                <p>{TONE_PRIVACY}</p>
              </div>

              {characters.length > 0 && (
                <CharacterPicker choices={characters} value={draft.characterKey} onChange={(characterKey) => edit({ characterKey })} />
              )}
              {habits && base && (
                <HabitPicker choices={habitChoices(habits, agentId, habits.textOf(base))} value={draft.habit ?? ''} onChange={(habit) => edit({ habit })} />
              )}
              <DeskThings profile={current ?? base} onChange={() => leaveFor(() => goToShop('gear', agentId))} />
              </div>
              )}
            </div>

            {(tab === 'form' || confirming || notice || (form && closeNeedsConfirm(form))) && <div className="shrink-0 px-4 py-3 border-t border-ao-hairline space-y-2">
              {/* Here, not among the fields: those scroll, and what was saved from may be far from their top. */}
              {notice?.kind === 'conflict' && (
                <FormFailure kind="changed" testId="member-profile-conflict" headline={notice.error.headline} hint={notice.error.hint}>
                  <button type="button" data-testid="member-profile-reload" onClick={reloadLatest} className="h-7 px-2 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer">
                    用最新的重新编辑
                  </button>
                </FormFailure>
              )}
              {notice?.kind === 'failed' && (
                <FormFailure testId="member-profile-error" detail={notice.error} headline={notice.error.headline} hint={`${notice.error.hint} 刚才填的内容还在，可以再点一次保存。`} />
              )}
              <p role="status" aria-live="polite" data-testid="member-profile-status" className="text-ao-caption text-ao-muted min-h-[1em]">
                {saving ? '正在保存…' : notice?.kind === 'saved' ? '已保存。' : ''}
              </p>
              {confirming ? (
                <div role="group" aria-labelledby="member-profile-confirm-text" data-testid="member-profile-confirm" data-focus-place {...oneClickPerBurst} className="space-y-2">
                  <p id="member-profile-confirm-text" role="alert" className="text-ao-body text-ao-primary">
                    {saving ? '还在保存。现在关掉，就看不到保存结果了。' : '还有改动没保存，关掉就丢了。'}
                  </p>
                  <div className="flex items-center justify-end gap-2">
                    <button ref={keepEditingRef} type="button" data-testid="member-profile-keep" onClick={() => { setConfirming(false); setDiscardNotTaken(''); }} className="h-8 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer">
                      继续编辑
                    </button>
                    <button
                      type="button"
                      data-testid="member-profile-discard"
                      aria-disabled={discardCooling || undefined}
                      {...agreesTo(
                        discardGuardName,
                        (waited) => {
                          if (!waited || second.press(discardShowing, discardShowing, false, waited) !== 'agree') {
                            setDiscardNotTaken(whyNot('just-changed', '没有关闭', '未保存提示', '不保存，关掉'));
                            return false;
                          }
                          setDiscardNotTaken('');
                          onClose();
                          return true;
                        },
                        (why) => setDiscardNotTaken(whyNot(why, '没有关闭', '未保存提示', '不保存，关掉')),
                      )}
                      className={`h-8 px-3 rounded-md text-ao-body text-red-700 dark:text-red-300 ao-btn cursor-pointer ${discardCooling ? GUARD_COOLING_CLASS : ''}`}
                    >
                      <GuardLabel label="不保存，关掉" cooling={discardCooling} />
                    </button>
                  </div>
                  {discardNotTaken && <p role="alert" className="text-ao-caption text-red-600 dark:text-red-400">{discardNotTaken}</p>}
                </div>
              ) : (
                <div className="flex items-center justify-end gap-2">
                  <button
                    type="submit"
                    data-testid="member-profile-save"
                    disabled={!saveable}
                    aria-busy={saving || undefined}
                    className="h-8 px-3 rounded-md text-ao-body font-medium ao-btn-primary cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed"
                  >
                    {saving ? '正在保存…' : '保存'}
                  </button>
                  <button type="button" onClick={requestClose} className="h-8 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer">
                    关闭
                  </button>
                </div>
              )}
            </div>}
          </form>
          </>
        )}
    </Dialog>
  );
};
