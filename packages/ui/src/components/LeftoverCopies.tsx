import { useCallback, useEffect, useId, useRef, useState } from 'react';
import { CircleHelp, Search, Trash2, TriangleAlert } from 'lucide-react';
import type { LocalCopyCheck, LocalLeftover, LocalLeftovers } from '@agent-office/shared';
import { apiClient } from '../api/client.ts';
import { explainAny } from '../api/errors.ts';
import type { LeftoversApi } from '../localFolder/api.ts';
import { STOPPED_TEXT, checkOf, countText, sizeText, wasStopped } from '../localFolder/model.ts';
import { copyId, useCopyProgress } from '../localFolder/progress.ts';
import { CheckBody, CopyAnswers, CopyFailure, CopyProgress, Findings, NOTHING_FOUND, WAY_OUT, isHeavy, useCopyStep } from './CopyCheck.tsx';
import { Dialog } from './Dialog.tsx';
import { FormFailure } from './FormFailure.tsx';
import { usePressGate } from './world/usePressGate.ts';

const PLAIN = 'h-8 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed';
const TEXT = 'text-ao-body leading-relaxed text-ao-secondary break-words';

export const LEFTOVER_TITLE = '没有项目在用的内部副本';
export const LEFTOVER_INTRO =
  '用本地文件夹做项目时，软件会另存一份内部副本给成员改。软件自己的记录丢过，或者换回过旧的，就会剩下没有项目在用的副本。'
  + '软件不会自己删它们：放多久都留着，等你决定。你点了删除，也会先告诉你里面查到了什么，再问一次。';
export const HALF_TEXT = '这一份你已经确认过删除，删到一半停下了。下次启动软件时会接着删完，也可以现在接着删。';
export const CLEARED_NOTE = '这里只留最近 50 份的记录，更早的不再列出。';
const STATES = {
  unchecked: { label: '还没能查里面有什么', Icon: CircleHelp },
  checked: { label: '查过里面有什么', Icon: Search },
  half: { label: '没删干净，下次启动接着删', Icon: TriangleAlert },
  renamed: { label: '没删成，全部内容都还在', Icon: TriangleAlert },
} as const;

const size = (bytes: number | null) => (bytes === null ? '大小还没算过' : sizeText(bytes));
const time = (at: number) => new Date(at).toLocaleString('zh-CN');

/** The copy that is asked about or being deleted: one at a time, so that a click for another one is never an answer. */
interface Asked {
  copy: LocalLeftover;
  check: LocalCopyCheck | null;
  busy: boolean;
  error: unknown;
}

const WHY: Partial<Record<LocalLeftover['state'], string>> = { half: '停下的原因：', unchecked: '没能查的原因：' };

function Copy({ copy, said, busy, onRemove }: { copy: LocalLeftover; said: string; busy: boolean; onRemove: () => void }) {
  const [copied, setCopied] = useState(false);
  const { label, Icon } = STATES[copy.state];
  return (
    <li className="py-3 space-y-1.5" data-testid="leftover-copy" data-state={copy.state} data-focus-place aria-label={copy.name}>
      <p className="flex items-center gap-1.5 text-ao-body font-medium text-ao-primary">
        <Icon className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />{label} · {size(copy.bytes)}{copy.files === null ? '' : ` · ${countText(copy.files)} 个文件`}
      </p>
      <p className="text-ao-body text-ao-muted break-all select-text">{copy.path}</p>
      {copy.since !== null && <p className={TEXT}>从 {time(copy.since)} 起没有项目在用（以软件启动时看到的为准）。</p>}
      {copy.state === 'half' && <p className={TEXT}>{HALF_TEXT}</p>}
      {copy.why && <p className={TEXT}>{WHY[copy.state] ?? ''}{copy.why}</p>}
      {copy.state === 'checked' && <div data-testid="leftover-found" className="space-y-1.5">
        {copy.checkedAt !== null && <p className={TEXT}>{time(copy.checkedAt)} 查过，{copy.found.length ? '里面有这些别处可能没有的东西：' : NOTHING_FOUND}</p>}
        <Findings found={copy.found} />
      </div>}
      {said && <p role="status" data-testid="leftover-said" className={TEXT}>{said}</p>}
      {/* What asks for a deletion stands at the end where the box has its no. */}
      <div className="flex flex-wrap items-center gap-2">
        <button type="button" data-testid="leftover-copy-path" className={PLAIN}
          onClick={() => void navigator.clipboard?.writeText(copy.path).then(() => setCopied(true), () => undefined)}>{copied ? '已复制路径' : '复制路径'}</button>
        <button type="button" data-testid="leftover-remove" className={PLAIN + ' ml-auto'} disabled={busy} onClick={onRemove}>{copy.state === 'half' ? '接着删完' : '删除…'}</button>
      </div>
    </li>
  );
}

function Question({ asked, onAnswer, onStop, onClose }: { asked: Asked; onAnswer: (digest: string) => void; onStop: () => void; onClose: () => void }) {
  const { copy, check, busy, error } = asked;
  const step = useCopyStep(copyId(copy.name));
  return (
    <>
      <div className="min-h-0 flex-1 overflow-y-auto px-4 py-3 space-y-3">
        {!check && <p className="text-ao-body text-ao-muted break-all select-text">{copy.path}</p>}
        {busy && <CopyProgress step={step} />}
        {!busy && check && <CheckBody check={check} />}
        {!busy && error !== null && <CopyFailure testId="leftover-error" error={error} />}
      </div>
      <footer className="px-4 py-3 border-t border-ao-hairline">
        <CopyAnswers check={check} busy={busy} step={step} no={check ? '先不删' : '关闭'} yes={check && isHeavy(check) ? '里面的东西不要了，删除' : '删除'}
          noId="leftover-keep" yesId="leftover-remove-yes" onNo={onClose} onYes={onAnswer} onStop={onStop} />
      </footer>
    </>
  );
}

/** 设置 → 关于与更新: which internal copies are left over and what was found in them, and which were deleted. Nothing while there is nothing to tell. */
export function LeftoverCopies({ api = apiClient.leftovers }: { api?: LeftoversApi }) {
  const [found, setFound] = useState<LocalLeftovers | null>(null);
  const [error, setError] = useState<unknown>(null);
  const [asked, setAsked] = useState<Asked | null>(null);
  /** What came of the last one that was stopped, by its name. */
  const [said, setSaid] = useState({ name: '', text: '' });
  const box = useRef<HTMLElement>(null);
  const question = useRef<HTMLDivElement>(null);
  const titleId = useId();
  usePressGate(box);
  usePressGate(question);
  const load = useCallback(() => api.list().then(now => { setFound(now); setError(null); }, setError), [api]);
  useEffect(() => { void load(); }, [load]);
  // The second click of a double click on 「删除…」 falls beside the box, and is no answer.
  const [fresh, setFresh] = useState(false);
  const ask = (copy: LocalLeftover) => {
    setFresh(true);
    setTimeout(() => setFresh(false), 500);
    void remove(copy);
  };
  /** Without `seen` nothing is deleted, but what the user agreed to before (`half`): the answer is what is in it. */
  const remove = async (copy: LocalLeftover, seen?: string) => {
    useCopyProgress.getState().forget(copyId(copy.name));
    setSaid({ name: '', text: '' });
    setAsked({ copy, check: null, busy: true, error: null });
    let next: Asked | null = null;
    try {
      await api.remove(copy.name, seen);
    } catch (e) {
      const check = checkOf(e);
      if (wasStopped(e)) setSaid({ name: copy.name, text: STOPPED_TEXT });
      else next = { copy, check, busy: false, error: check ? null : e };
    }
    setAsked(next);
    await load();
  };
  const stop = (copy: LocalLeftover) => { void api.cancel(copyId(copy.name)).catch(() => undefined); };
  const isAsked = asked !== null;
  const unread = error ? explainAny(error) : null;
  if (unread && !found) return <div className="mt-4"><FormFailure testId="leftover-unread" headline={`没能读到有没有剩下的内部副本：${unread.reason}`} hint={unread.hint} detail={unread} /></div>;
  if (!found || !(found.copies.length || found.cleared.length || found.problem || asked)) return null;
  return (
    <section ref={box} aria-label={LEFTOVER_TITLE} data-testid="leftover-copies" className="mt-4 rounded-xl border border-ao-hairline p-4 space-y-2">
      <h3 className="text-ao-body font-semibold text-ao-primary">{LEFTOVER_TITLE}</h3>
      <p className={TEXT}>{LEFTOVER_INTRO}</p>
      {found.problem && (
        <p role="alert" data-testid="leftover-problem" className="flex items-start gap-2 text-ao-body text-amber-700 dark:text-amber-300">
          <TriangleAlert className="mt-0.5 w-4 h-4 shrink-0" aria-hidden="true" />
          <span className="min-w-0 break-words">没能查清哪些副本没有项目在用，下面的可能不全。原因：{found.problem}</span>
        </p>
      )}
      {unread && <FormFailure headline={`没能重新读取，下面可能是旧的：${unread.reason}`} hint={unread.hint} detail={unread} />}
      {found.copies.length > 0 && <>
        <ul className="divide-y divide-ao-hairline">{found.copies.map(copy => <Copy key={copy.name} copy={copy} said={said.name === copy.name ? said.text : ''} busy={isAsked} onRemove={() => ask(copy)} />)}</ul>
        <p className={TEXT} data-testid="leftover-way-out">{WAY_OUT}</p>
      </>}
      {found.cleared.length > 0 && (
        <details data-testid="leftover-cleared">
          <summary className="flex w-fit cursor-pointer items-center gap-1.5 text-ao-body text-ao-primary"><Trash2 className="w-3.5 h-3.5" aria-hidden="true" />你确认过、已经删掉的（{found.cleared.length}）</summary>
          <p className={TEXT + ' mt-1'}>{CLEARED_NOTE}</p>
          <ul className="mt-1 space-y-2">
            {found.cleared.map(one => (
              <li key={`${one.at} ${one.path}`} className={TEXT}>
                {time(one.at)} · {size(one.bytes)} · {one.why}
                <span className="block text-ao-muted break-all select-text">{one.path}</span>
              </li>
            ))}
          </ul>
        </details>
      )}
      <p className="text-ao-body text-ao-muted">{found.checkedAt ? `上次检查：${time(found.checkedAt)}。每次启动软件时看一次有没有新剩下的。` : '还没检查过。每次启动软件时看一次。'}</p>
      <Dialog open={isAsked} portal reclaimFocus closeOnBackdrop={!fresh} labelledBy={titleId} testId="leftover-question"
        onClose={() => { if (asked?.busy) stop(asked.copy); else setAsked(null); }}
        className="w-full max-w-[600px] max-h-[82vh] bg-ao-surface border border-ao-hairline rounded-xl shadow-ao-modal flex flex-col overflow-hidden">
        <div ref={question} className="contents">
          <header className="px-4 py-3 border-b border-ao-hairline"><h2 id={titleId} className="text-ao-title font-semibold text-ao-primary">删除这份副本？</h2></header>
          {asked && <Question asked={asked} onAnswer={digest => void remove(asked.copy, digest)} onStop={() => stop(asked.copy)} onClose={() => setAsked(null)} />}
        </div>
      </Dialog>
    </section>
  );
}
