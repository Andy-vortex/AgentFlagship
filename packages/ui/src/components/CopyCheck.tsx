// The one question before an internal copy is deleted, for a project the user removes (LocalFolderDialog) and for a copy no
// project uses any more (LeftoverCopies): what the kernel found in it, and a yes to exactly that.
//
// The yes counts only for who had the time to see it and went there: nothing does in the first half second, and a click
// only once the pointer has moved since the question came up, away from where it was then and where it pressed last.
// Whoever was on the way to another button, or clicks twice at one place, however slowly, has not read what came up in
// between. The focus is on the no.
import { useEffect, useRef, useState, type MouseEvent, type ReactNode } from 'react';
import { CircleCheck, Loader2, TriangleAlert } from 'lucide-react';
import type { LocalCopyCheck, LocalCopyFinding } from '@agent-office/shared';
import { KernelError, explainAny } from '../api/errors.ts';
import { countText, sizeText } from '../localFolder/model.ts';
import { useCopyProgress, type CopyStep } from '../localFolder/progress.ts';
import { FormFailure } from './FormFailure.tsx';

const PLAIN = 'h-8 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed';
const TEXT = 'text-ao-body leading-relaxed text-ao-secondary break-words';

export const WAY_OUT =
  '想拿回里面的内容：先把整个副本文件夹复制到别处，再用本软件打开复制出来的 mirror 文件夹。它是一个 Git 仓库，没写回的成果一般在它的分支上；仓库坏了的话，里面的文件也可以直接拷出来。'
  + '复制出来的 mirror 还带着本软件的内部设置：提交时的署名是 AgentOffice，Git 钩子也指向本软件的文件夹。要长期自己用它，先在里面运行 git config --unset core.hooksPath、git config --unset user.name 和 git config --unset user.email。';
export const NOT_MOVED = '这一下不算数，什么都没有删：问题刚出来，或者鼠标还停在原来的地方。看过上面的内容，确定要删，就把鼠标移开再点一次。';
export const NOTHING_FOUND = '没有查到只在这一份里才有的东西。';

type Point = { x: number; y: number };
/** As far as a hand moves that does not mean to. */
const STILL = 24;
/** Nobody has read anything by then. */
const UNREAD_MS = 500;
const far = (a: Point, b: Point) => Math.hypot(a.x - b.x, a.y - b.y) > STILL;

let lastPress: Point | null = null;
let lastPlace: Point | null = null;
let followed: Window | null = null;
/** Where the mouse or a finger went down last, and where the pointer was last, anywhere on the page. */
export function followPresses(): void {
  if (typeof window === 'undefined' || window === followed) return;
  followed = window;
  window.addEventListener('pointerdown', e => { lastPress = lastPlace = { x: e.clientX, y: e.clientY }; }, true);
  window.addEventListener('pointermove', e => { lastPlace = { x: e.clientX, y: e.clientY }; }, true);
}
followPresses();

/** Whether a click or a key is meant for what is shown since `showing` changed. */
function useMeant(showing: string) {
  const since = useRef({ at: 0, press: null as Point | null, place: null as Point | null, moved: false });
  useEffect(() => {
    since.current = { at: performance.now(), press: lastPress, place: lastPlace, moved: false };
    const onMove = (e: PointerEvent) => {
      const { press, place } = since.current;
      const now = { x: e.clientX, y: e.clientY };
      if ((!press || far(press, now)) && (!place || far(place, now))) since.current.moved = true;
    };
    window.addEventListener('pointermove', onMove, true);
    return () => window.removeEventListener('pointermove', onMove, true);
  }, [showing]);
  return (e: MouseEvent) => {
    const { at, press, moved } = since.current;
    if (performance.now() - at < UNREAD_MS) return false;
    // A finger is nowhere between two touches: then it has to be another place than the last one.
    const finger = (e.nativeEvent as PointerEvent).pointerType === 'touch';
    return !e.detail || moved || (finger && (!press || far(press, { x: e.clientX, y: e.clientY })));
  };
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

/** What the kernel does with the copy `id` right now, for whoever waits for it. */
export const useCopyStep = (id: string | undefined): CopyStep | undefined => useCopyProgress(s => (id ? s.steps[id] : undefined));

export const LOOKING_TEXT = '正在查里面有什么，还没有删任何东西。';
export const LAST_LOOK_TEXT = '删之前再看最后一遍，还没有删任何东西。';
export const DELETING_TEXT = '正在删除，现在不能中断。';
export function CopyProgress({ step }: { step: CopyStep | undefined }) {
  const deleting = step?.step === 'deleting';
  const total = step?.total == null ? '' : `，一共 ${countText(step.total)} 个`;
  return (
    <div data-testid="copy-progress" data-step={step?.step ?? 'looking'} className={TEXT + ' flex items-start gap-2'}>
      <Loader2 className="mt-1 w-4 h-4 shrink-0 animate-spin" aria-hidden="true" />
      <div className="min-w-0">
        <p role="status">{deleting ? DELETING_TEXT : step?.total ? LAST_LOOK_TEXT : LOOKING_TEXT}</p>
        {step && step.files > 0 && <p data-testid="copy-progress-files">{deleting ? '已经删掉' : '已经看了'} {countText(step.files)} 个文件{total}。</p>}
      </div>
    </div>
  );
}

/**
 * The two answers. The no has the focus as soon as there is something to answer, and comes first for the Tab key. Neither
 * is a primary button, and the yes stands at the other end than the no. While something is under way there is no yes, and
 * the no stops it, as long as it can be stopped.
 */
export function CopyAnswers({ check, busy, step, no, yes, noId, yesId, onNo, onYes, onStop, more }: {
  check: LocalCopyCheck | null; busy: boolean; step: CopyStep | undefined; no: string; yes: string; noId: string; yesId: string;
  onNo: () => void; onYes: (digest: string) => void; onStop: () => void; more?: ReactNode;
}) {
  const refuse = useRef<HTMLButtonElement>(null);
  const showing = busy ? '' : check?.digest ?? '';
  const meant = useMeant(showing);
  /** What was on show when a click was not meant for it. */
  const [still, setStill] = useState('');
  const [stopping, setStopping] = useState(false);
  if (!busy && stopping) setStopping(false);
  const deleting = busy && step?.step === 'deleting';
  // The stop may have come before the kernel began to look: said again as long as it goes on looking.
  const again = useRef(onStop);
  useEffect(() => { again.current = onStop; });
  useEffect(() => { if (stopping && !deleting) again.current(); }, [stopping, deleting, step]);
  useEffect(() => {
    if (!showing) return;
    const active = document.activeElement;
    const box = refuse.current?.closest('[data-focus-place], [role="dialog"], dialog');
    // Whoever is at something else by now stays there.
    if (!active || active === document.body || box?.contains(active)) refuse.current?.focus({ preventScroll: true });
  }, [showing]);
  return (
    <div className="w-full space-y-2">
      {still !== '' && still === showing && <p role="alert" data-testid="copy-not-moved" className={TEXT}>{NOT_MOVED}</p>}
      <div className="flex flex-wrap items-center gap-2">
        <button ref={refuse} type="button" data-autofocus="" data-testid={noId} className={PLAIN + ' order-last ml-auto'} disabled={busy && (stopping || deleting)}
          onClick={busy ? () => setStopping(true) : onNo}>{!busy ? no : deleting ? '不能中断' : stopping ? '正在取消…' : '取消'}</button>
        {check && !busy && (
          <button type="button" data-testid={yesId} className={PLAIN} onClick={e => { if (meant(e)) onYes(check.digest); else setStill(showing); }}>{yes}</button>
        )}
        {more}
      </div>
    </div>
  );
}
