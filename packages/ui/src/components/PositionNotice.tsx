import { AlertTriangle } from 'lucide-react';
import type { RecoveryPreview } from '@agent-office/shared';
import { normalizePositionNotices } from '../localFolder/conflictDecisions.ts';

type Notice = NonNullable<RecoveryPreview['positionNotice']>[number];

/**
 * Full out-of-scope file list and reason shown in the publish / write-back confirmation dialog
 * when current position limits no longer allow editing some delivered files.
 * Uses shape (icon) + text without relying on color alone, never truncates filenames, and scrolls when long.
 * Renders notices and files in the exact same canonical order and trimmed-reason form used by `positionNoticeSignature`.
 */
export function PositionNotice({ notices }: { notices: readonly Notice[] | undefined }) {
  const items = normalizePositionNotices(notices);
  if (!items.length) return null;
  const total = items.reduce((sum, n) => sum + n.files.length, 0);
  return (
    <div data-testid="position-notice" className="rounded-md border border-ao-hairline bg-ao-surface p-2 space-y-1.5 text-ao-primary">
      <div className="flex items-start gap-1.5">
        <AlertTriangle className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />
        <p className="font-medium">职位限制提醒：现在的职位已不许改以下 {total} 个文件（仍可由你拍板决定是否继续）</p>
      </div>
      <div className="max-h-40 overflow-auto space-y-1.5 pl-5 select-text">
        {items.map((item) => (
          <div key={item.taskId} className="space-y-0.5">
            <p className="text-ao-secondary">{item.reason}</p>
            <ul className="list-disc pl-4">
              {item.files.map((file) => (
                <li key={file}><code>{file}</code></li>
              ))}
            </ul>
          </div>
        ))}
      </div>
    </div>
  );
}
