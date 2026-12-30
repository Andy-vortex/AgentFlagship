import { useCallback, useEffect, useState } from 'react';
import {
  CheckCircle2,
  CircleCheck,
  Folder,
  FolderX,
  Loader2,
  PauseCircle,
  RefreshCw,
  ShieldAlert,
  Trash2,
  TriangleAlert,
} from 'lucide-react';
import type { WorktreeLeftover, WorktreeLeftoverState, WorktreeLeftovers } from '@agent-office/shared';
import { apiClient } from '../api/client.ts';
import { explainAny } from '../api/errors.ts';
import { FormFailure } from './FormFailure.tsx';

export interface WorktreeLeftoversApi {
  list: () => Promise<WorktreeLeftovers>;
}

const PLAIN =
  'h-8 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed';
const TEXT = 'text-ao-body leading-relaxed text-ao-secondary break-words';

export const WORKTREE_LEFTOVERS_TITLE = '不再使用的成员工作目录';
export const WORKTREE_LEFTOVERS_INTRO =
  '成员干活用的工作目录、以及项目够不着时留下的候选目录，程序不会自己删，只记在这份清单里。下面每一条都写着它在哪里、为什么留下。';
export const STILL_REGISTERED_RECOVERY =
  '在对应的项目仓库里运行 git worktree prune，或者把项目所在的盘接回来。';
export const BROKEN_LIST_HINT =
  '以前的残留清单坏了，程序已经把它另存，没有自动删除；原来记在上面的内容（比如还留着的登记）可能没有都列进来。请自行打开查看后删掉或移走以下文件，然后重启程序一次，清单才会恢复完整：';

const formatTime = (at: number) => new Date(at).toLocaleString('zh-CN');

export interface TabReminder {
  icon: 'alert' | 'loader';
  label: string;
}

/**
 * Reminder next to the "关于与更新" tab in Settings.
 * Shown whenever `nothing` is false or any broken list file / error exists; never otherwise.
 */
export function worktreeLeftoversReminder(data: WorktreeLeftovers | null): TabReminder | null {
  if (!data || typeof data.nothing !== 'boolean' || !Array.isArray(data.brokenFiles) || !Array.isArray(data.entries)) {
    return null;
  }
  const hasBroken = data.brokenFiles.length > 0 || Boolean(data.brokenError);
  if (data.nothing && !hasBroken) return null;
  const activeCount = data.entries.filter((entry) => entry.stillOver).length;
  if (hasBroken || data.checked === 'not-updated') {
    return { icon: 'alert', label: activeCount > 0 ? `残留 ${activeCount}` : '清单没更新' };
  }
  if (data.checked === 'not-yet') {
    return { icon: 'loader', label: activeCount > 0 ? `残留 ${activeCount}` : '还在检查' };
  }
  return { icon: 'alert', label: activeCount > 0 ? `残留 ${activeCount}` : '有残留' };
}

export function stateMeta(entry: Pick<WorktreeLeftover, 'state' | 'stillRegistered' | 'underWay'>): {
  iconName: string;
  label: string;
  Icon: typeof Folder;
  spin?: boolean;
} {
  const byState: Record<WorktreeLeftoverState, () => { iconName: string; label: string; Icon: typeof Folder; spin?: boolean }> = {
    left: () => ({ iconName: 'Folder', label: '留着没动', Icon: Folder }),
    half: () => ({ iconName: 'TriangleAlert', label: '删到一半停下了，还剩一部分', Icon: TriangleAlert }),
    removing: () =>
      entry.underWay
        ? { iconName: 'Loader2', label: '正在删除', Icon: Loader2, spin: true }
        : { iconName: 'PauseCircle', label: '上次删除中途停了', Icon: PauseCircle },
    gone: () => ({
      iconName: 'FolderX',
      label: entry.stillRegistered ? '文件夹已不在 · 登记可能还留着' : '文件夹已不在',
      Icon: FolderX,
    }),
    removed: () => ({
      iconName: 'Trash2',
      label: entry.stillRegistered ? '文件夹已删 · 登记可能还留着' : '已删除',
      Icon: Trash2,
    }),
    used: () => ({ iconName: 'CheckCircle2', label: '对话已恢复使用', Icon: CheckCircle2 }),
  };
  return byState[entry.state]();
}

function CopyPathButton({ path, testId }: { path: string; testId: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <button
      type="button"
      data-testid={testId}
      className={PLAIN}
      onClick={() => void navigator.clipboard?.writeText(path).then(() => setCopied(true), () => undefined)}
    >
      {copied ? '已复制路径' : '复制路径'}
    </button>
  );
}

function EntryRow({ entry }: { entry: WorktreeLeftover }) {
  const { iconName, label, Icon, spin } = stateMeta(entry);
  return (
    <li
      className="py-3 space-y-1.5"
      data-testid="worktree-leftover-entry"
      data-state={entry.state}
      data-kind={entry.kind}
    >
      <div className="flex flex-wrap items-center gap-2 text-ao-body font-medium text-ao-primary">
        <span className="inline-flex items-center gap-1.5" data-testid="worktree-leftover-state" data-icon={iconName}>
          <Icon className={`w-3.5 h-3.5 shrink-0${spin ? ' animate-spin' : ''}`} aria-hidden="true" />
          <span>{label}</span>
        </span>
        {entry.quarantined && (
          <span
            className="inline-flex items-center gap-1 text-ao-caption text-ao-secondary border border-ao-hairline rounded px-1.5 py-0.5"
            data-testid="worktree-leftover-quarantined"
            data-icon="ShieldAlert"
          >
            <ShieldAlert className="w-3 h-3 shrink-0" aria-hidden="true" />
            <span>在隔离清单里</span>
          </span>
        )}
      </div>

      <p className="text-ao-body text-ao-muted break-all select-text" data-testid="worktree-leftover-place">
        {entry.place}
      </p>
      {entry.nowAt && entry.nowAt !== entry.path && (
        <p className={TEXT}>原路径：{entry.path}</p>
      )}

      {entry.kind === 'member' && (entry.session || entry.thread) && (
        <p className={TEXT}>
          {entry.session ? `所属对话：${entry.sessionTitle ?? entry.session}` : ''}
          {entry.session && entry.thread ? ' · ' : ''}
          {entry.thread ? `成员目录：${entry.thread}` : ''}
        </p>
      )}
      {entry.kind === 'candidate' && (
        <p className={TEXT}>类型：未合入的候选工作目录（临时目录）</p>
      )}
      {entry.kind === 'stray' && (
        <p className={TEXT}>类型：其他（不在成员工作目录或候选目录的位置上）</p>
      )}
      {entry.repository && (
        <p className={TEXT}>所属项目：{entry.repository}</p>
      )}

      <p className={TEXT}>
        发现时间：{formatTime(entry.foundAt)}
        {entry.confirmedAt !== null ? ` · 上次确认删除：${formatTime(entry.confirmedAt)}` : ''}
      </p>
      <p className={TEXT}>原因：{entry.why}</p>
      {entry.note && <p className={TEXT}>当前说明：{entry.note}</p>}

      {entry.stillRegistered && (
        <p
          role="note"
          data-testid="worktree-leftover-recovery"
          className="flex items-start gap-1.5 text-ao-body text-ao-primary"
        >
          <TriangleAlert className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />
          <span className="min-w-0 break-words">{STILL_REGISTERED_RECOVERY}</span>
        </p>
      )}

      <div className="flex flex-wrap items-center gap-2 pt-0.5">
        <CopyPathButton path={entry.place} testId="worktree-leftover-copy-path" />
      </div>
    </li>
  );
}

/**
 * 设置 → 关于与更新: read-only list of leftover member work trees and candidate folders.
 * No delete or strike-out actions in this milestone.
 */
export function WorktreeLeftoversPanel({
  api = apiClient.worktreeLeftovers,
  initialData,
  onData,
}: {
  api?: WorktreeLeftoversApi;
  initialData?: WorktreeLeftovers | null;
  onData?: (data: WorktreeLeftovers) => void;
}) {
  const [loaded, setLoaded] = useState<WorktreeLeftovers | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<unknown>(null);

  const load = useCallback(() => {
    setLoading(true);
    return api.list().then(
      (next) => {
        setLoaded(next);
        setError(null);
        setLoading(false);
        onData?.(next);
      },
      (e) => {
        setError(e);
        setLoading(false);
      },
    );
  }, [api, onData]);

  useEffect(() => {
    if (initialData !== undefined) return;
    let cancelled = false;
    void api.list().then(
      (next) => {
        if (cancelled) return;
        setLoaded(next);
        setError(null);
        onData?.(next);
      },
      (e) => {
        if (!cancelled) setError(e);
      },
    );
    return () => {
      cancelled = true;
    };
  }, [api, initialData, onData]);

  const data = loaded ?? initialData ?? null;

  const unread = error ? explainAny(error) : null;
  if (unread && !data) {
    return (
      <div className="mt-4 space-y-2" data-testid="worktree-leftovers-error-box">
        <FormFailure
          testId="worktree-leftovers-unread"
          headline={`没能读到成员工作目录残留清单：${unread.reason}`}
          hint={unread.hint}
          detail={unread}
        />
        <button
          type="button"
          data-testid="worktree-leftovers-retry"
          className={PLAIN}
          disabled={loading}
          onClick={() => void load()}
        >
          重试
        </button>
      </div>
    );
  }

  if (!data) return null;

  const activeEntries = data.entries.filter((entry) => entry.stillOver);
  const handledEntries = data.entries.filter((entry) => !entry.stillOver);
  const hasBroken = data.brokenFiles.length > 0 || Boolean(data.brokenError);
  const showEmptyClean = data.checked === 'done' && data.nothing && !hasBroken;

  return (
    <section
      aria-label={WORKTREE_LEFTOVERS_TITLE}
      data-testid="worktree-leftovers-panel"
      className="mt-4 rounded-xl border border-ao-hairline p-4 space-y-3"
    >
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0 space-y-1">
          <h3 className="text-ao-body font-semibold text-ao-primary">{WORKTREE_LEFTOVERS_TITLE}</h3>
          <p className={TEXT}>{WORKTREE_LEFTOVERS_INTRO}</p>
        </div>
        <button
          type="button"
          data-testid="worktree-leftovers-refresh"
          className={PLAIN + ' inline-flex items-center gap-1.5 shrink-0'}
          disabled={loading}
          onClick={() => void load()}
        >
          <RefreshCw className={`w-3.5 h-3.5 shrink-0${loading ? ' animate-spin' : ''}`} aria-hidden="true" />
          <span>刷新</span>
        </button>
      </div>

      {unread && (
        <FormFailure
          testId="worktree-leftovers-refresh-error"
          headline={`没能重新读取，下面可能是旧的：${unread.reason}`}
          hint={unread.hint}
          detail={unread}
        />
      )}

      {data.checked === 'not-yet' && (
        <p
          role="status"
          data-testid="worktree-leftovers-not-yet"
          data-icon="Loader2"
          className="flex items-start gap-2 text-ao-body text-ao-primary"
        >
          <Loader2 className="mt-0.5 w-4 h-4 shrink-0 animate-spin" aria-hidden="true" />
          <span className="min-w-0 break-words">
            这次启动还没有查完，下面显示的可能是上次留下的记录，还不能确认已经清净。
          </span>
        </p>
      )}

      {data.checked === 'not-updated' && (
        <p
          role="alert"
          data-testid="worktree-leftovers-not-updated"
          data-icon="TriangleAlert"
          className="flex items-start gap-2 text-ao-body text-ao-primary"
        >
          <TriangleAlert className="mt-0.5 w-4 h-4 shrink-0" aria-hidden="true" />
          <span className="min-w-0 break-words">
            这次没能更新完整清单，下面可能不全，还不能确认已经清净。
            {data.why ? `原因：${data.why}` : ''}
          </span>
        </p>
      )}

      {data.brokenFiles.length > 0 && (
        <div
          role="alert"
          data-testid="worktree-leftovers-broken"
          data-icon="TriangleAlert"
          className="rounded-lg border border-ao-hairline p-3 space-y-2"
        >
          <p className="flex items-start gap-2 text-ao-body text-ao-primary">
            <TriangleAlert className="mt-0.5 w-4 h-4 shrink-0" aria-hidden="true" />
            <span className="min-w-0 break-words">{BROKEN_LIST_HINT}</span>
          </p>
          <ul className="space-y-1.5">
            {data.brokenFiles.map((filePath) => (
              <li key={filePath} className="flex flex-wrap items-center justify-between gap-2" data-testid="worktree-leftovers-broken-file">
                <span className="text-ao-body text-ao-muted break-all select-text">{filePath}</span>
                <CopyPathButton path={filePath} testId="worktree-leftovers-broken-copy-path" />
              </li>
            ))}
          </ul>
        </div>
      )}

      {data.brokenError && (
        <p
          role="alert"
          data-testid="worktree-leftovers-broken-error"
          data-icon="TriangleAlert"
          className="flex items-start gap-2 text-ao-body text-ao-primary"
        >
          <TriangleAlert className="mt-0.5 w-4 h-4 shrink-0" aria-hidden="true" />
          <span className="min-w-0 break-words">没能检查以前有没有坏掉的清单：{data.brokenError}</span>
        </p>
      )}

      {showEmptyClean && (
        <p
          data-testid="worktree-leftovers-clean"
          data-icon="CircleCheck"
          className="flex items-start gap-2 text-ao-body text-ao-secondary"
        >
          <CircleCheck className="mt-0.5 w-4 h-4 shrink-0" aria-hidden="true" />
          <span className="min-w-0 break-words">
            {data.checkedAt !== null
              ? `上次检查（${formatTime(data.checkedAt)}）没有发现残留的成员工作目录或未拆净的登记。每次启动程序时会自动查一次。`
              : '没有发现残留的成员工作目录或未拆净的登记。每次启动程序时会自动查一次。'}
          </span>
        </p>
      )}

      {activeEntries.length > 0 && (
        <ul className="divide-y divide-ao-hairline" data-testid="worktree-leftovers-active-list">
          {activeEntries.map((entry) => (
            <EntryRow key={entry.path} entry={entry} />
          ))}
        </ul>
      )}

      {handledEntries.length > 0 && (
        <details data-testid="worktree-leftovers-handled">
          <summary className="flex w-fit cursor-pointer items-center gap-1.5 text-ao-body text-ao-primary">
            <CheckCircle2 className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
            <span>不用再处理的记录（{handledEntries.length}）</span>
          </summary>
          <ul className="mt-1 divide-y divide-ao-hairline">
            {handledEntries.map((entry) => (
              <EntryRow key={entry.path} entry={entry} />
            ))}
          </ul>
        </details>
      )}
    </section>
  );
}
