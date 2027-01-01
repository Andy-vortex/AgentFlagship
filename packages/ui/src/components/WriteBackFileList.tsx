import { useState } from 'react';
import {
  Archive,
  Ban,
  Check,
  ChevronDown,
  ChevronRight,
  CircleHelp,
  Copy,
  FileCheck2,
  FilePenLine,
  FolderArchive,
  Info,
  Lock,
  OctagonAlert,
  Package,
  ShieldCheck,
  TriangleAlert,
  Undo2,
  UserCheck,
  type LucideIcon,
} from 'lucide-react';
import type { WriteBack } from '@agent-office/shared';
import {
  elsewhereUnknown,
  visibleGroupItems,
  writeBackGroups,
  type WriteBackGroup,
  type WriteBackGroupKey,
} from '../localFolder/writeBackView.ts';
import { countText } from '../localFolder/model.ts';

/** Distinct silhouette per write-back file category: never relies on color alone. */
const GROUP_ICONS: Record<WriteBackGroupKey, LucideIcon> = {
  files: FileCheck2,
  elsewhere: ShieldCheck,
  conflicts: TriangleAlert,
  keptByUser: UserCheck,
  kept: FilePenLine,
  busy: Lock,
  denied: Ban,
  notRestored: OctagonAlert,
  rescued: Archive,
  replaced: FolderArchive,
  undoKept: Undo2,
  undoRescued: Package,
};

const GROUP_ICON_NAMES: Record<WriteBackGroupKey, string> = {
  files: 'file-check-2',
  elsewhere: 'shield-check',
  conflicts: 'triangle-alert',
  keptByUser: 'user-check',
  kept: 'file-pen-line',
  busy: 'lock',
  denied: 'ban',
  notRestored: 'octagon-alert',
  rescued: 'archive',
  replaced: 'folder-archive',
  undoKept: 'undo-2',
  undoRescued: 'package',
};

function CopyPathButton({ path, displayPath }: { path: string; displayPath: string }) {
  const [copied, setCopied] = useState(false);
  const copy = () => {
    void navigator.clipboard?.writeText(path).then(() => {
      setCopied(true);
      setTimeout(() => setCopied(false), 1800);
    }, () => undefined);
  };
  return (
    <button
      type="button"
      onClick={copy}
      aria-label={`复制路径 ${displayPath}`}
      className="shrink-0 inline-flex items-center gap-0.5 rounded px-1.5 py-0.5 text-ao-caption text-ao-secondary hover:text-ao-primary ao-btn cursor-pointer"
    >
      {copied ? <Check className="w-3 h-3 shrink-0" aria-hidden="true" /> : <Copy className="w-3 h-3 shrink-0" aria-hidden="true" />}
      <span>{copied ? '已复制' : '复制'}</span>
    </button>
  );
}

function GroupBlock({ group }: { group: WriteBackGroup }) {
  const [expanded, setExpanded] = useState(false);
  const Icon = GROUP_ICONS[group.key];
  const { shown, hiddenCount } = visibleGroupItems(group.items, expanded);

  return (
    <div
      data-testid={`wb-group-${group.key}`}
      data-group-count={group.count}
      className="rounded-md border border-ao-hairline bg-ao-surface p-2 space-y-1.5"
    >
      <div className="flex items-center gap-1.5 text-ao-body font-medium text-ao-primary">
        <Icon className="w-3.5 h-3.5 shrink-0 text-ao-primary" data-icon={GROUP_ICON_NAMES[group.key]} aria-hidden="true" />
        <span className="min-w-0 flex-1 break-words">{group.title}</span>
        <span data-testid={`wb-group-count-${group.key}`} className="shrink-0 font-mono-tabular text-ao-caption text-ao-secondary">
          {countText(group.count)} 项
        </span>
      </div>
      {group.note && (
        <p data-testid={`wb-${group.key}-note`} className="flex items-start gap-1.5 text-ao-caption text-ao-secondary">
          <Info className="w-3.5 h-3.5 shrink-0 mt-0.5 text-ao-primary" aria-hidden="true" />
          <span className="min-w-0 flex-1 break-words">{group.note}</span>
        </p>
      )}
      {group.unconfirmedNote && (
        <p data-testid="wb-notRestored-unconfirmed" className="flex items-start gap-1.5 text-ao-caption text-ao-secondary">
          <CircleHelp className="w-3.5 h-3.5 shrink-0 mt-0.5 text-ao-primary" aria-hidden="true" />
          <span className="min-w-0 flex-1 break-words">{group.unconfirmedNote}</span>
        </p>
      )}
      <ul className={expanded ? 'max-h-56 overflow-y-auto space-y-1' : 'space-y-1'}>
        {shown.map((item, idx) => (
          <li key={`${item.path}-${idx}`} className="flex items-start justify-between gap-2 text-ao-caption text-ao-secondary">
            <div className="min-w-0 flex-1 break-all">
              {item.badge && (
                <span className="mr-1.5 inline-block rounded border border-ao-hairline bg-ao-subtle px-1 py-0 text-ao-caption font-medium text-ao-primary">
                  {item.badge}
                </span>
              )}
              <bdi className="font-mono text-ao-primary select-text">{item.displayPath}</bdi>
              {item.detail && <span className="ml-1.5 break-words text-ao-secondary">· {item.detail}</span>}
            </div>
            <CopyPathButton path={item.path} displayPath={item.displayPath} />
          </li>
        ))}
      </ul>
      {hiddenCount > 0 && (
        <button
          type="button"
          data-testid={`wb-group-expand-${group.key}`}
          onClick={() => setExpanded(true)}
          className="inline-flex items-center gap-1 rounded px-2 py-0.5 text-ao-caption text-ao-primary ao-btn cursor-pointer"
        >
          <ChevronRight className="w-3 h-3 shrink-0" aria-hidden="true" />
          <span>还有 {countText(hiddenCount)} 个</span>
        </button>
      )}
      {expanded && group.items.length > shown.length - hiddenCount && group.items.length > 5 && (
        <button
          type="button"
          data-testid={`wb-group-collapse-${group.key}`}
          onClick={() => setExpanded(false)}
          className="inline-flex items-center gap-1 rounded px-2 py-0.5 text-ao-caption text-ao-primary ao-btn cursor-pointer"
        >
          <ChevronDown className="w-3 h-3 shrink-0" aria-hidden="true" />
          <span>收起</span>
        </button>
      )}
      {group.truncatedNote && <p className="text-ao-caption text-ao-secondary">{group.truncatedNote}</p>}
      {group.guide && (
        <p data-testid="wb-conflicts-guide" className="text-ao-caption text-ao-secondary pt-0.5">
          {group.guide}
        </p>
      )}
    </div>
  );
}

/** Structured, grouped file lists for a WriteBack receipt. Renders nothing if there are no file lists or notices. */
export function WriteBackFileList({ writeBack }: { writeBack: WriteBack }) {
  const groups = writeBackGroups(writeBack);
  const unknownElsewhere = elsewhereUnknown(writeBack);
  if (!groups.length && !unknownElsewhere) return null;
  return (
    <div data-testid="wb-file-groups" className="space-y-1.5 pt-1">
      {groups.map(group => <GroupBlock key={group.key} group={group} />)}
      {unknownElsewhere && (
        <div
          data-testid="wb-elsewhere-unknown"
          className="rounded-md border border-ao-hairline bg-ao-surface p-2 flex items-start gap-1.5 text-ao-caption text-ao-secondary"
        >
          <CircleHelp className="w-3.5 h-3.5 shrink-0 mt-0.5 text-ao-primary" aria-hidden="true" />
          <span className="min-w-0 flex-1 break-words">没法判断你同期有没有改别的文件</span>
        </div>
      )}
    </div>
  );
}
