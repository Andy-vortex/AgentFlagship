// What the user writes to a member at work, in the two places of the process pane (block HK1). The words stay in the field
// until the kernel has taken them: refused, they are still there, with the reason next to them. While the answer is out
// the field can be read, not written; after a while the user may stop waiting, and in the end the field gives up by itself.
// The rules, and what is kept: injectionDrafts.ts.
import React, { useEffect, useRef } from 'react';
import { CheckCircle2 } from 'lucide-react';
import { FormFailure } from './FormFailure';
import {
  dismissNote, draftAt, memberRun, noteWords, sendInjection, showInjection, stopWaiting, useInjectionDrafts, writeInjection, type Note,
} from './injectionDrafts.ts';
import { useOfficeStore } from '../store/useOfficeStore.ts';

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

const SMALL = 'h-6 px-2 rounded-md text-ao-caption text-ao-primary ao-btn cursor-pointer';

export const ThreadInjection: React.FC<Props> = ({ threadId, place, placeholder, className, inputClassName, buttonClassName, focusOnOpen, onSent }) => {
  const key = `${place}:${threadId}`;
  const { text, sending, slow, note, earlier, taken, said } = useInjectionDrafts((s) => draftAt(s, key));
  // What is said goes by the run that is at work (noteWords).
  useOfficeStore((s) => memberRun(s.threads, threadId));
  const input = useRef<HTMLInputElement>(null);
  const testId = place === 'quick' ? 'terminal-quick-inject' : 'thread-intervene';
  const sent = useRef(onSent);
  useEffect(() => { sent.current = onSent; });
  const notes = useRef<HTMLDivElement>(null);
  useEffect(() => showInjection(key, {
    sent: () => sent.current?.(),
    // An answer or the end of the wait takes the buttons above the field away: whoever is on one goes on in the field.
    before: () => { if (notes.current?.contains(document.activeElement)) input.current?.focus(); },
  }), [key]);
  const waiting = !!sending && slow;

  /** For the buttons that go away when they are pressed: the focus goes to the field. */
  const thenField = (run: () => void) => () => { input.current?.focus(); run(); };

  const notice = (which: 'note' | 'earlier', of: Note) => {
    const seen = <button type="button" data-testid={`${testId}-${which}-dismiss`} onClick={thenField(() => dismissNote(key, which))} className={SMALL}>知道了</button>;
    const { tone, headline, hint, offer } = noteWords(of, taken);
    // The field was cleared when the line arrived; by now it may be at an earlier run only.
    const mine = (text.trim() || of.text) === of.text && !sending;
    const go = () => { if (!text.trim()) writeInjection(key, of.text); void sendInjection(key, threadId, offer!); };
    const send = mine && offer && (
      <button type="button" data-testid={`${testId}-${offer.how}`} onClick={thenField(go)} className={SMALL}>
        {offer.how === 'again' ? '再发一次' : '作为新的一句发送'}
      </button>
    );
    if (tone === 'arrived') return (
      <div key={which} data-testid={`${testId}-arrived`} className="px-3 py-2 rounded-md border border-ao-hairline flex items-start gap-2 text-left">
        <CheckCircle2 className="mt-0.5 w-3.5 h-3.5 shrink-0 text-ao-secondary" aria-hidden="true" />
        <div className="min-w-0 flex-1 space-y-1">
          <p className="text-ao-body text-ao-primary break-words">{headline}</p>
          {send}
        </div>
        {seen}
      </div>
    );
    const detail = of.past[of.past.length - 1].error;
    return tone === 'unknown' ? (
      <FormFailure key={`${which}${said}`} kind="changed" testId={`${testId}-unsure`} headline={headline} hint={hint} detail={detail}>
        <div className="flex flex-wrap gap-2">{send}{seen}</div>
      </FormFailure>
    ) : (
      <FormFailure key={`${which}${said}`} testId={`${testId}-${of.late ? 'late' : 'error'}`} headline={headline} hint={`${hint}${text.trim() === of.text ? '写的内容还在。' : ''}`} detail={detail}>
        {send}
      </FormFailure>
    );
  };

  const arrived = [note, earlier].flatMap((n) => (n ? [noteWords(n, taken)] : [])).find((w) => w.tone === 'arrived');
  return (
    <form data-testid={`${testId}-form`} aria-busy={!!sending} onSubmit={(e) => { e.preventDefault(); void sendInjection(key, threadId); }} className={className}>
      <div ref={notes} className="contents">
      {earlier && notice('earlier', earlier)}
      {note && notice('note', note)}
      <div className={waiting ? 'flex items-center gap-2' : 'sr-only'}>
        <p role="status" data-testid={`${testId}-status`} className="min-w-0 flex-1 text-ao-caption text-ao-secondary">
          {waiting ? '已经发出，还在等本地服务回音…' : sending ? '正在发送…' : arrived ? arrived.headline : ''}
        </p>
        {waiting && <button type="button" data-testid={`${testId}-stop`} onClick={thenField(() => stopWaiting(key))} className={`${SMALL} shrink-0`}>取消等待</button>}
      </div>
      </div>
      <div className="flex items-center gap-2">
        <input
          ref={input}
          type="text"
          data-testid={`${testId}-input`}
          value={text}
          readOnly={!!sending}
          onChange={(e) => writeInjection(key, e.target.value)}
          placeholder={placeholder}
          className={`flex-1 min-w-0 px-2 rounded-md bg-ao-canvas border outline-none text-ao-primary ${inputClassName}`}
          autoFocus={focusOnOpen}
        />
        {/* Not disabled while it sends: that would take the focus from under who pressed it. */}
        <button type="submit" data-testid={`${testId}-submit`} disabled={!text.trim()} aria-disabled={!!sending || undefined} className={`rounded-md border text-ao-caption font-medium disabled:opacity-40 cursor-pointer shrink-0 ${buttonClassName}`}>
          {sending ? '发送中…' : '注入'}
        </button>
      </div>
    </form>
  );
};
