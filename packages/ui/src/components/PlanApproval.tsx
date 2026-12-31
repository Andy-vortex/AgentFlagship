import React, { useCallback, useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react';
import { Check, CircleAlert, CircleHelp, FolderPen, FolderX } from 'lucide-react';
import { folderLookup } from '../store/folderLookup';
import { useOfficeStore } from '../store/useOfficeStore';
import { folderName, type FolderAnswer } from '../utils/localFolderProject';
import { focusOrPlace } from './disabledFocus';
import { GUARD_COOLING_CLASS, GuardLabel } from './GuardLabel';
import { agreesTo, useGuardCooling, whyNot } from './pressOrigin.ts';
import { useSecondPress } from './secondPress.ts';

const NO_WORKSPACE: FolderAnswer = { state: 'failed' };

/**
 * What the card `key` (`cardKey`) has to tell beside its plan: whether its workspace is a local folder project, and the
 * digest of it all. Asked when the card appears, when the connection is back, when `basis` (what else the card tells)
 * changes and, through the lookup, when a local folder project changes. A session whose workspace is not known cannot be
 * asked about.
 */
export function usePlanCard(key: string | undefined, basis: string): FolderAnswer {
  const connected = useOfficeStore((s) => s.wsStatus === 'connected');
  useEffect(() => (key ? folderLookup.watch(key) : undefined), [key]);
  useEffect(() => {
    if (key && connected) void folderLookup.ask(key);
  }, [key, connected, basis]);
  const read = useCallback(() => (key ? folderLookup.get(key) : NO_WORKSPACE), [key]);
  return useSyncExternalStore(folderLookup.subscribe, read, read);
}

const box = 'flex gap-2 rounded-lg border border-ao-hairline bg-ao-subtle px-3 py-2 text-ao-body leading-5 text-ao-secondary';
const icon = 'mt-0.5 w-4 h-4 shrink-0';
const words = 'min-w-0 flex-1 space-y-1 [overflow-wrap:anywhere]';

/** Where the results are when they are not in the user's folder: the diffs of the members' receipts (receipt.rs `collect_files`). */
const WHERE_RESULTS_ARE = '成果留在本软件里：在成员交付的“看过程”里点“看改动”，可以逐个文件看改了什么（太长的只显示开头，图片等看不到内容），要用得自己抄过去。';

/**
 * What approving a plan means for the user's own files. Every sentence is a promise the kernel keeps: writing
 * without a second question and the click a resumed run needs (batch_review.rs `write_back`), the copy, the limits of
 * an undo, stopping at a file both sides changed and refusing as a whole, also on a disk that cannot take it
 * (local/publish.rs, local/writeback). Change them together.
 */
export const LocalFolderNotice: React.FC<{ id: string; folder: FolderAnswer & { state: 'local' } }> = ({ id, folder: { path, writeBack, fileSystem } }) => {
  const name = <bdi title={path}>{folderName(path)}</bdi>;
  return (
    <div id={id} role="note" data-testid="local-folder-notice" data-write-back={writeBack} className={box}>
      {writeBack === 'no' ? (
        <>
          <FolderX className={icon} aria-hidden="true" />
          <div className={words}>
            <p className="font-medium text-ao-primary">
              你的文件夹“{name}”所在的磁盘{fileSystem ? `（${fileSystem} 格式）` : ''}不支持安全写回：确认后成员照样会做，但改动写不回去，你的文件夹保持原样。
            </p>
            <p>{WHERE_RESULTS_ARE}</p>
            <p>想让改动直接进文件夹，建议先换成电脑自带磁盘上的文件夹，再重新派工。</p>
          </div>
        </>
      ) : (
        <>
          <FolderPen className={icon} aria-hidden="true" />
          <div className={words}>
            <p className="font-medium text-ao-primary">
              确认后，成员做完并通过验收的改动会直接写进你的文件夹“{name}”，不会再问你一次。
            </p>
            {writeBack === 'unknown' && (
              <p>还不知道这个文件夹所在的磁盘支不支持安全写回。如果不支持，这一次整次不写，你的文件夹保持原样。{WHERE_RESULTS_ARE}</p>
            )}
            <p>
              被改掉或删掉的文件会先在这台电脑上存一份，写完后可以在交付回执里撤销（只保留最近 20 次、30 天内的）。
              你在这期间自己改过的文件不会被盖掉：成员也改了同一个时，这次一个文件都不写，先停下来问你。
              成果里有不能写回的内容时（例如链接、名字像密钥的新文件），这一次整次不写。
              这一轮中途断过、你点了继续的，写之前也会再问你。
            </p>
          </div>
        </>
      )}
    </div>
  );
};

/** What stands above the approve button; the element with `id` describes it. Nothing for a project that is not a local folder. */
export function FolderNotice({ id, folder, onRetry }: { id: string; folder: FolderAnswer; onRetry?: () => void }) {
  // The button stays while its question runs, so a keyboard user does not lose the place.
  const [retried, setRetried] = useState(false);
  const { state } = folder;
  // The place of the last answer is kept while the same card is asked about again: the buttons below do not move away
  // from under the pointer, and the chat does not lose its place at the end.
  const outer = useRef<HTMLDivElement>(null);
  const [last, setLast] = useState<{ height: number; other: boolean }>();
  useLayoutEffect(() => {
    if (state !== 'asking' && outer.current) setLast({ height: outer.current.offsetHeight, other: state === 'other' });
  }, [folder, state]);
  const quiet = state === 'asking' && !!last?.other;
  const retry = onRetry && (state === 'failed' || (retried && state === 'asking'));
  return (
    <div ref={outer} className={state === 'other' || quiet ? undefined : 'mb-3'} style={state === 'asking' && last?.height ? { minHeight: last.height } : undefined}>
      <div className={state === 'failed' || retry ? box : undefined}>
        {state === 'failed' && <CircleHelp className={icon} aria-hidden="true" />}
        <div role="status" className={state === 'failed' || retry ? words : undefined}>
          {state === 'asking' && <p id={id} data-testid="local-folder-asking" className={quiet ? 'sr-only' : 'text-ao-body text-ao-secondary'}>正在确认这个项目的类型</p>}
          {state === 'failed' && (
            <div id={id} data-testid="local-folder-unknown" className="space-y-1">
              <p className="font-medium text-ao-primary">没能确认这个项目是不是本地文件夹。</p>
              <p>如果是，确认后，成员做完并通过验收的改动会直接写进你的文件夹，不会再问你一次。</p>
            </div>
          )}
        </div>
        {retry && (
          <button type="button" aria-disabled={state === 'asking'} className="h-7 px-3 shrink-0 self-center rounded-md ao-btn text-ao-body text-ao-primary cursor-pointer aria-disabled:opacity-50"
            onClick={() => { if (state === 'failed') { setRetried(true); onRetry(); } }}>
            重试
          </button>
        )}
      </div>
      {state === 'local' && <LocalFolderNotice id={id} folder={folder} />}
    </div>
  );
}

/**
 * The kernel did not take the yes: it was given to something else than what holds now. Stands before the notice, so that
 * who goes on from here comes past what is new. It takes the focus only from the card's own button or from nowhere,
 * never from what the user went on to do meanwhile.
 */
export function AskedAgain({ headline, why }: { headline: string; why: string }) {
  const sentence = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const now = document.activeElement;
    const own = sentence.current?.closest('[data-focus-place]:not([data-testid="plan-asked-again"])');
    if (!now || now === document.body || own?.contains(now)) focusOrPlace(sentence.current);
  }, []);
  return (
    <div ref={sentence} role="alert" tabIndex={-1} data-focus-place data-testid="plan-asked-again"
      className={`${box} mb-3 outline-none focus-visible:ring-2 focus-visible:ring-[color:var(--ao-focus-ring)]`}>
      <CircleAlert className={icon} aria-hidden="true" />
      <div className={words}>
        <p className="font-medium text-ao-primary">{headline}</p>
        <p>{why}</p>
      </div>
    </div>
  );
}

/** The user's yes to a plan: never focused by itself. Guarded by pressOrigin + secondPress + GuardLabel. */
export function ApproveButton({ label, ready, disabled, describedBy, guardName = 'plan-approve', showing = label, onApprove, onNotTaken }: {
  label: string;
  /** There is a plan to approve; without one the button only asks for another try. */
  ready: boolean;
  disabled: boolean;
  describedBy?: string;
  guardName?: string;
  showing?: string;
  onApprove: () => void;
  onNotTaken?: (text: string) => void;
}) {
  const cooling = useGuardCooling(disabled ? '' : guardName);
  const tell = useCallback((text: string) => onNotTaken?.(text), [onNotTaken]);
  const onChanged = useCallback(() => tell(whyNot('changed', '没有确认', '方案内容', label)), [tell, label]);
  const second = useSecondPress<string>(disabled ? [] : [showing], onChanged);
  return (
    <button
      type="button"
      disabled={disabled}
      aria-disabled={disabled || cooling || undefined}
      aria-describedby={describedBy}
      {...agreesTo(
        guardName,
        (waited) => {
          if (disabled) return false;
          if (!waited || second.press(showing, showing, false, waited) !== 'agree') {
            tell(whyNot('just-changed', '没有确认', '方案内容', label));
            return false;
          }
          tell('');
          onApprove();
          return true;
        },
        (why) => tell(whyNot(why, '没有确认', '方案内容', label)),
      )}
      className={`h-8 px-4 rounded-lg ao-btn-primary border border-transparent text-ao-body font-medium flex items-center gap-1 disabled:opacity-50 cursor-pointer${
        cooling && !disabled ? ` ${GUARD_COOLING_CLASS}` : ''
      }`}
    >
      {ready && <Check className="w-3 h-3" />}
      <GuardLabel label={label} cooling={cooling && !disabled} />
    </button>
  );
}
