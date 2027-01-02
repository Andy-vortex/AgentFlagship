import { useCallback, useEffect, useId, useRef, useState } from 'react';
import {
  CircleCheck,
  CircleHelp,
  Folder,
  Loader2,
  OctagonAlert,
  RefreshCw,
  Trash2,
  TriangleAlert,
  XCircle,
  type LucideIcon,
} from 'lucide-react';
import type { LocalCopyCheck, LocalProject } from '@agent-office/shared';
import { apiClient } from '../api/client.ts';
import { explainAny } from '../api/errors.ts';
import { useLocalFolders } from '../localFolder';
import type { LocalFolderApi, RecognizeApi } from '../localFolder/api.ts';
import { REMOVE_LINES, STOPPED_TEXT, checkOf, folderName, shownPath, wasStopped } from '../localFolder/model.ts';
import { useCopyProgress } from '../localFolder/progress.ts';
import { formatSyncTime, localFolderStatus, type LocalFolderStatusKind } from '../localFolder/writeBackView.ts';
import { useOfficeStore } from '../store/useOfficeStore';
import { CheckBody, CopyAnswers, CopyFailure, CopyProgress, WAY_OUT, isHeavy, useCopyStep } from './CopyCheck.tsx';
import { Dialog } from './Dialog.tsx';
import { FormFailure } from './FormFailure.tsx';
import { RecognizeFolder } from './RecognizeFolder.tsx';
import { usePressGate } from './world/usePressGate.ts';

const PLAIN = 'h-7 px-2.5 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed';
const TEXT = 'text-ao-body leading-relaxed text-ao-secondary break-words';

const STATUS_ICONS: Record<LocalFolderStatusKind, LucideIcon> = {
  ready: CircleCheck,
  readyProblem: TriangleAlert,
  running: Loader2,
  deleting: Trash2,
  ask: CircleHelp,
  tooLarge: OctagonAlert,
  failed: XCircle,
};

interface AskedRemoval {
  project: LocalProject;
  check: LocalCopyCheck | null;
  busy: boolean;
  error: unknown;
}

function RemovalQuestion({
  asked,
  onAnswer,
  onStop,
  onClose,
}: {
  asked: AskedRemoval;
  onAnswer: (digest: string) => void;
  onStop: () => void;
  onClose: () => void;
}) {
  const { project, check, busy, error } = asked;
  const step = useCopyStep(project.id);
  return (
    <>
      <div className="min-h-0 flex-1 overflow-y-auto px-4 py-3 space-y-3" data-testid="settings-local-remove-body">
        <p className="text-ao-body font-medium text-ao-primary">
          只移除本软件另存的内部副本，不碰用户自己的文件夹。
        </p>
        <ul className="space-y-1">
          {REMOVE_LINES.map(line => (
            <li key={line} className={TEXT}>{line}</li>
          ))}
        </ul>
        <p className="text-ao-caption text-ao-secondary break-all font-mono select-text">
          <bdi>{shownPath(project.path)}</bdi>
        </p>
        {busy && <CopyProgress step={step} />}
        {!busy && check && (
          <>
            <CheckBody check={check} />
            {isHeavy(check) && <p className={TEXT}>{WAY_OUT}</p>}
          </>
        )}
        {!busy && error !== null && <CopyFailure testId="settings-local-remove-error" error={error} />}
      </div>
      <footer className="px-4 py-3 border-t border-ao-hairline">
        <CopyAnswers
          check={check}
          busy={busy}
          step={step}
          no={check ? '先不移除' : '关闭'}
          yes={check && isHeavy(check) ? '里面的东西不要了，移除副本' : '移除副本'}
          noId="settings-local-keep"
          yesId="settings-local-remove-yes"
          onNo={onClose}
          onYes={onAnswer}
          onStop={onStop}
        />
      </footer>
    </>
  );
}

function FolderRow({
  project,
  recognizeApi,
  busyId,
  said,
  onRefresh,
  onCancel,
  onReport,
  onRemove,
}: {
  project: LocalProject;
  recognizeApi: RecognizeApi;
  busyId: string | null;
  said: string;
  onRefresh: () => void;
  onCancel: () => void;
  onReport: () => void;
  onRemove: () => void;
}) {
  const [copied, setCopied] = useState(false);
  const status = localFolderStatus(project);
  const Icon = STATUS_ICONS[status.kind];
  const isRunning = status.kind === 'running';
  const isDeleting = project.status === 'DELETING';
  const rowBusy = busyId === project.id;
  const safePath = shownPath(project.path);

  return (
    <li
      data-testid="settings-local-folder-item"
      data-project-id={project.id}
      data-status={status.kind}
      data-focus-place
      className="rounded-xl border border-ao-hairline bg-ao-canvas p-3.5 space-y-2"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2 min-w-0">
          <Folder className="w-4 h-4 shrink-0 text-ao-primary" aria-hidden="true" />
          <span className="text-ao-title font-semibold text-ao-primary truncate">
            <bdi>{shownPath(folderName(project.path))}</bdi>
          </span>
        </div>
        <span
          data-testid="settings-local-status"
          className="inline-flex items-center gap-1.5 rounded-md border border-ao-hairline bg-ao-surface px-2 py-0.5 text-ao-caption font-medium text-ao-primary shrink-0"
        >
          <Icon className={`w-3.5 h-3.5 shrink-0 text-ao-primary ${status.kind === 'running' ? 'animate-spin' : ''}`} aria-hidden="true" />
          <span>{status.label}</span>
        </span>
      </div>

      <p data-testid="settings-local-path" className="text-ao-caption font-mono text-ao-secondary break-all select-text">
        <bdi>{safePath}</bdi>
      </p>

      <p data-testid="settings-local-sync-time" className="text-ao-caption text-ao-secondary">
        上次同步：{formatSyncTime(project.lastSyncAt)}
      </p>

      {status.detail && (
        <p className="text-ao-caption text-ao-secondary break-words">{status.detail}</p>
      )}

      {said && (
        <p role="status" data-testid="settings-local-said" className="text-ao-caption text-ao-primary break-words">
          {said}
        </p>
      )}

      <RecognizeFolder project={project} api={recognizeApi} />

      <div className="flex flex-wrap items-center gap-2 pt-0.5">
        {isRunning && !isDeleting ? (
          <button
            type="button"
            data-testid="settings-local-cancel"
            className={PLAIN}
            disabled={rowBusy}
            onClick={onCancel}
          >
            取消读取
          </button>
        ) : (
          <button
            type="button"
            data-testid="settings-local-refresh"
            className={PLAIN + ' inline-flex items-center gap-1'}
            disabled={rowBusy || isDeleting}
            onClick={onRefresh}
          >
            <RefreshCw className={`w-3 h-3 shrink-0 ${rowBusy ? 'animate-spin' : ''}`} aria-hidden="true" />
            <span>重新读取</span>
          </button>
        )}

        <button
          type="button"
          data-testid="settings-local-report"
          className={PLAIN}
          disabled={rowBusy || isDeleting}
          onClick={onReport}
        >
          查看导入情况
        </button>

        <button
          type="button"
          data-testid="settings-local-copy-path"
          className={PLAIN}
          onClick={() => void navigator.clipboard?.writeText(project.path).then(() => {
            setCopied(true);
            setTimeout(() => setCopied(false), 1800);
          }, () => undefined)}
        >
          {copied ? '已复制路径' : '复制路径'}
        </button>

        {/* Removal trigger stays at the far right, opposite the confirmation Yes button (L13b). */}
        <button
          type="button"
          data-testid="settings-local-remove"
          className={PLAIN + ' ml-auto'}
          disabled={rowBusy || isDeleting}
          onClick={onRemove}
        >
          移除本地副本…
        </button>
      </div>
    </li>
  );
}

/**
 * 设置 → 本地文件夹：展示所有已登记的普通文件夹项目，支持查看状态、上次同步时间、刷新及复用 L13b 确认流移除内部副本。
 */
export function LocalFoldersTab({
  api = apiClient.localProjects,
  recognizeApi = apiClient.recognizeFolder,
  initialProjects,
}: {
  api?: LocalFolderApi;
  recognizeApi?: RecognizeApi;
  initialProjects?: LocalProject[];
}) {
  const storeProjects = useLocalFolders(s => s.projects);
  const closeSettings = useOfficeStore(s => s.closeSettings);

  const [loaded, setLoaded] = useState<LocalProject[] | null>(initialProjects ?? null);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<unknown>(null);
  const [actionError, setActionError] = useState<unknown>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [asked, setAsked] = useState<AskedRemoval | null>(null);
  const [said, setSaid] = useState<{ id: string; text: string }>({ id: '', text: '' });
  const [fresh, setFresh] = useState(false);

  const box = useRef<HTMLDivElement>(null);
  const question = useRef<HTMLDivElement>(null);
  const titleId = useId();
  usePressGate(box);
  usePressGate(question);

  const fetchList = useCallback(async () => {
    if (api === apiClient.localProjects) {
      await useLocalFolders.getState().load();
      return Object.values(useLocalFolders.getState().projects);
    }
    const res = await api.list();
    return res.projects;
  }, [api]);

  const load = useCallback(async () => {
    setLoading(true);
    try {
      const next = await fetchList();
      setLoaded(next);
      setLoadError(null);
    } catch (e) {
      setLoadError(e);
    } finally {
      setLoading(false);
    }
  }, [fetchList]);

  useEffect(() => {
    if (initialProjects !== undefined) return;
    let active = true;
    void fetchList().then(
      next => { if (active) { setLoaded(next); setLoadError(null); } },
      e => { if (active) setLoadError(e); },
    );
    return () => { active = false; };
  }, [initialProjects, fetchList]);

  const list: LocalProject[] =
    api === apiClient.localProjects && initialProjects === undefined
      ? Object.values(storeProjects)
      : (loaded ?? []);

  const handleRefresh = async (project: LocalProject) => {
    setBusyId(project.id);
    setActionError(null);
    setSaid({ id: '', text: '' });
    try {
      await api.refresh(project.id);
      await load();
    } catch (e) {
      setActionError(e);
    } finally {
      setBusyId(null);
    }
  };

  const handleCancel = async (project: LocalProject) => {
    setBusyId(project.id);
    setActionError(null);
    try {
      await api.cancel(project.id);
      await load();
    } catch (e) {
      setActionError(e);
    } finally {
      setBusyId(null);
    }
  };

  const handleReport = (project: LocalProject) => {
    closeSettings();
    void useLocalFolders.getState().showReport(project);
  };

  const askRemove = (project: LocalProject) => {
    setFresh(true);
    setTimeout(() => setFresh(false), 500);
    void doRemove(project);
  };

  const doRemove = async (project: LocalProject, seen?: string) => {
    useCopyProgress.getState().forget(project.id);
    setSaid({ id: '', text: '' });
    setActionError(null);
    setAsked({ project, check: null, busy: true, error: null });
    let next: AskedRemoval | null = null;
    try {
      await api.remove(project.id, seen);
    } catch (e) {
      const check = checkOf(e);
      if (wasStopped(e)) setSaid({ id: project.id, text: STOPPED_TEXT });
      else next = { project, check, busy: false, error: check ? null : e };
    }
    setAsked(next);
    await load();
  };

  const stopRemove = (project: LocalProject) => {
    void api.cancel(project.id).catch(() => undefined);
  };

  const unread = loadError ? explainAny(loadError) : null;
  const actFailed = actionError ? explainAny(actionError) : null;

  return (
    <div ref={box} data-testid="settings-local-folders" className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p className="text-ao-body text-ao-secondary">
          普通文件夹通过本软件的内部副本协作。移除本地副本只删内部副本和撤销记录，不会动你自己的文件夹。
        </p>
        <button
          type="button"
          data-testid="settings-local-reload"
          disabled={loading}
          onClick={() => void load()}
          className={PLAIN + ' inline-flex items-center gap-1 shrink-0'}
        >
          <RefreshCw className={`w-3 h-3 shrink-0 ${loading ? 'animate-spin' : ''}`} aria-hidden="true" />
          <span>刷新列表</span>
        </button>
      </div>

      {unread && (
        <FormFailure
          testId="settings-local-load-error"
          headline={`没能读取本地文件夹列表：${unread.reason}`}
          hint={unread.hint}
          detail={unread}
        />
      )}

      {actFailed && (
        <FormFailure
          testId="settings-local-action-error"
          headline={actFailed.reason}
          hint={actFailed.hint}
          detail={actFailed}
        />
      )}

      {list.length === 0 ? (
        <div
          data-testid="settings-local-empty"
          className="rounded-xl border border-dashed border-ao-hairline bg-ao-canvas p-5 text-center space-y-1.5"
        >
          <p className="text-ao-title font-medium text-ao-primary">还没有本地文件夹项目</p>
          <p className="text-ao-body text-ao-secondary">
            点击顶栏「打开项目」选择一个非 Git 的普通文件夹，确认导入后会显示在这里。
          </p>
        </div>
      ) : (
        <ul className="space-y-2.5">
          {list.map(project => (
            <FolderRow
              key={project.id}
              project={project}
              recognizeApi={recognizeApi}
              busyId={busyId}
              said={said.id === project.id ? said.text : ''}
              onRefresh={() => void handleRefresh(project)}
              onCancel={() => void handleCancel(project)}
              onReport={() => handleReport(project)}
              onRemove={() => askRemove(project)}
            />
          ))}
        </ul>
      )}

      <Dialog
        open={asked !== null}
        portal
        reclaimFocus
        closeOnBackdrop={!fresh}
        labelledBy={titleId}
        testId="settings-local-remove-dialog"
        onClose={() => {
          if (asked?.busy) stopRemove(asked.project);
          else setAsked(null);
        }}
        className="w-full max-w-[600px] max-h-[82vh] bg-ao-surface border border-ao-hairline rounded-xl shadow-ao-modal flex flex-col overflow-hidden"
      >
        <div ref={question} className="contents">
          <header className="px-4 py-3 border-b border-ao-hairline">
            <h2 id={titleId} className="text-ao-title font-semibold text-ao-primary">
              移除本地副本？
            </h2>
          </header>
          {asked && (
            <RemovalQuestion
              asked={asked}
              onAnswer={digest => void doRemove(asked.project, digest)}
              onStop={() => stopRemove(asked.project)}
              onClose={() => setAsked(null)}
            />
          )}
        </div>
      </Dialog>
    </div>
  );
}
