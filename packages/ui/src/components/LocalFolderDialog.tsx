import React, { useEffect, useId, useState } from 'react';
import { Folder, Loader2 } from 'lucide-react';
import type { LocalProject, LocalProjectReport, UpdateLocalProjectRequest } from '@agent-office/shared';
import { explainAny } from '../api/errors.ts';
import { useLocalFolders } from '../localFolder';
import {
  ASK_TITLE, CONSENT_TITLE, askLines, canRaiseLimit, consentLines, countText, folderName, folderStep, ignoreRuleFor, leftOutSections, noteLines,
  progressShare, progressText, reportChange, sizeText, summaryText, type FolderStep,
} from '../localFolder/model.ts';
import { useOfficeStore } from '../store/useOfficeStore';
import { openExternalUrl } from '../utils/desktop';
import { Dialog } from './Dialog';

const PRIMARY = 'h-8 px-3 rounded-md text-ao-body font-medium ao-btn-primary cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed';
const PLAIN = 'h-8 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed';
const GIT_DOWNLOAD = 'https://git-scm.com/downloads';

const TITLES: Record<FolderStep, string> = {
  checking: '正在看这个文件夹…',
  unsupported: '这个文件夹不能当项目',
  noGit: '还需要一个小工具：Git',
  consent: CONSENT_TITLE,
  running: '正在准备内部副本',
  ask: ASK_TITLE,
  tooLarge: '这个文件夹太大了',
  failed: '导入没有完成',
  report: '导入情况',
};

const toggled = (list: readonly string[], item: string) => (list.includes(item) ? list.filter(x => x !== item) : [...list, item]);

/** The largest folders of the last scan, to leave out before importing again. */
function LargestFolders({ report, picked, onPick }: { report: LocalProjectReport; picked: string[]; onPick: (path: string) => void }) {
  if (!report.largestDirs.length) return null;
  return (
    <fieldset className="space-y-1" data-testid="local-folder-largest">
      <legend className="text-ao-body font-medium text-ao-primary">最占地方的文件夹（勾选后不再导入）</legend>
      {report.largestDirs.map(dir => (
        <label key={dir.path} className="flex items-center gap-2 text-ao-body text-ao-secondary cursor-pointer">
          <input type="checkbox" checked={picked.includes(dir.path)} onChange={() => onPick(dir.path)} />
          <span className="min-w-0 flex-1 break-all">{dir.path}</span>
          <span className="shrink-0 font-mono-tabular text-ao-muted">{countText(dir.files)} 个文件 · {sizeText(dir.bytes)}</span>
        </label>
      ))}
    </fieldset>
  );
}

function ReportBody({ project, report, ticked, onTick, raise, onRaise }: {
  project: LocalProject; report: LocalProjectReport; ticked: string[]; onTick: (path: string) => void; raise: boolean; onRaise: () => void;
}) {
  return (
    <div className="space-y-3" data-testid="local-folder-report">
      <p className="text-ao-body text-ao-secondary">{summaryText(report)}</p>
      {leftOutSections(report, project.include).map(({ key, title, hint, list }) => {
        // Files ticked before are no longer left out; they stay here so the tick can be taken back.
        const kept = key === 'sensitive' ? project.include.map(path => ({ path, bytes: undefined, reason: undefined })) : [];
        const items = [...kept, ...list.items.filter(i => !kept.some(k => k.path === i.path))];
        return (
          <details key={key} open={key === 'sensitive'} data-testid={`local-left-out-${key}`} className="rounded-md border border-ao-hairline p-2">
            <summary className="cursor-pointer text-ao-body text-ao-primary">{title}：{countText(list.total)} 个未纳入</summary>
            <p className="mt-1 text-ao-caption text-ao-muted">{hint}</p>
            {key === 'tooLarge' && canRaiseLimit(project, report) && (
              <label className="mt-1 flex items-center gap-2 text-ao-body text-ao-secondary cursor-pointer">
                <input type="checkbox" data-testid="local-raise-limit" checked={raise} onChange={onRaise} />
                把单个文件上限从 {sizeText(project.singleFileBytes)} 放宽到 200 MB
              </label>
            )}
            <ul className="mt-1 max-h-44 overflow-y-auto space-y-0.5">
              {items.map(item => (
                <li key={item.path} className="text-ao-body text-ao-secondary">
                  {list.include === 'tick' ? (
                    <label className="flex items-center gap-2 cursor-pointer">
                      <input type="checkbox" checked={ticked.includes(item.path)} onChange={() => onTick(item.path)} />
                      <span className="break-all">{item.path}</span>
                    </label>
                  ) : (
                    <span className="break-all">{item.path}{item.bytes === undefined ? '' : ` · ${sizeText(item.bytes)}`}{item.reason ? ` · ${item.reason}` : ''}</span>
                  )}
                </li>
              ))}
            </ul>
            {list.total > list.items.length && <p className="mt-1 text-ao-caption text-ao-muted">只列出前 {countText(list.items.length)} 个。</p>}
          </details>
        );
      })}
      {noteLines(report).map(note => (
        <details key={note.key} className="text-ao-body text-ao-secondary">
          <summary className="cursor-pointer">{note.text}</summary>
          <p className="mt-1 break-all text-ao-caption text-ao-muted">{note.paths.join('、')}</p>
        </details>
      ))}
    </div>
  );
}

/** Lines the user agrees to, exactly as hashed into the request. */
const Lines = ({ lines }: { lines: string[] }) => (
  <ul className="space-y-2">{lines.map(line => <li key={line} className="text-ao-body text-ao-secondary break-words">{line}</li>)}</ul>
);

/** Everything about one picked folder. Keyed by folder and scan, so ticks never outlive the list they were made on. */
function FolderPanel({ titleId }: { titleId: string }) {
  const flow = useLocalFolders(s => s.flow);
  const project = useLocalFolders(s => (s.flow?.projectId ? s.projects[s.flow.projectId] : undefined)) ?? null;
  const act = useLocalFolders.getState;
  const [ticked, setTicked] = useState<string[]>(project?.include ?? []);
  const [raise, setRaise] = useState(false);
  const [skip, setSkip] = useState<string[]>([]);
  if (!flow) return null;
  const step = folderStep(flow.inspection, project);
  const report = flow.report;
  const share = project ? progressShare(project) : null;
  const busy = flow.busy;
  const skipChange: UpdateLocalProjectRequest | null =
    project && skip.length ? { ignore: [...new Set([...project.ignore, ...skip.map(ignoreRuleFor)])] } : null;
  const change = project && step === 'report' ? reportChange(project, ticked, raise) : null;
  const pickDir = (path: string) => setSkip(list => toggled(list, path));
  const failure = flow.error ? explainAny(flow.error) : null;

  return (
    <>
      <header className="px-4 py-3 border-b border-ao-hairline flex items-center gap-2">
        <Folder className="w-4 h-4 shrink-0 text-ao-muted" aria-hidden="true" />
        <h2 id={titleId} className="min-w-0 truncate text-ao-title font-semibold text-ao-primary">{TITLES[step]}</h2>
      </header>
      <div className="min-h-0 flex-1 overflow-y-auto px-4 py-3 space-y-3" data-step={step} data-testid="local-folder-body">
        {step !== 'consent' && step !== 'ask' && <p className="text-ao-body text-ao-muted break-all">{project?.path ?? flow.path}</p>}
        {step === 'checking' && !failure && <Loader2 className="w-4 h-4 animate-spin text-ao-muted" aria-label="正在读取" />}
        {step === 'unsupported' && <p className="text-ao-body text-ao-secondary">{flow.inspection?.reason}</p>}
        {step === 'noGit' && (
          <p className="text-ao-body text-ao-secondary">
            {flow.inspection?.gitVersion
              ? `这台电脑上的 Git 是 ${flow.inspection.gitVersion}，版本太旧，需要 2.31 或更新的版本。`
              : '成员的改动靠 Git 来记录和核对，这台电脑上还没有找到它。它是免费的，装好后回来点「再检查一次」。'}
          </p>
        )}
        {step === 'consent' && flow.inspection && <Lines lines={consentLines(flow.path, flow.inspection.dataDir)} />}
        {step === 'running' && project && (
          <div className="space-y-2">
            <p role="status" data-testid="local-folder-progress" className="text-ao-body text-ao-secondary">{progressText(project)}</p>
            <div role="progressbar" aria-label="导入进度" aria-valuemin={0} aria-valuemax={100} aria-valuenow={share === null ? undefined : Math.round(share * 100)}
              className="h-1.5 rounded-full bg-ao-hover overflow-hidden">
              <div className={'h-full rounded-full bg-ao-accent-dot ' + (share === null ? 'w-1/3 ao-breathe' : '')} style={share === null ? undefined : { width: `${share * 100}%` }} />
            </div>
            <p className="text-ao-caption text-ao-muted">可以先收起这个窗口，做完会再告诉你。你的文件夹只会被读取。</p>
          </div>
        )}
        {step === 'ask' && project && <Lines lines={askLines(project)} />}
        {step === 'tooLarge' && <p className="text-ao-body text-ao-secondary">最多能导入 2 万个文件、共 2 GB。把用不着的大文件夹勾选出来，再重新导入。</p>}
        {step === 'failed' && <p className="text-ao-body text-ao-secondary">{project?.problem?.message}</p>}
        {step === 'report' && project?.problem && (
          <p role="alert" className="text-ao-body text-amber-700 dark:text-amber-300">上次刷新没有成功：{project.problem.message}。副本里还是之前的内容。</p>
        )}
        {(step === 'ask' || step === 'tooLarge') && report && <LargestFolders report={report} picked={skip} onPick={pickDir} />}
        {step === 'report' && project && report && (
          <ReportBody project={project} report={report} ticked={ticked} onTick={path => setTicked(list => toggled(list, path))} raise={raise} onRaise={() => setRaise(on => !on)} />
        )}
        {step === 'report' && !report && !busy && <p className="text-ao-body text-ao-muted">还没有导入记录，点「刷新副本」会重新读取。</p>}
        {failure && <p role="alert" data-testid="local-folder-error" className="text-ao-body text-red-600 dark:text-red-400">{failure.reason}。{failure.hint}</p>}
      </div>
      <footer className="px-4 py-3 border-t border-ao-hairline flex flex-wrap items-center justify-end gap-2">
        {step === 'checking' && failure && <button type="button" className={PRIMARY} disabled={busy} onClick={() => void act().recheck()}>再试一次</button>}
        {step === 'noGit' && <>
          <button type="button" className={PLAIN} onClick={() => void openExternalUrl(GIT_DOWNLOAD)}>去下载 Git</button>
          <button type="button" className={PRIMARY} disabled={busy} onClick={() => void act().recheck()}>再检查一次</button>
        </>}
        {step === 'consent' && <button type="button" data-testid="local-folder-agree" className={PRIMARY} disabled={busy} onClick={() => void act().agree()}>开始导入</button>}
        {step === 'running' && <button type="button" data-testid="local-folder-cancel" className={PLAIN} disabled={busy} onClick={() => void act().cancel()}>取消导入</button>}
        {step === 'ask' && (skipChange
          ? <button type="button" className={PRIMARY} disabled={busy} onClick={() => void act().again(skipChange)}>去掉勾选的，重新导入</button>
          : <button type="button" data-testid="local-folder-answer" className={PRIMARY} disabled={busy} onClick={() => void act().answer()}>仍然导入</button>)}
        {step === 'tooLarge' && <button type="button" data-testid="local-folder-again" className={PRIMARY} disabled={busy || !skipChange} onClick={() => void act().again(skipChange)}>重新导入</button>}
        {step === 'failed' && <button type="button" data-testid="local-folder-again" className={PRIMARY} disabled={busy} onClick={() => void act().again()}>重新导入</button>}
        {project && !project.hasCopy && ['ask', 'tooLarge', 'failed'].includes(step) &&
          <button type="button" data-testid="local-folder-give-up" className={PLAIN} disabled={busy} onClick={() => void act().giveUp()}>先不导入</button>}
        {project?.hasCopy && step === 'ask' && <button type="button" className={PLAIN} disabled={busy} onClick={() => void act().keepOld()}>先不刷新</button>}
        {step === 'report' && <>
          <button type="button" data-testid="local-folder-refresh" className={change ? PRIMARY : PLAIN} disabled={busy} onClick={() => void act().again(change)}>
            {change ? '按勾选更新副本' : '刷新副本'}
          </button>
          <button type="button" data-testid="local-folder-open" className={change ? PLAIN : PRIMARY} disabled={busy} onClick={() => void act().open()}>打开项目</button>
        </>}
        <button type="button" data-testid="local-folder-close" className={PLAIN} onClick={() => act().close()}>{step === 'running' ? '收起' : step === 'consent' ? '取消' : '关闭'}</button>
      </footer>
    </>
  );
}

/** Mounted once in App: the panel for a picked folder, and the project list kept fresh across reconnects. */
export const LocalFolderDialog: React.FC = () => {
  const titleId = useId();
  const flow = useLocalFolders(s => s.flow);
  const connected = useOfficeStore(s => s.wsStatus === 'connected');
  useEffect(() => {
    // Without the list only the tab icons are missing; the next reconnect tries again.
    if (connected) void useLocalFolders.getState().load().catch(() => {});
  }, [connected]);
  return (
    <Dialog
      open={Boolean(flow && !flow.hidden)}
      onClose={() => useLocalFolders.getState().close()}
      closeOnBackdrop={false}
      labelledBy={titleId}
      testId="local-folder-dialog"
      reclaimFocus
      className="w-full max-w-[600px] max-h-[82vh] bg-ao-surface border border-ao-hairline rounded-xl shadow-ao-modal flex flex-col overflow-hidden"
    >
      <FolderPanel key={`${flow?.path}|${flow?.projectId}|${flow?.report?.scannedAt}`} titleId={titleId} />
    </Dialog>
  );
};

/** In the title bar while an import goes on with its panel put away. */
export const LocalImportPill: React.FC = () => {
  const flow = useLocalFolders(s => s.flow);
  if (!flow?.hidden) return null;
  return (
    <button type="button" data-testid="local-import-pill" onClick={() => useLocalFolders.getState().show()}
      className="ao-no-drag h-7 px-2 rounded-md flex items-center gap-1 text-ao-body text-ao-muted hover:text-ao-primary ao-btn-quiet cursor-pointer shrink-0">
      <Loader2 className="w-3.5 h-3.5 animate-spin" aria-hidden="true" />
      <span className="max-w-40 truncate">正在导入「{folderName(flow.path)}」</span>
    </button>
  );
};
