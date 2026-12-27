import { useCallback, useEffect, useRef, useState } from 'react';
import { CircleHelp, Loader2, Search, Trash2, TriangleAlert } from 'lucide-react';
import type { LocalCopyCheck, LocalLeftover, LocalLeftovers } from '@agent-office/shared';
import { apiClient } from '../api/client.ts';
import { explainAny } from '../api/errors.ts';
import type { LeftoversApi } from '../localFolder/api.ts';
import { checkOf, countText, sizeText } from '../localFolder/model.ts';
import { CheckBody, CopyAnswers, CopyFailure, Findings, NOTHING_FOUND, WAY_OUT, isHeavy } from './CopyCheck.tsx';
import { FormFailure } from './FormFailure.tsx';
import { oneClickPerBurst } from './oneClick.ts';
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
} as const;

const size = (bytes: number | null) => (bytes === null ? '大小还没算过' : sizeText(bytes));
const time = (at: number) => new Date(at).toLocaleString('zh-CN');

function Copy({ copy, api, onChanged }: { copy: LocalLeftover; api: LeftoversApi; onChanged: () => Promise<void> }) {
  const [check, setCheck] = useState<LocalCopyCheck | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const [copied, setCopied] = useState(false);
  const { label, Icon } = STATES[copy.state];
  /** Without `seen` nothing is deleted, but what the user agreed to before (`half`): the answer is what is in it. */
  const remove = async (seen?: string) => {
    setBusy(true);
    setError(null);
    try {
      await api.remove(copy.name, seen);
      setCheck(null);
    } catch (e) {
      const now = checkOf(e);
      setCheck(now);
      if (!now) setError(e);
    }
    await onChanged();
    setBusy(false);
  };
  return (
    <li className="py-3 space-y-1.5" data-testid="leftover-copy" data-state={copy.state} data-focus-place aria-label={copy.name}>
      <p className="flex items-center gap-1.5 text-ao-body font-medium text-ao-primary">
        <Icon className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />{label} · {size(copy.bytes)}{copy.files === null ? '' : ` · ${countText(copy.files)} 个文件`}
      </p>
      <p className="text-ao-body text-ao-muted break-all select-text">{copy.path}</p>
      {copy.since !== null && <p className={TEXT}>从 {time(copy.since)} 起没有项目在用（以软件启动时看到的为准）。</p>}
      {copy.state === 'half' && <p className={TEXT}>{HALF_TEXT}</p>}
      {copy.why && <p className={TEXT}>{copy.state === 'half' ? '停下的原因' : '没能查的原因'}：{copy.why}</p>}
      {!check && copy.state === 'checked' && <div data-testid="leftover-found" className="space-y-1.5">
        {copy.checkedAt !== null && <p className={TEXT}>{time(copy.checkedAt)} 查过，{copy.found.length ? '里面有这些别处可能没有的东西：' : NOTHING_FOUND}</p>}
        <Findings found={copy.found} />
      </div>}
      {error !== null && <CopyFailure testId="leftover-error" error={error} />}
      {check ? (
        <div role="group" aria-label="删除这份副本" className="rounded-lg bg-ao-subtle p-3 space-y-3" data-testid="leftover-question">
          <p className="text-ao-body font-medium text-ao-primary">删除这份副本？</p>
          <CheckBody check={check} />
          <CopyAnswers check={check} busy={busy} no="不删" yes={isHeavy(check) ? '里面的东西不要了，删除' : '删除'} noId="leftover-keep" yesId="leftover-remove-yes"
            onNo={() => { setCheck(null); setError(null); }} onYes={digest => void remove(digest)} />
        </div>
      ) : (
        <div className="flex flex-wrap items-center gap-2">
          <button type="button" data-testid="leftover-copy-path" className={PLAIN}
            onClick={() => void navigator.clipboard?.writeText(copy.path).then(() => setCopied(true), () => undefined)}>{copied ? '已复制路径' : '复制路径'}</button>
          <button type="button" data-testid="leftover-remove" className={PLAIN} disabled={busy} onClick={() => void remove()}>
            {copy.state === 'half' ? (busy ? '正在接着删…' : '接着删完') : busy ? '正在查里面有什么…' : '删除…'}
          </button>
          {busy && <Loader2 className="w-4 h-4 animate-spin text-ao-muted" aria-hidden="true" />}
        </div>
      )}
    </li>
  );
}

/** 设置 → 关于与更新: which internal copies are left over and what was found in them, and which were deleted. Nothing while there is nothing to tell. */
export function LeftoverCopies({ api = apiClient.leftovers }: { api?: LeftoversApi }) {
  const [found, setFound] = useState<LocalLeftovers | null>(null);
  const [error, setError] = useState<unknown>(null);
  const box = useRef<HTMLElement>(null);
  usePressGate(box);
  const load = useCallback(() => api.list().then(now => { setFound(now); setError(null); }, setError), [api]);
  useEffect(() => { void load(); }, [load]);
  const unread = error ? explainAny(error) : null;
  if (unread && !found) return <div className="mt-4"><FormFailure testId="leftover-unread" headline={`没能读到有没有剩下的内部副本：${unread.reason}`} hint={unread.hint} detail={unread} /></div>;
  if (!found || !(found.copies.length || found.cleared.length || found.problem)) return null;
  return (
    <section ref={box} aria-label={LEFTOVER_TITLE} data-testid="leftover-copies" className="mt-4 rounded-xl border border-ao-hairline p-4 space-y-2" {...oneClickPerBurst}>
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
        <ul className="divide-y divide-ao-hairline">{found.copies.map(copy => <Copy key={copy.name} copy={copy} api={api} onChanged={load} />)}</ul>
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
    </section>
  );
}
