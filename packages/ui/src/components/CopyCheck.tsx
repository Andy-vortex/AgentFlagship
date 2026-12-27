// The one question before an internal copy is deleted, for a project the user removes (LocalFolderDialog) and for a copy no
// project uses any more (LeftoverCopies): what the kernel found in it, and a yes to exactly that.
//
// The yes is never where the user pressed last, and a click there does nothing until the pointer has been somewhere else:
// whoever clicks twice at one place, however slowly, has not read what came up between the two. The focus is on the no.
import { useEffect, useRef, useState, type MouseEvent, type ReactNode } from 'react';
import { CircleCheck, TriangleAlert } from 'lucide-react';
import type { LocalCopyCheck, LocalCopyFinding } from '@agent-office/shared';
import { KernelError, explainAny } from '../api/errors.ts';
import { countText, sizeText } from '../localFolder/model.ts';
import { FormFailure } from './FormFailure.tsx';

const PLAIN = 'h-8 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed';
const TEXT = 'text-ao-body leading-relaxed text-ao-secondary break-words';

export const WAY_OUT =
  '想拿回里面的内容：先把整个副本文件夹复制到别处，再用本软件打开复制出来的 mirror 文件夹。它是一个 Git 仓库，没写回的成果一般在它的分支上；仓库坏了的话，里面的文件也可以直接拷出来。'
  + '复制出来的 mirror 还带着本软件的内部设置：提交时的署名是 AgentOffice，Git 钩子也指向本软件的文件夹。要长期自己用它，先在里面运行 git config --unset core.hooksPath、git config --unset user.name 和 git config --unset user.email。';
export const NOT_MOVED = '鼠标还停在刚才点过的地方，为防误点，什么都没有删。看过上面的内容，确定要删，就把鼠标移开再点一次。';
export const NOTHING_FOUND = '没有查到只在这一份里才有的东西。';

type Point = { x: number; y: number };
/** As far as a hand moves that does not mean to. */
const STILL = 24;
const far = (a: Point, b: Point) => Math.hypot(a.x - b.x, a.y - b.y) > STILL;

let lastPress: Point | null = null;
let followed: Window | null = null;
/** Where the mouse or a finger went down last, anywhere on the page. */
export function followPresses(): void {
  if (typeof window === 'undefined' || window === followed) return;
  followed = window;
  window.addEventListener('pointerdown', e => { lastPress = { x: e.clientX, y: e.clientY }; }, true);
}
followPresses();

/** Whether a click is meant for what is shown since `showing` changed: a key, or the pointer has been away from the last press before that. */
function useMeant(showing: string) {
  const from = useRef<Point | null>(null);
  const moved = useRef(false);
  useEffect(() => {
    from.current = lastPress;
    moved.current = false;
    const onMove = (e: PointerEvent) => { if (from.current && far(from.current, { x: e.clientX, y: e.clientY })) moved.current = true; };
    window.addEventListener('pointermove', onMove, true);
    return () => window.removeEventListener('pointermove', onMove, true);
  }, [showing]);
  return (e: MouseEvent) => !e.detail || moved.current || !from.current || far(from.current, { x: e.clientX, y: e.clientY });
}

export const Findings = ({ found }: { found: LocalCopyFinding[] }) => (
  <ul className="space-y-1.5" data-testid="copy-findings">
    {found.map(one => (
      <li key={one.kind + one.text} className={TEXT + ' flex items-start gap-1.5'}>
        <TriangleAlert className="mt-1 w-3.5 h-3.5 shrink-0" aria-hidden="true" />
        <div className="min-w-0 flex-1">
          {one.text}
          {one.detail && <Detail text={one.detail} />}
        </div>
      </li>
    ))}
  </ul>
);

const Detail = ({ text }: { text: string }) => (
  <details>
    <summary className="w-fit cursor-pointer text-ao-caption text-ao-muted">详情</summary>
    <pre className="mt-1 max-h-40 overflow-auto whitespace-pre-wrap break-all font-mono text-ao-caption text-ao-secondary select-text">{text}</pre>
  </details>
);

/** Why nothing was deleted, when it is not the list above. The kernel's sentence is about this very copy. */
export function CopyFailure({ error, testId }: { error: unknown; testId: string }) {
  const known = explainAny(error);
  const own = error instanceof KernelError && error.status === 409 && error.serverMessage;
  return (
    <div className="space-y-1">
      <FormFailure testId={testId} headline={own || known.reason} hint={known.hint} detail={own ? null : known} />
      {own && (error as KernelError).details && <Detail text={(error as KernelError).details!} />}
    </div>
  );
}

/** What is in the copy, as the kernel just found it. */
export const CheckBody = ({ check }: { check: LocalCopyCheck }) => (
  <div className="space-y-2" data-testid="copy-check">
    {check.changed && (
      <p role="alert" data-testid="copy-changed" className="flex items-start gap-1.5 text-ao-body font-medium text-ao-primary">
        <TriangleAlert className="mt-0.5 w-4 h-4 shrink-0" aria-hidden="true" />这一份和你刚才看到的不一样了，所以没有删。请按现在的内容重新看一遍。
      </p>
    )}
    {check.found.length > 0 && <>
      <p className="text-ao-body font-medium text-ao-primary">里面查到 {check.found.length} 类别处可能没有的东西，删掉就找不回来了：</p>
      <Findings found={check.found} />
    </>}
    {check.about.map(line => (
      <p key={line} className={TEXT + ' flex items-start gap-1.5'}>
        {line === NOTHING_FOUND ? <CircleCheck className="mt-1 w-3.5 h-3.5 shrink-0" aria-hidden="true" /> : null}
        <span className="min-w-0">{line}</span>
      </p>
    ))}
    <p className="text-ao-body text-ao-muted break-all select-text">
      {check.path} · {countText(check.files)} 个文件 · {check.bytes === null ? '大小没能算出来' : `一共 ${sizeText(check.bytes)}`}
    </p>
  </div>
);

/** Something may be lost with it: the button says so. */
export const isHeavy = (check: LocalCopyCheck) => check.found.length > 0 || check.folder?.state !== 'there';

/**
 * The two answers. The no has the focus as soon as there is something to answer, and comes first for the Tab key. Neither
 * is a primary button, and the yes stands at the other end than the no.
 */
export function CopyAnswers({ check, busy, no, yes, noId, yesId, onNo, onYes, more }: {
  check: LocalCopyCheck | null; busy: boolean; no: string; yes: string; noId: string; yesId: string; onNo: () => void; onYes: (digest: string) => void; more?: ReactNode;
}) {
  const refuse = useRef<HTMLButtonElement>(null);
  const showing = check?.digest ?? '';
  const meant = useMeant(showing);
  /** What was on show when a click was not meant for it. */
  const [still, setStill] = useState('');
  useEffect(() => {
    if (!showing || busy) return;
    const active = document.activeElement;
    const box = refuse.current?.closest('[data-focus-place], [role="dialog"], dialog');
    // Whoever is at something else by now stays there.
    if (!active || active === document.body || box?.contains(active)) refuse.current?.focus({ preventScroll: true });
  }, [showing, busy]);
  return (
    <div className="w-full space-y-2">
      {still !== '' && still === showing && <p role="alert" data-testid="copy-not-moved" className={TEXT}>{NOT_MOVED}</p>}
      <div className="flex flex-wrap items-center gap-2">
        <button ref={refuse} type="button" data-testid={noId} className={PLAIN + ' order-last ml-auto'} disabled={busy} onClick={onNo}>{no}</button>
        {check && (
          <button type="button" data-testid={yesId} className={PLAIN} disabled={busy}
            onClick={e => { if (meant(e)) onYes(check.digest); else setStill(showing); }}>
            {busy ? '正在再查一遍并删除…' : yes}
          </button>
        )}
        {more}
      </div>
    </div>
  );
}
