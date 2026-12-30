import { useCallback, useEffect, useRef, useState } from 'react';
import {
  CheckCircle2,
  CircleCheck,
  Folder,
  FolderX,
  Loader2,
  PauseCircle,
  RefreshCw,
  Search,
  ShieldAlert,
  Trash2,
  TriangleAlert,
} from 'lucide-react';
import type {
  WorktreeLeftover,
  WorktreeLeftoverInspectResponse,
  WorktreeLeftoverRemoveResponse,
  WorktreeLeftoverReport,
  WorktreeLeftoverState,
  WorktreeLeftovers,
} from '@agent-office/shared';
import { apiClient } from '../api/client.ts';
import { KernelError, explainAny, type Explained } from '../api/errors.ts';
import { FormFailure } from './FormFailure.tsx';
import { WorktreeLeftoverInspectBox, isRegistrationOnlyState } from './WorktreeLeftoverInspectBox.tsx';

export interface WorktreeLeftoversApi {
  list: () => Promise<WorktreeLeftovers>;
  inspect: (path: string) => Promise<WorktreeLeftoverInspectResponse>;
  remove: (path: string, seen: string) => Promise<WorktreeLeftoverRemoveResponse>;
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

function entryFingerprint(entry: Pick<WorktreeLeftover, 'state' | 'nowAt' | 'stillOver'>): string {
  return JSON.stringify([entry.state, entry.nowAt, entry.stillOver]);
}

function patchEntryInData(
  current: WorktreeLeftovers | null,
  path: string,
  nextEntry: WorktreeLeftover | null,
): WorktreeLeftovers | null {
  if (!current) return current;
  const entries = nextEntry
    ? current.entries.map((item) => (item.path === path ? nextEntry : item))
    : current.entries.filter((item) => item.path !== path);
  return { ...current, entries };
}

function errorCodeOf(err: unknown): string | undefined {
  if (err instanceof KernelError) return err.code;
  if (err && typeof err === 'object' && 'code' in err && typeof (err as { code?: unknown }).code === 'string') {
    return (err as { code: string }).code;
  }
  return undefined;
}

function errorStatusOf(err: unknown): number | undefined {
  if (err instanceof KernelError) return err.status;
  if (err && typeof err === 'object' && 'status' in err && typeof (err as { status?: unknown }).status === 'number') {
    return (err as { status: number }).status;
  }
  return undefined;
}

function errorServerMessageOf(err: unknown): string | undefined {
  if (err instanceof KernelError) return err.serverMessage;
  if (
    err &&
    typeof err === 'object' &&
    'serverMessage' in err &&
    typeof (err as { serverMessage?: unknown }).serverMessage === 'string'
  ) {
    return (err as { serverMessage: string }).serverMessage;
  }
  return undefined;
}

function errorEntryOf(err: unknown): WorktreeLeftover | null | undefined {
  if (err instanceof KernelError) return err.entry;
  if (err && typeof err === 'object' && 'entry' in err) {
    const raw = (err as { entry?: unknown }).entry;
    if (raw === null) return null;
    if (raw && typeof raw === 'object') return raw as WorktreeLeftover;
  }
  return undefined;
}

function isMatchingEntry(raw: unknown, expectedPath: string): raw is WorktreeLeftover {
  return (
    Boolean(raw) &&
    typeof raw === 'object' &&
    !Array.isArray(raw) &&
    typeof (raw as { path?: unknown }).path === 'string' &&
    (raw as { path: string }).path === expectedPath
  );
}

interface StoredInspect {
  entry: WorktreeLeftover;
  report: WorktreeLeftoverReport;
  fingerprint: string;
}

interface ActionFailure {
  place: string;
  headline: string;
  hint?: string;
  kind?: 'failed' | 'changed';
  detail?: Explained | null;
}

interface RemovedNotice {
  place: string;
  rest: string | null;
  registrationOnly: boolean;
}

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

interface EntryRowProps {
  entry: WorktreeLeftover;
  interactive: boolean;
  inspecting: boolean;
  removing: boolean;
  inspected: StoredInspect | null;
  failure: ActionFailure | null;
  onInspect: (entry: WorktreeLeftover) => void;
  onCancelInspect: (path: string) => void;
  onRemove: (entry: WorktreeLeftover, seen: string) => void;
}

function EntryRow({
  entry,
  interactive,
  inspecting,
  removing,
  inspected,
  failure,
  onInspect,
  onCancelInspect,
  onRemove,
}: EntryRowProps) {
  const { iconName, label, Icon, spin } = stateMeta(entry);
  return (
    <li
      className="py-3 space-y-1.5"
      data-testid="worktree-leftover-entry"
      data-path={entry.path}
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
        {interactive && (
          <button
            type="button"
            data-testid="worktree-leftover-inspect"
            className={PLAIN + ' inline-flex items-center gap-1.5'}
            disabled={entry.underWay || inspecting || removing}
            onClick={() => onInspect(entry)}
          >
            {entry.underWay ? (
              <>
                <Loader2 className="w-3.5 h-3.5 shrink-0 animate-spin" aria-hidden="true" />
                <span>正在处理中</span>
              </>
            ) : inspecting ? (
              <>
                <Loader2 className="w-3.5 h-3.5 shrink-0 animate-spin" aria-hidden="true" />
                <span>正在查看…</span>
              </>
            ) : (
              <>
                <Search className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
                <span>查看里面有什么</span>
              </>
            )}
          </button>
        )}
      </div>

      {failure && (
        <FormFailure
          testId="worktree-leftover-action-error"
          headline={failure.headline}
          hint={failure.hint}
          kind={failure.kind}
          detail={failure.detail}
        />
      )}

      {interactive && inspected && (
        <WorktreeLeftoverInspectBox
          entry={inspected.entry}
          report={inspected.report}
          removing={removing}
          onRemove={onRemove}
          onCancel={onCancelInspect}
        />
      )}
    </li>
  );
}

/**
 * 设置 → 关于与更新: list of leftover member work trees and candidate folders,
 * with on-demand inspect and guarded deletion.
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

  const [inspectingByPath, setInspectingByPath] = useState<Record<string, string>>({});
  const [inspectByPath, setInspectByPath] = useState<Record<string, StoredInspect>>({});
  const [removingByPath, setRemovingByPath] = useState<Record<string, boolean>>({});
  const [actionErrorByPath, setActionErrorByPath] = useState<Record<string, ActionFailure>>({});
  const [removedByPath, setRemovedByPath] = useState<Record<string, RemovedNotice>>({});
  const [goneByPath, setGoneByPath] = useState<Record<string, ActionFailure>>({});

  const mountedRef = useRef(true);
  const inspectTokenRef = useRef<Map<string, number>>(new Map());
  const dataRef = useRef<WorktreeLeftovers | null>(null);

  const bumpToken = useCallback((path: string): number => {
    const next = (inspectTokenRef.current.get(path) ?? 0) + 1;
    inspectTokenRef.current.set(path, next);
    return next;
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    const tokens = inspectTokenRef.current;
    return () => {
      mountedRef.current = false;
      tokens.clear();
    };
  }, []);

  const reconcileWithEntries = useCallback(
    (entries: readonly WorktreeLeftover[]) => {
      const byPath = new Map(entries.map((e) => [e.path, e]));
      setInspectByPath((prev) => {
        let changed = false;
        const next: Record<string, StoredInspect> = {};
        for (const [path, stored] of Object.entries(prev)) {
          const found = byPath.get(path);
          if (found && entryFingerprint(found) === stored.fingerprint) {
            next[path] = stored;
          } else {
            changed = true;
            bumpToken(path);
          }
        }
        return changed ? next : prev;
      });
      setInspectingByPath((prev) => {
        let changed = false;
        const next: Record<string, string> = {};
        for (const [path, fp] of Object.entries(prev)) {
          const found = byPath.get(path);
          if (found && entryFingerprint(found) === fp) {
            next[path] = fp;
          } else {
            changed = true;
            bumpToken(path);
          }
        }
        return changed ? next : prev;
      });
    },
    [bumpToken],
  );

  const load = useCallback(() => {
    setLoading(true);
    return api.list().then(
      (next) => {
        if (!mountedRef.current) return false;
        setLoaded(next);
        setError(null);
        setLoading(false);
        reconcileWithEntries(next.entries);
        onData?.(next);
        return true;
      },
      (e) => {
        if (!mountedRef.current) return false;
        setError(e);
        setLoading(false);
        return false;
      },
    );
  }, [api, onData, reconcileWithEntries]);

  useEffect(() => {
    if (initialData !== undefined) return;
    let cancelled = false;
    void api.list().then(
      (next) => {
        if (cancelled || !mountedRef.current) return;
        setLoaded(next);
        setError(null);
        reconcileWithEntries(next.entries);
        onData?.(next);
      },
      (e) => {
        if (!cancelled && mountedRef.current) setError(e);
      },
    );
    return () => {
      cancelled = true;
    };
  }, [api, initialData, onData, reconcileWithEntries]);

  const data = loaded ?? initialData ?? null;

  useEffect(() => {
    dataRef.current = data;
  }, [data]);

  const handleInspect = useCallback(
    (entry: WorktreeLeftover) => {
      const path = entry.path;
      if (entry.underWay || inspectingByPath[path] || removingByPath[path]) return;
      const token = bumpToken(path);
      setInspectByPath((prev) => {
        if (!(path in prev)) return prev;
        const copy = { ...prev };
        delete copy[path];
        return copy;
      });
      setInspectingByPath((prev) => ({ ...prev, [path]: entryFingerprint(entry) }));
      setActionErrorByPath((prev) => {
        if (!(path in prev)) return prev;
        const copy = { ...prev };
        delete copy[path];
        return copy;
      });
      setRemovedByPath((prev) => {
        if (!(path in prev)) return prev;
        const copy = { ...prev };
        delete copy[path];
        return copy;
      });

      void api.inspect(path).then(
        (res) => {
          if (!mountedRef.current || inspectTokenRef.current.get(path) !== token) return;
          setInspectingByPath((prev) => {
            const copy = { ...prev };
            delete copy[path];
            return copy;
          });
          const latest = dataRef.current?.entries.find((e) => e.path === path);
          if (!latest || entryFingerprint(latest) !== entryFingerprint(res.entry)) {
            const notice: ActionFailure = {
              place: latest?.place ?? entry.place,
              headline: '查看的时候这一条的状态变了，结果没有显示；请再查看一次。',
              kind: 'changed',
            };
            if (latest && latest.stillOver) {
              setActionErrorByPath((prev) => ({ ...prev, [path]: notice }));
            } else {
              setGoneByPath((prev) => ({ ...prev, [path]: notice }));
            }
            return;
          }
          setInspectByPath((prev) => ({
            ...prev,
            [path]: { entry: res.entry, report: res.report, fingerprint: entryFingerprint(res.entry) },
          }));
          const patched = patchEntryInData(dataRef.current, path, res.entry);
          if (patched) {
            setLoaded(patched);
            onData?.(patched);
          }
        },
        (err) => {
          if (!mountedRef.current || inspectTokenRef.current.get(path) !== token) return;
          setInspectingByPath((prev) => {
            const copy = { ...prev };
            delete copy[path];
            return copy;
          });
          const code = errorCodeOf(err);
          const status = errorStatusOf(err);
          const explained = explainAny(err);
          if (code === 'WORKTREE_LEFTOVER_NOT_FOUND' || status === 404) {
            setGoneByPath((prev) => ({
              ...prev,
              [path]: {
                place: entry.place,
                headline: '这一条已经不在清单里。',
                hint: '正在重新读取残留清单…',
                detail: explained,
              },
            }));
            void load().then((ok) => {
              if (!mountedRef.current) return;
              setGoneByPath((prev) => {
                const current = prev[path];
                if (!current) return prev;
                return {
                  ...prev,
                  [path]: {
                    ...current,
                    hint: ok ? '已重新读取残留清单。' : undefined,
                  },
                };
              });
            });
          } else if (code === 'WORKTREE_LEFTOVER_BUSY') {
            setActionErrorByPath((prev) => ({
              ...prev,
              [path]: {
                place: entry.place,
                headline: '这一条正在被处理，请稍后再试。',
                hint: explained.hint,
                detail: explained,
              },
            }));
          } else {
            setActionErrorByPath((prev) => ({
              ...prev,
              [path]: {
                place: entry.place,
                headline: `查看失败：${explained.reason}`,
                hint: explained.hint,
                detail: explained,
              },
            }));
          }
        },
      );
    },
    [api, bumpToken, inspectingByPath, load, onData, removingByPath],
  );

  const handleCancelInspect = useCallback(
    (path: string) => {
      bumpToken(path);
      setInspectingByPath((prev) => {
        if (!(path in prev)) return prev;
        const copy = { ...prev };
        delete copy[path];
        return copy;
      });
      setInspectByPath((prev) => {
        if (!(path in prev)) return prev;
        const copy = { ...prev };
        delete copy[path];
        return copy;
      });
      setActionErrorByPath((prev) => {
        if (!(path in prev)) return prev;
        const copy = { ...prev };
        delete copy[path];
        return copy;
      });
    },
    [bumpToken],
  );

  const handleRemove = useCallback(
    (entry: WorktreeLeftover, seen: string) => {
      const path = entry.path;
      if (removingByPath[path]) return;
      const registrationOnly = isRegistrationOnlyState(entry.state);
      bumpToken(path);
      setRemovingByPath((prev) => ({ ...prev, [path]: true }));
      setActionErrorByPath((prev) => {
        if (!(path in prev)) return prev;
        const copy = { ...prev };
        delete copy[path];
        return copy;
      });

      void api.remove(path, seen).then(
        (res) => {
          if (!mountedRef.current) return;
          setRemovingByPath((prev) => {
            const copy = { ...prev };
            delete copy[path];
            return copy;
          });
          setInspectByPath((prev) => {
            if (!(path in prev)) return prev;
            const copy = { ...prev };
            delete copy[path];
            return copy;
          });
          setRemovedByPath((prev) => ({
            ...prev,
            [path]: { place: res.entry?.place ?? entry.place, rest: res.rest, registrationOnly },
          }));
          const patched = patchEntryInData(dataRef.current, path, res.entry);
          if (patched) {
            setLoaded(patched);
            onData?.(patched);
          }
          void load();
        },
        (err) => {
          if (!mountedRef.current) return;
          setRemovingByPath((prev) => {
            const copy = { ...prev };
            delete copy[path];
            return copy;
          });
          // Any failed deletion invalidates the previous inspect report; old `seen` must never be reused.
          setInspectByPath((prev) => {
            if (!(path in prev)) return prev;
            const copy = { ...prev };
            delete copy[path];
            return copy;
          });

          const code = errorCodeOf(err);
          const status = errorStatusOf(err);
          const explained = explainAny(err);

          if (code === 'WORKTREE_LEFTOVER_NOT_REMOVED') {
            const refreshedEntry = errorEntryOf(err);
            let matchedEntry: WorktreeLeftover | null = null;
            if (refreshedEntry === null) {
              const patched = patchEntryInData(dataRef.current, path, null);
              if (patched) {
                setLoaded(patched);
                onData?.(patched);
              }
            } else if (isMatchingEntry(refreshedEntry, path)) {
              matchedEntry = refreshedEntry;
              const patched = patchEntryInData(dataRef.current, path, refreshedEntry);
              if (patched) {
                setLoaded(patched);
                onData?.(patched);
              }
            } else {
              void load();
            }
            const verbatim = errorServerMessageOf(err) ?? explained.reason;
            setActionErrorByPath((prev) => ({
              ...prev,
              [path]: {
                place: matchedEntry?.place ?? entry.place,
                headline: verbatim,
                hint: '之前的查看结果已作废；如需再删，请重新查看后再决定。',
                detail: explained,
              },
            }));
          } else if (code === 'WORKTREE_LEFTOVER_BUSY') {
            setActionErrorByPath((prev) => ({
              ...prev,
              [path]: {
                place: entry.place,
                headline: '这一条正在被处理，请稍后再试。',
                hint: explained.hint,
                detail: explained,
              },
            }));
          } else if (code === 'WORKTREE_LEFTOVER_NOT_FOUND' || status === 404) {
            setGoneByPath((prev) => ({
              ...prev,
              [path]: {
                place: entry.place,
                headline: '这一条已经不在清单里。',
                hint: '正在重新读取残留清单…',
                detail: explained,
              },
            }));
            void load().then((ok) => {
              if (!mountedRef.current) return;
              setGoneByPath((prev) => {
                const current = prev[path];
                if (!current) return prev;
                return {
                  ...prev,
                  [path]: {
                    ...current,
                    hint: ok ? '已重新读取残留清单。' : undefined,
                  },
                };
              });
            });
          } else {
            setActionErrorByPath((prev) => ({
              ...prev,
              [path]: {
                place: entry.place,
                headline: `删除失败：${explained.reason}`,
                hint: explained.hint,
                detail: explained,
              },
            }));
          }
        },
      );
    },
    [api, bumpToken, load, onData, removingByPath],
  );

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
  const removedList = Object.entries(removedByPath);
  const goneList = Object.entries(goneByPath);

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

      {removedList.map(([path, notice]) => (
        <div
          key={path}
          role="status"
          data-testid="worktree-leftover-removed-notice"
          data-path={path}
          data-icon="CheckCircle2"
          className="rounded-lg border border-ao-hairline bg-ao-canvas p-3 space-y-1"
        >
          <p className="flex items-center gap-1.5 text-ao-body font-medium text-ao-primary">
            <CheckCircle2 className="w-4 h-4 shrink-0" aria-hidden="true" />
            <span>{notice.registrationOnly ? '已清掉登记' : '已删除'}</span>
          </p>
          <p className="text-ao-body text-ao-muted break-all select-text">{notice.place}</p>
          {notice.rest && (
            <p className="text-ao-body text-ao-primary break-words" data-testid="worktree-leftover-removed-rest">
              {notice.rest}
            </p>
          )}
        </div>
      ))}

      {goneList.map(([path, failure]) => (
        <FormFailure
          key={path}
          testId="worktree-leftover-not-found-error"
          headline={`${failure.headline}（${failure.place}）`}
          hint={failure.hint}
          kind={failure.kind}
          detail={failure.detail}
        />
      ))}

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
              <li
                key={filePath}
                className="flex flex-wrap items-center justify-between gap-2"
                data-testid="worktree-leftovers-broken-file"
              >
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
            <EntryRow
              key={entry.path}
              entry={entry}
              interactive
              inspecting={Boolean(inspectingByPath[entry.path])}
              removing={Boolean(removingByPath[entry.path])}
              inspected={
                inspectByPath[entry.path]?.fingerprint === entryFingerprint(entry)
                  ? inspectByPath[entry.path]
                  : null
              }
              failure={actionErrorByPath[entry.path] ?? null}
              onInspect={handleInspect}
              onCancelInspect={handleCancelInspect}
              onRemove={handleRemove}
            />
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
              <EntryRow
                key={entry.path}
                entry={entry}
                interactive={false}
                inspecting={false}
                removing={false}
                inspected={null}
                failure={null}
                onInspect={handleInspect}
                onCancelInspect={handleCancelInspect}
                onRemove={handleRemove}
              />
            ))}
          </ul>
        </details>
      )}
    </section>
  );
}
