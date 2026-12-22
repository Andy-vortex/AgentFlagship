import React, { useCallback, useEffect, useSyncExternalStore } from 'react';
import { Check, FolderPen } from 'lucide-react';
import { apiClient } from '../api/client';
import { useOfficeStore } from '../store/useOfficeStore';
import { createFolderLookup, folderName } from '../utils/localFolderProject';

export const folderLookup = createFolderLookup(path => apiClient.inspectLocalFolder(path));

/** The user's folder when `workspace` is a local folder project; asked again whenever the connection is back. */
export function useLocalFolder(workspace: string | undefined): string | null {
  const connected = useOfficeStore((s) => s.wsStatus === 'connected');
  useEffect(() => {
    if (workspace && connected) void folderLookup.refresh(workspace);
  }, [workspace, connected]);
  const read = useCallback(() => folderLookup.get(workspace) ?? null, [workspace]);
  return useSyncExternalStore(folderLookup.subscribe, read, read);
}

/**
 * What approving a plan means for the user's own files. Every sentence is a promise the kernel keeps: writing
 * without a second question and the click a resumed run needs (batch_review.rs `write_back`), the copy, the limits of
 * an undo and stopping at a file both sides changed (local/publish.rs). Change them together.
 */
export const LocalFolderNotice: React.FC<{ id: string; path: string }> = ({ id, path }) => (
  <div id={id} role="note" data-testid="local-folder-notice"
    className="mb-3 flex gap-2 rounded-lg border border-ao-hairline bg-ao-subtle px-3 py-2 text-ao-body leading-5 text-ao-secondary">
    <FolderPen className="mt-0.5 w-4 h-4 shrink-0" aria-hidden="true" />
    <div className="min-w-0 flex-1 space-y-1 [overflow-wrap:anywhere]">
      <p className="font-medium text-ao-primary">
        确认后，成员做完并通过验收的改动会直接写进你的文件夹“<bdi title={path}>{folderName(path)}</bdi>”，不会再问你一次。
      </p>
      <p>
        被改掉或删掉的文件会先在这台电脑上存一份，写完后可以在交付回执里撤销（只保留最近 20 次、30 天内的）。
        你在这期间自己改过的文件不会被盖掉：成员也改了同一个时，这次一个文件都不写，先停下来问你。
        这一轮中途断过、你点了继续的，写之前也会再问你。
      </p>
    </div>
  </div>
);

/** The user's yes to a plan: never focused by itself, and a key that is held down does not press it. */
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
      disabled={disabled}
      aria-describedby={describedBy}
      onKeyDown={(e) => { if (e.repeat && (e.key === 'Enter' || e.key === ' ')) e.preventDefault(); }}
      onClick={onApprove}
      className="h-8 px-4 rounded-lg ao-btn-primary text-ao-body font-medium flex items-center gap-1 disabled:opacity-50 cursor-pointer"
    >
      {ready && <Check className="w-3 h-3" />}
      <span>{label}</span>
    </button>
  );
}
