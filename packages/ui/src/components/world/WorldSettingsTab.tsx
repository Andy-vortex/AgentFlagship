import React, { useId, useRef, useState } from 'react';
import { AlertCircle, RefreshCw } from 'lucide-react';
import { describeWorldFailure } from '../../world/api.ts';
import { useWorldStore } from '../../world/store.ts';
import { SoundSettingsSection } from '../../office3d/sound/SoundSettingsSection';
import {
  WORLD_NAME_FALLBACK,
  WORLD_NAME_MAX,
  canSave,
  changedElsewhere,
  followStore,
  initialNameForm,
  quarantinedText,
  nameDraft,
  reloadLatest,
  saveName,
  typed,
  type NameForm,
  type RenameFeedback,
} from './worldName.ts';

const inputClass =
  'w-full h-7 px-2 rounded-md bg-ao-surface border outline-none text-ao-body text-ao-primary placeholder:text-ao-muted transition-colors';

/**
 * 设置 → 小世界 → 办公室：给小世界起名字。名字显示在顶栏和空对话的欢迎语里；
 * 窗口标题、产品名和「关于」不变（裁定 28）。
 */
export const WorldSettingsTab: React.FC = () => {
  const status = useWorldStore((s) => s.status);
  const world = useWorldStore((s) => s.world);
  const error = useWorldStore((s) => s.error);
  const syncing = useWorldStore((s) => s.syncing);
  const load = useWorldStore((s) => s.load);
  const quarantined = useWorldStore((s) => s.quarantined);

  if (status === 'unavailable') {
    return <p className="text-ao-body text-ao-muted">当前本地服务没有小世界功能，这一页暂时用不了。</p>;
  }
  if (!world && (status === 'error' || (error && !syncing))) {
    const copy = error ? describeWorldFailure('loadWorld', error) : null;
    return (
      <div role="alert" data-testid="world-settings-error" className="rounded-lg border border-ao-hairline p-3 space-y-2">
        <p className="flex items-center gap-1.5 text-ao-body font-medium text-ao-primary">
          <AlertCircle className="w-3.5 h-3.5 text-red-600 dark:text-red-400 shrink-0" aria-hidden="true" />
          {copy?.headline ?? '加载小世界失败'}
        </p>
        {copy?.hint && <p className="text-ao-body text-ao-secondary">{copy.hint}</p>}
        <button type="button" onClick={() => void load()} className="h-7 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer">
          重新加载
        </button>
      </div>
    );
  }
  if (!world) {
    return (
      <p role="status" data-testid="world-settings-loading" className="flex items-center gap-2 text-ao-body text-ao-muted">
        <RefreshCw className="w-3.5 h-3.5 animate-spin motion-reduce:animate-none" aria-hidden="true" />
        正在载入小世界…
      </p>
    );
  }
  return (
    <>
      <WorldNameForm current={world.displayName} />
      {quarantined > 0 && (
        <p className="mt-4 max-w-[460px] text-ao-body text-ao-secondary" data-testid="world-settings-quarantined">{quarantinedText(quarantined)}</p>
      )}
      <SoundSettingsSection />
    </>
  );
};

const WorldNameForm: React.FC<{ current: string }> = ({ current }) => {
  const renameWorld = useWorldStore((s) => s.renameWorld);
  // Draft and base rules live in worldName.ts: the draft follows the store only while untouched
  // and not saving, so the optimistic write, its rollback and a conflict reload never eat it.
  const [form, setForm] = useState<NameForm>(() => initialNameForm(current));
  const [feedback, setFeedback] = useState<RenameFeedback | null>(null);
  const [showProblem, setShowProblem] = useState(false);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const inputId = useId();
  const hintId = useId();
  const { draft, saving } = form;

  // When the store's name changes, let the draft follow it (followStore decides). Done while
  // rendering, React's pattern for state that tracks a prop, instead of an effect.
  const [seenCurrent, setSeenCurrent] = useState(current);
  if (seenCurrent !== current) {
    setSeenCurrent(current);
    setForm((f) => followStore(f, current));
  }

  const state = nameDraft(draft, current);
  const problem = state.problem;
  const invalid = problem !== null && (showProblem || draft.length > 0);
  const elsewhere = changedElsewhere(form, current);

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!canSave(state, saving)) return;
    if (problem) {
      // Refused here, as the kernel would: nothing is sent.
      setShowProblem(true);
      setFeedback(null);
      inputRef.current?.focus();
      return;
    }
    setFeedback(null);
    const result = await saveName(draft, setForm, renameWorld, () => useWorldStore.getState().world?.displayName ?? null);
    setFeedback(result);
  };

  const startFromLatest = () => {
    setForm(reloadLatest(current));
    setFeedback(null);
    setShowProblem(false);
    inputRef.current?.focus();
  };

  const preview = state.clean ?? current;

  return (
    <form onSubmit={(e) => void submit(e)} noValidate className="max-w-[460px] space-y-4" data-testid="world-settings-form">
      <div>
        <label htmlFor={inputId} className="block text-ao-body text-ao-secondary mb-1">
          办公室名字
        </label>
        <div className="flex items-center gap-2">
          <input
            ref={inputRef}
            id={inputId}
            type="text"
            data-testid="world-name-input"
            autoComplete="off"
            spellCheck={false}
            value={draft}
            aria-describedby={hintId}
            aria-invalid={invalid ? 'true' : undefined}
            onChange={(e) => {
              const value = e.target.value;
              setForm((f) => typed(f, value));
              setFeedback(null);
              setShowProblem(false);
            }}
            className={`${inputClass} ${invalid ? 'border-red-500/60' : 'border-ao-hairline focus:border-ao-strong'}`}
          />
          <button
            type="submit"
            data-testid="world-name-save"
            disabled={!canSave(state, saving)}
            aria-busy={saving ? 'true' : undefined}
            className="h-7 px-3 rounded-md text-ao-body font-medium shrink-0 ao-btn-primary cursor-pointer disabled:cursor-not-allowed"
          >
            {saving ? '正在保存…' : '保存'}
          </button>
        </div>
        <p
          id={hintId}
          data-testid="world-name-hint"
          className={`mt-1 flex justify-between gap-3 text-ao-caption ${invalid ? 'text-red-600 dark:text-red-400' : 'text-ao-muted'}`}
        >
          <span>{invalid ? problem : `1 到 ${WORLD_NAME_MAX} 个字，首尾空格不算，不能换行`}</span>
          <span className="shrink-0" aria-hidden="true">
            {state.length}/{WORLD_NAME_MAX}
          </span>
        </p>
        {/* Read out once when a save is refused here; the visible hint above says the same. */}
        <span role="alert" className="sr-only">{showProblem && problem ? `没有保存：${problem}` : ''}</span>
      </div>

      {feedback?.kind === 'conflict' ? (
        <div role="alert" data-testid="world-name-conflict" className="rounded-lg border border-amber-500/60 bg-amber-500/10 p-3 space-y-1">
          <p className="text-ao-body font-medium text-amber-700 dark:text-amber-300">{feedback.headline}</p>
          <p className="text-ao-body text-ao-secondary">{feedback.hint}</p>
          <button type="button" data-testid="world-name-reload" onClick={startFromLatest} className="h-7 px-2 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer">
            用最新的重新编辑
          </button>
        </div>
      ) : elsewhere ? (
        <div role="status" data-testid="world-name-elsewhere" className="rounded-lg border border-ao-hairline p-3 space-y-1">
          <p className="text-ao-body text-ao-secondary">办公室名字刚在别处改成了「{current}」。你填的名字还在；也可以先看看最新的。</p>
          <button type="button" data-testid="world-name-reload" onClick={startFromLatest} className="h-7 px-2 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer">
            用最新的重新编辑
          </button>
        </div>
      ) : null}
      {feedback?.kind === 'error' && (
        <div role="alert" data-testid="world-name-error" className="rounded-lg border border-ao-hairline p-3 space-y-1">
          <p className="flex items-center gap-1.5 text-ao-body font-medium text-ao-primary">
            <AlertCircle className="w-3.5 h-3.5 text-red-600 dark:text-red-400 shrink-0" aria-hidden="true" />
            {feedback.headline}
          </p>
          <p className="text-ao-body text-ao-secondary">{feedback.hint}</p>
        </div>
      )}
      <span role="status" aria-live="polite" data-testid="world-name-status" className="sr-only">
        {saving ? '正在保存办公室名字' : feedback?.kind === 'saved' ? feedback.text : ''}
      </span>
      {feedback?.kind === 'saved' && (
        <p aria-hidden="true" className="text-ao-body text-ao-secondary">{feedback.text}。</p>
      )}

      <div>
        <div className="text-ao-body text-ao-secondary mb-1">顶栏里会显示成</div>
        <div
          data-testid="world-name-preview"
          className="h-10 px-3 rounded-lg bg-ao-rail border border-ao-hairline flex items-center gap-2 select-none"
        >
          <img src="/agentflagship-icon.png" alt="" className="w-5 h-5 rounded-md object-cover shrink-0" />
          <span className="min-w-0 max-w-[14rem] truncate text-ao-body font-medium text-ao-secondary">{preview}</span>
        </div>
        <p className="mt-1 text-ao-caption text-ao-muted">
          新对话的欢迎语也会用这个名字。窗口标题和产品名仍是 {WORLD_NAME_FALLBACK}。
        </p>
      </div>
    </form>
  );
};
