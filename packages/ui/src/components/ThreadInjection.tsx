// What the user writes to a member at work, in the two places of the process pane (block HK1). The words stay in the field
// until the kernel has taken them: refused, they are still there, with the reason next to them. While the answer is out
// the field can be read, not written, and nothing is sent a second time; so what is cleared is exactly what was sent. Kept
// per member and place, outside the components: another member, a closed form or a closed pane loses nothing.
import React, { useRef } from 'react';
import { create } from 'zustand';
import type { UiError } from '../api/errors.ts';
import { useOfficeStore } from '../store/useOfficeStore.ts';
import { FormFailure } from './FormFailure';

interface Draft { text: string; sending: boolean; failure: UiError | null }
const EMPTY: Draft = { text: '', sending: false, failure: null };
const useDrafts = create<Record<string, Draft>>(() => ({}));

interface Props {
  threadId: string;
  place: 'quick' | 'intervene';
  placeholder: string;
  className: string;
  inputClassName: string;
  buttonClassName: string;
  focusOnOpen?: boolean;
  onSent?: () => void;
}

export const ThreadInjection: React.FC<Props> = ({ threadId, place, placeholder, className, inputClassName, buttonClassName, focusOnOpen, onSent }) => {
  const key = `${place}:${threadId}`;
  const { text, sending, failure } = useDrafts((s) => s[key] ?? EMPTY);
  const change = (to: Partial<Draft>) => useDrafts.setState((s) => ({ [key]: { ...(s[key] ?? EMPTY), ...to } }));
  const form = useRef<HTMLFormElement>(null);
  const testId = place === 'quick' ? 'terminal-quick-inject' : 'thread-intervene';

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    const now = useDrafts.getState()[key] ?? EMPTY;
    const input = now.text.trim();
    if (!input || now.sending) return;
    change({ sending: true, failure: null });
    const taken = await useOfficeStore.getState().interveneThread(threadId, { action: 'input', input }, (why) => {
      change({ failure: why });
      // Nobody sees it here any more: the bar under the top bar says it.
      return !!form.current;
    });
    change(taken ? EMPTY : { sending: false });
    if (taken && form.current) onSent?.();
  };

  return (
    <form ref={form} data-testid={`${testId}-form`} aria-busy={sending} onSubmit={submit} className={className}>
      {failure && <FormFailure testId={`${testId}-error`} headline={failure.headline} hint={`${failure.hint}写的内容还在。`} />}
      <div className="flex items-center gap-2">
        <input
          type="text"
          data-testid={`${testId}-input`}
          value={text}
          readOnly={sending}
          onChange={(e) => change({ text: e.target.value })}
          placeholder={placeholder}
          className={`flex-1 min-w-0 px-2 rounded-md bg-ao-canvas border outline-none text-ao-primary ${inputClassName}`}
          autoFocus={focusOnOpen}
        />
        {/* Not disabled while it sends: that would take the focus from under who pressed it. */}
        <button type="submit" data-testid={`${testId}-submit`} disabled={!text.trim()} aria-disabled={sending || undefined} className={`rounded-md border text-ao-caption font-medium disabled:opacity-40 cursor-pointer shrink-0 ${buttonClassName}`}>
          {sending ? '发送中…' : '注入'}
        </button>
      </div>
    </form>
  );
};
