import { useCallback, useEffect, useRef, useState } from 'react';
import { CircleHelp, Clock, Trash2, TriangleAlert } from 'lucide-react';
import type { LocalLeftover, LocalLeftovers } from '@agent-office/shared';
import { apiClient } from '../api/client.ts';
import { KernelError, explainAny } from '../api/errors.ts';
import type { LeftoversApi } from '../localFolder/api.ts';
import { sizeText } from '../localFolder/model.ts';
import { focusOrPlace } from './disabledFocus.ts';
import { FormFailure } from './FormFailure.tsx';
import { oneClickPerBurst } from './oneClick.ts';
import { usePressGate } from './world/usePressGate.ts';

const PLAIN = 'h-8 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed';
const TEXT = 'text-ao-body leading-relaxed text-ao-secondary break-words';

export const LEFTOVER_TITLE = '没有项目在用的内部副本';
export const LEFTOVER_INTRO =
  '用本地文件夹做项目时，软件会另存一份内部副本给成员改。软件自己的记录丢过，或者换回过旧的，就会剩下没有项目在用的副本。'
  + '满 30 天，又查清里面没有没写回的成果，软件才会自己删掉它；里面还有东西，或者查不清，就一直留着，等你决定。这里说的都不是你自己的文件夹。';
export const LEFTOVER_WAY_OUT =
  '想拿回里面的内容：先把整个副本文件夹复制到别处，再用本软件打开复制出来的 mirror 文件夹。它是一个 Git 仓库，没写回的成果一般在它的分支上；仓库坏了的话，里面的文件也可以直接拷出来。';
const QUESTION = '这份副本会整个删掉，找不回来。你自己的文件夹不受影响。软件会先查一遍里面还有没有东西，有就先告诉你，不会直接删。';
const HALF_QUESTION = '这份副本已经删掉了一部分，现在接着把剩下的删完，找不回来。你自己的文件夹不受影响。';
const STATES = {
  waits: { label: '还在等', Icon: Clock },
  kept: { label: '留着没删', Icon: CircleHelp },
  half: { label: '没删干净，下次启动接着删', Icon: TriangleAlert },
} as const;

const size = (bytes: number | null) => (bytes === null ? '大小还没算过' : sizeText(bytes));
const time = (at: number) => new Date(at).toLocaleString('zh-CN');

/** What the kernel says is about this very copy; the words for its codes elsewhere are about a project. */
function failed(error: unknown) {
  const detail = explainAny(error);
  if (error instanceof KernelError && error.status === 409 && error.serverMessage) return { headline: error.serverMessage, detail, asks: error.code === 'LOCAL_PROJECT_UNMERGED' };
  return { headline: detail.reason, hint: detail.hint, detail, asks: false };
}

function Copy({ copy, api, onChanged }: { copy: LocalLeftover; api: LeftoversApi; onChanged: () => Promise<void> }) {
  const [asking, setAsking] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const [copied, setCopied] = useState(false);
  const question = useRef<HTMLDivElement>(null);
  // The button that was pressed is gone. Never on to the one that deletes.
  useEffect(() => { if (asking) focusOrPlace(question.current); }, [asking]);
  const { label, Icon } = STATES[copy.state];
  const failure = error ? failed(error) : null;
  const giveUp = !!failure?.asks;
  const remove = async () => {
    setBusy(true);
    setError(null);
    try {
      await api.remove(copy.name, giveUp);
    } catch (e) {
      setError(e);
    }
    await onChanged();
    setBusy(false);
  };
  return (
    <li className="py-3 space-y-1.5" data-testid="leftover-copy" data-state={copy.state}>
      <p className="flex items-center gap-1.5 text-ao-body font-medium text-ao-primary">
        <Icon className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />{label} · {size(copy.bytes)}
      </p>
      <p className="text-ao-body text-ao-muted break-all select-text">{copy.path}</p>
      <p className={TEXT}>{copy.why}</p>
      {asking ? (
        <div ref={question} data-focus-place role="group" aria-label="删除这份副本" className="rounded-lg bg-ao-subtle p-3 space-y-2">
          {!giveUp && <p className={TEXT}>{copy.state === 'half' ? HALF_QUESTION : QUESTION}</p>}
          {failure && <FormFailure testId="leftover-error" headline={failure.headline} hint={failure.hint} kind={giveUp ? 'changed' : 'failed'} detail={failure.detail} />}
          <div className="flex flex-wrap justify-end gap-2">
            <button type="button" data-testid="leftover-keep" className={PLAIN} disabled={busy} onClick={() => { setAsking(false); setError(null); }}>不删</button>
            <button key={giveUp ? 'give-up' : 'remove'} type="button" data-testid="leftover-remove-yes" className={PLAIN} disabled={busy} onClick={() => void remove()}>
              {busy ? '正在检查和删除…' : giveUp ? '里面的东西不要了，删除' : copy.state === 'half' ? '接着删完' : '检查并删除'}
            </button>
          </div>
        </div>
      ) : (
        <div className="flex flex-wrap gap-2">
          <button type="button" data-testid="leftover-copy-path" className={PLAIN}
            onClick={() => void navigator.clipboard?.writeText(copy.path).then(() => setCopied(true), () => undefined)}>{copied ? '已复制路径' : '复制路径'}</button>
          <button type="button" data-testid="leftover-remove" className={PLAIN} onClick={() => setAsking(true)}>删除…</button>
        </div>
      )}
    </li>
  );
}

/** 设置 → 关于与更新: which internal copies are left over and why, and which were deleted. Nothing while there is nothing to tell. */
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
          <span className="min-w-0 break-words">没能查清哪些副本没有项目在用。查清之前，软件不会自己删任何一份。原因：{found.problem}</span>
        </p>
      )}
      {unread && <FormFailure headline={`没能重新读取，下面可能是旧的：${unread.reason}`} hint={unread.hint} detail={unread} />}
      {found.copies.length > 0 && <>
        <ul className="divide-y divide-ao-hairline">{found.copies.map(copy => <Copy key={copy.name} copy={copy} api={api} onChanged={load} />)}</ul>
        <p className={TEXT} data-testid="leftover-way-out">{LEFTOVER_WAY_OUT}</p>
      </>}
      {found.cleared.length > 0 && (
        <details data-testid="leftover-cleared">
          <summary className="flex w-fit cursor-pointer items-center gap-1.5 text-ao-body text-ao-primary"><Trash2 className="w-3.5 h-3.5" aria-hidden="true" />已经删掉的（{found.cleared.length}）</summary>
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
      <p className="text-ao-body text-ao-muted">{found.checkedAt ? `上次检查：${time(found.checkedAt)}。每次启动软件时检查一次。` : '还没检查过。每次启动软件时检查一次。'}</p>
    </section>
  );
}
