// The member profile panel (design 6.1): display name, tone preset, tone text and catchphrase of one
// member. A modal panel on the right, 360 wide under the top bar; below 1280 wide a full-height drawer.
// Data comes only from the world store (world/hooks.ts) and saves through its updateMemberProfile.
import React, { useEffect, useMemo, useRef, useState } from 'react';
import { motion } from 'framer-motion';
import { X } from 'lucide-react';
import type { WorldMemberProfile } from '@agent-office/shared';
import { useOfficeStore } from '../../store/useOfficeStore';
import { describeWorldFailure } from '../../world/api.ts';
import { useMemberDisplayName, useMemberProfile, useWorldStatus } from '../../world/hooks';
import { useWorldStore } from '../../world/store.ts';
import type { UiError } from '../../api/errors.ts';
import { MOTION_BASE } from '../../utils/motion';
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
import { closeMemberProfile, useProfilePanel } from './memberProfileEntry.ts';
import { ProfileTextField, TonePicker } from './ProfileFields';
import { CharacterPicker } from './CharacterPicker';

const FOCUSABLE = 'button:not([disabled]), input:not([disabled]):not([type="radio"]), input[type="radio"]:checked, [tabindex]:not([tabindex="-1"])';

/** Mounted once in App: renders the panel for whichever member an entry point opened. */
export const MemberProfileHost: React.FC = () => {
  const agentId = useProfilePanel((s) => s.agentId);
  const status = useWorldStatus();
  // A kernel without world routes (for example after reconnecting to an older one): the panel goes, quietly.
  useEffect(() => {
    if (agentId && status === 'unavailable') closeMemberProfile();
  }, [agentId, status]);
  if (!agentId || status === 'unavailable') return null;
  return <MemberProfilePanel key={agentId} agentId={agentId} onClose={closeMemberProfile} />;
};

type Notice =
  | { kind: 'saved' }
  | { kind: 'conflict'; error: UiError }
  | { kind: 'failed'; error: UiError };

interface PanelProps {
  agentId: string;
  onClose: () => void;
}

export const MemberProfilePanel: React.FC<PanelProps> = ({ agentId, onClose }) => {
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
  const savingRef = useRef(false);
  const mounted = useRef(true);
  const rootRef = useRef<HTMLDivElement>(null);
  const firstFieldRef = useRef<HTMLInputElement>(null);
  const keepEditingRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    mounted.current = true;
    const id = requestAnimationFrame(() => (firstFieldRef.current ?? rootRef.current)?.focus({ preventScroll: true }));
    return () => {
      mounted.current = false;
      cancelAnimationFrame(id);
    };
  }, []);

  useEffect(() => {
    if (confirming) keepEditingRef.current?.focus({ preventScroll: true });
  }, [confirming]);

  // 「人物」: catalog characters plus 「默认」; no field at all while the catalog has none (or is not loaded).
  const characters = useMemo(() => characterChoices(catalogItems, base?.characterKey ?? null), [catalogItems, base?.characterKey]);
  const form = base ? { base, draft, saving } : null;
  const saveable = form ? canSave(form) : false;
  const elsewhere = base ? changedElsewhere(base, current, saving) : false;

  const requestClose = () => {
    if (form && closeNeedsConfirm(form)) setConfirming(true);
    else onClose();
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

  const onKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.key === 'Escape') {
      // The 3D card and the app shell also listen for Escape; this panel is on top and takes it.
      e.preventDefault();
      e.stopPropagation();
      if (confirming) setConfirming(false);
      else requestClose();
      return;
    }
    if (e.key !== 'Tab' || !rootRef.current) return;
    const items = [...rootRef.current.querySelectorAll<HTMLElement>(FOCUSABLE)];
    if (!items.length) return;
    const first = items[0];
    const last = items[items.length - 1];
    const active = document.activeElement;
    if (e.shiftKey && (active === first || active === rootRef.current)) {
      e.preventDefault();
      last.focus();
    } else if (!e.shiftKey && active === last) {
      e.preventDefault();
      first.focus();
    }
  };

  const titleId = 'member-profile-title';
  const noteId = 'member-profile-tone-note';

  return (
    <div className="fixed inset-0 z-50" data-handles-escape="">
      <motion.div aria-hidden="true" initial={{ opacity: 0 }} animate={{ opacity: 1 }} transition={MOTION_BASE} className="absolute inset-0 bg-ao-scrim" onClick={requestClose} />
      <motion.div
        ref={rootRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        tabIndex={-1}
        data-testid="member-profile-panel"
        data-member={agentId}
        onKeyDown={onKeyDown}
        initial={{ x: 48, opacity: 0 }}
        animate={{ x: 0, opacity: 1 }}
        transition={MOTION_BASE}
        className="absolute right-0 bottom-0 top-0 min-[1280px]:top-10 w-[360px] max-w-full bg-ao-surface border-l border-ao-hairline shadow-ao-drawer flex flex-col min-h-0 outline-none"
      >
        <div className="shrink-0 px-4 py-3 border-b border-ao-hairline flex items-start gap-2">
          <div className="flex-1 min-w-0">
            <h2 id={titleId} className="text-ao-title font-semibold text-ao-primary truncate">
              修改{name}的资料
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
          <form onSubmit={(e) => void save(e)} className="flex-1 min-h-0 flex flex-col" noValidate>
            <div className="flex-1 min-h-0 overflow-y-auto px-4 py-3 space-y-4">
              {!base.known && (
                <p data-testid="member-profile-uninstalled" className="px-3 py-2 rounded-md bg-ao-subtle border border-ao-hairline text-ao-caption text-ao-secondary">
                  这位成员已经卸载了。它的资料和钱包还留着，重新装上后会接着用；现在改的资料也会保存。
                </p>
              )}

              {notice?.kind === 'conflict' ? (
                <div role="alert" data-testid="member-profile-conflict" className="px-3 py-2 rounded-md border border-amber-500/60 bg-amber-500/10 space-y-1">
                  <p className="text-ao-body font-medium text-amber-700 dark:text-amber-300">{notice.error.headline}</p>
                  <p className="text-ao-caption text-ao-secondary">{notice.error.hint}</p>
                  <button type="button" data-testid="member-profile-reload" onClick={reloadLatest} className="h-7 px-2 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer">
                    用最新的重新编辑
                  </button>
                </div>
              ) : elsewhere ? (
                <div role="status" data-testid="member-profile-elsewhere" className="px-3 py-2 rounded-md border border-ao-hairline bg-ao-subtle space-y-1">
                  <p className="text-ao-caption text-ao-secondary">
                    这份资料刚在别处改过。你填的内容还在，保存时只会改你动过的项；也可以先看看最新的。
                  </p>
                  <button type="button" data-testid="member-profile-reload" onClick={reloadLatest} className="h-7 px-2 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer">
                    用最新的重新编辑
                  </button>
                </div>
              ) : null}

              {notice?.kind === 'failed' && (
                <div role="alert" data-testid="member-profile-error" className="px-3 py-2 rounded-md border border-red-500/50 bg-red-500/10 space-y-1">
                  <p className="text-ao-body font-medium text-red-700 dark:text-red-300">{notice.error.headline}</p>
                  <p className="text-ao-caption text-ao-secondary">{notice.error.hint} 刚才填的内容还在，可以再点一次保存。</p>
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

              <div id={noteId} data-testid="member-profile-tone-note" className="text-ao-caption text-ao-muted space-y-1">
                <p>{TONE_NOTE}</p>
                <p>{TONE_PRIVACY}</p>
              </div>

              {characters.length > 0 && (
                <CharacterPicker choices={characters} value={draft.characterKey} onChange={(characterKey) => edit({ characterKey })} />
              )}
            </div>

            <div className="shrink-0 px-4 py-3 border-t border-ao-hairline space-y-2">
              <p role="status" aria-live="polite" data-testid="member-profile-status" className="text-ao-caption text-ao-muted min-h-[1em]">
                {saving ? '正在保存…' : notice?.kind === 'saved' ? '已保存。' : ''}
              </p>
              {confirming ? (
                <div role="group" aria-labelledby="member-profile-confirm-text" data-testid="member-profile-confirm" className="space-y-2">
                  <p id="member-profile-confirm-text" role="alert" className="text-ao-body text-ao-primary">
                    {saving ? '还在保存。现在关掉，就看不到保存结果了。' : '还有改动没保存，关掉就丢了。'}
                  </p>
                  <div className="flex items-center justify-end gap-2">
                    <button ref={keepEditingRef} type="button" data-testid="member-profile-keep" onClick={() => setConfirming(false)} className="h-8 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer">
                      继续编辑
                    </button>
                    <button type="button" data-testid="member-profile-discard" onClick={onClose} className="h-8 px-3 rounded-md text-ao-body text-red-700 dark:text-red-300 ao-btn cursor-pointer">
                      不保存，关掉
                    </button>
                  </div>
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
            </div>
          </form>
        )}
      </motion.div>
    </div>
  );
};
