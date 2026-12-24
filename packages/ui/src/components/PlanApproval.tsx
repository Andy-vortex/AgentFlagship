import React, { useCallback, useEffect, useState, useSyncExternalStore } from 'react';
import { Check, CircleHelp, FolderPen, FolderX } from 'lucide-react';
import { folderLookup } from '../store/folderLookup';
import { useOfficeStore } from '../store/useOfficeStore';
import { folderName, type FolderAnswer } from '../utils/localFolderProject';

const NO_WORKSPACE: FolderAnswer = { state: 'failed' };

/**
 * Whether `workspace` is a local folder project. Asked when the card appears, when the connection is back and,
 * through the lookup, when a local folder project changes. A session whose workspace is not known cannot be asked about.
 */
export function useLocalFolder(workspace: string | undefined): FolderAnswer {
  const connected = useOfficeStore((s) => s.wsStatus === 'connected');
  useEffect(() => (workspace ? folderLookup.watch(workspace) : undefined), [workspace]);
  useEffect(() => {
    if (workspace && connected) void folderLookup.ask(workspace);
  }, [workspace, connected]);
  const read = useCallback(() => (workspace ? folderLookup.get(workspace) : NO_WORKSPACE), [workspace]);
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
  const retry = onRetry && (state === 'failed' || (retried && state === 'asking'));
  return (
    <div className={state === 'other' ? undefined : 'mb-3'}>
      <div className={state === 'failed' || retry ? box : undefined}>
        {state === 'failed' && <CircleHelp className={icon} aria-hidden="true" />}
        <div role="status" className={state === 'failed' || retry ? words : undefined}>
          {state === 'asking' && <p id={id} data-testid="local-folder-asking" className="text-ao-body text-ao-secondary">正在确认这个项目的类型</p>}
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
 * The user's yes to a plan: never focused by itself. That a key held down does not press it is heldKeys.ts's work.
 * Disabled, it gives up the focus at once: a browser does that only with the next frame, and an answer that is there
 * before would leave the focus on a button whose card now says something else.
 */
export function ApproveButton({ label, ready, disabled, describedBy, onApprove }: {
  label: string;
  /** There is a plan to approve; without one the button only asks for another try. */
  ready: boolean;
  disabled: boolean;
  describedBy?: string;
  onApprove: () => void;
}) {
  return (
    <button
      type="button"
      // A new function for each render, so React calls it after each.
      ref={(button) => { if (disabled) button?.blur(); }}
      disabled={disabled}
      aria-describedby={describedBy}
      onClick={onApprove}
      className="h-8 px-4 rounded-lg ao-btn-primary text-ao-body font-medium flex items-center gap-1 disabled:opacity-50 cursor-pointer"
    >
      {ready && <Check className="w-3 h-3" />}
      <span>{label}</span>
    </button>
  );
}
