import React, { useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { agreesTo, useGuardCooling, whyNot, type NotMeant } from './pressOrigin.ts';
import { ArrowDown, CircleCheck, CircleHelp, Folder, Loader2, TriangleAlert } from 'lucide-react';
import type { LocalProject, LocalProjectDetail, LocalProjectReport, UpdateLocalProjectRequest } from '@agent-office/shared';
import { explainAny } from '../api/errors.ts';
import { useLocalFolders } from '../localFolder';
import {
  ASK_TITLE, CONSENT_BELOW, CONSENT_TITLE, CONSENT_UNREAD, FOLDER_BACK_TEXT, GIT_SILENT_TITLE, OLD_CONTENT_HINT, OLD_CONTENT_LINES, OLD_CONTENT_TITLE, REMOVE_LINES, REMOVE_TITLE, SINGLE_FILE_CEILING, STOPPED_TEXT, askLines, awayLabel, awayState, awayText, canRaiseLimit, consentLines, countText, folderAwayText, folderName, folderStep, gitSilentLines, ignoreRuleFor, ignoredSection, leftAfter, leftOutSections,
  listNote, mayHaveOldContent, noteLines, phaseText, problemText, progressShare, progressText, remainingText, reportChange, ruleText, setAsideText, shownPath, sizeText, skippedNames, summaryText, tooLargeText, volumeWarnings, wholePath,
  type FolderStep,
} from '../localFolder/model.ts';
import { useOfficeStore } from '../store/useOfficeStore';
import { getDesktopPlatform, isElectronDesktop, pickWorkspaceDirectory } from '../utils/desktop';
import { CheckBody, CopyAnswers, CopyFailure, CopyProgress, WAY_OUT, isHeavy, useCopyStep } from './CopyCheck.tsx';
import { Dialog } from './Dialog';
import { FormFailure } from './FormFailure';
import { GitInstallGuide } from './GitInstallGuide';
import { gitGuideSystem, gitInstallGuide } from './gitGuideText.ts';
import { useSeenToEnd } from './useSeenToEnd.ts';
import { usePressGate } from './world/usePressGate.ts';
import { GUARD_COOLING_CLASS, GuardLabel } from './GuardLabel.tsx';
import { oneClickPerBurst } from './oneClick.ts';
import { useSecondPress } from './secondPress.ts';

const PRIMARY = 'h-8 px-3 rounded-md text-ao-body font-medium ao-btn-primary cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed';
const PLAIN = 'h-8 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed';
const WARNING = 'text-ao-body text-amber-700 dark:text-amber-300';
const ROW = 'flex items-start gap-2 py-0.5 text-ao-body text-ao-secondary cursor-pointer';
const BOX = 'mt-[3px] h-3.5 w-3.5 shrink-0 cursor-pointer accent-[var(--ao-accent)]';

const TITLES: Record<Exclude<FolderStep, 'noGit'>, string> = {
  checking: '正在看这个文件夹…',
  unsupported: '这个文件夹不能当项目',
  gitSilent: GIT_SILENT_TITLE,
  consent: CONSENT_TITLE,
  running: '正在读取这个文件夹',
  ask: ASK_TITLE,
  tooLarge: '这个文件夹太大了',
  failed: '导入没有完成',
  report: '导入情况',
};

const toggled = (list: readonly string[], item: string) => (list.includes(item) ? list.filter(x => x !== item) : [...list, item]);

// The height ends in the middle of a row, so that a longer list is seen to go on.
const LIST = 'mt-1 max-h-[190px] overflow-y-auto space-y-0.5';
const ListNote = ({ shown, total }: { shown: number; total: number }) => {
  const text = listNote(shown, total);
  return text ? <p className="mt-1 text-ao-caption text-ao-muted">{text}</p> : null;
};

/** Leaving something out does not take it out of the history: what is so, and what the user can do about it now. */
const OldContent = () => (
  <section data-testid="local-old-content" className="rounded-md border border-ao-hairline p-2">
    <h3 className="text-ao-body font-medium text-ao-primary">{OLD_CONTENT_TITLE}</h3>
    {OLD_CONTENT_LINES.map(line => <p key={line} className="mt-1 text-ao-caption text-ao-secondary">{line}</p>)}
  </section>
);

/** The largest folders of the last scan, to leave out before importing again. */
function LargestFolders({ report, picked, onPick }: { report: LocalProjectReport; picked: string[]; onPick: (path: string) => void }) {
  if (!report.largestDirs.length) return <p className="text-ao-body text-ao-secondary">文件都直接放在最外层，没有可以单独去掉的子文件夹。把用不着的文件移到别处，再重新读取。</p>;
  return (
    <fieldset className="space-y-1" data-testid="local-folder-largest">
      <legend className="text-ao-body font-medium text-ao-primary">最占地方的文件夹：勾一下就加入忽略，不再导入</legend>
      {report.largestDirs.map(dir => (
        <label key={dir.path} className={ROW}>
          <input type="checkbox" className={BOX} checked={picked.includes(dir.path)} onChange={() => onPick(dir.path)} />
          <span className="min-w-0 flex-1 break-all">{wholePath(dir.path)}</span>
          <span className="shrink-0 font-mono-tabular text-ao-muted">{countText(dir.files)} 个文件 · {sizeText(dir.bytes)}</span>
        </label>
      ))}
      <p role="status" data-testid="local-folder-left-after" className="text-ao-body text-ao-primary">{leftAfter(report, picked)}</p>
    </fieldset>
  );
}

function ReportBody({ project, report, defaultRules, ticked, onTick, raise, onRaise, restored, onRestore }: {
  project: LocalProject; report: LocalProjectReport; defaultRules: LocalProjectDetail['defaultRules']; ticked: string[]; onTick: (path: string) => void; raise: boolean; onRaise: () => void;
  restored: string[]; onRestore: (rule: string) => void;
}) {
  const ignored = ignoredSection(report);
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
              <label className={'mt-1 ' + ROW}>
                <input type="checkbox" className={BOX} data-testid="local-raise-limit" checked={raise} onChange={onRaise} />
                把单个文件上限从 {sizeText(project.singleFileBytes)} 放宽到 {sizeText(SINGLE_FILE_CEILING)}
              </label>
            )}
            <ul className={LIST}>
              {items.map(item => (
                <li key={item.path} className="text-ao-body text-ao-secondary">
                  {list.include === 'tick' ? (
                    <label className={ROW}>
                      <input type="checkbox" className={BOX} checked={ticked.includes(item.path)} onChange={() => onTick(item.path)} />
                      <span className="break-all">{wholePath(item.path)}</span>
                    </label>
                  ) : (
                    <span className="break-all"><bdi>{shownPath(item.path)}</bdi>{item.bytes === undefined ? '' : ` · ${sizeText(item.bytes)}`}{item.reason ? ` · ${item.reason}` : ''}</span>
                  )}
                </li>
              ))}
            </ul>
            <ListNote shown={items.length} total={items.length + list.total - list.items.length} />
          </details>
        );
      })}
      {project.ignore.length > 0 && (
        <details data-testid="local-ignored" className="rounded-md border border-ao-hairline p-2">
          <summary className="cursor-pointer text-ao-body text-ao-primary">你加入忽略的：{countText(project.ignore.length)} 项</summary>
          <p className="mt-1 text-ao-caption text-ao-muted">取消勾选，下次读取时就会重新导入。{OLD_CONTENT_HINT}</p>
          <ul className={LIST}>
            {project.ignore.map(rule => (
              <li key={rule}>
                <label className={ROW}>
                  <input type="checkbox" className={BOX} checked={!restored.includes(rule)} onChange={() => onRestore(rule)} />
                  <span className="break-all">{wholePath(ruleText(rule))}</span>
                </label>
              </li>
            ))}
          </ul>
          <ListNote shown={project.ignore.length} total={project.ignore.length} />
        </details>
      )}
      {ignored && (
        <details data-testid="local-ignored-folders" className="rounded-md border border-ao-hairline p-2">
          <summary className="cursor-pointer text-ao-body text-ao-primary">{ignored.title}</summary>
          <p className="mt-1 text-ao-caption text-ao-muted">{ignored.hint}</p>
          {ignored.list && <>
            <ul className={LIST}>
              {ignored.list.items.map(({ path }) => <li key={path} className="text-ao-body text-ao-secondary break-all"><bdi>{shownPath(path)}</bdi></li>)}
            </ul>
            <ListNote shown={ignored.list.items.length} total={ignored.list.total} />
          </>}
        </details>
      )}
      {report.ignored > 0 && defaultRules.length > 0 && (
        <details data-testid="local-skipped-names" className="rounded-md border border-ao-hairline p-2">
          <summary className="cursor-pointer text-ao-body text-ao-primary">按名字跳过的有哪些</summary>
          <p className="mt-1 text-ao-caption text-ao-muted">叫下面这些名字的文件夹和文件会整个跳过，不导入。{OLD_CONTENT_HINT}如果你自己的资料正好用了这样的名字，改个名字再重新读取。文件夹里 .gitignore 写明的和你加入忽略的也会跳过。</p>
          <p className="mt-1 break-words text-ao-body text-ao-secondary">{skippedNames(defaultRules, project.disabledRules).join('、')}</p>
        </details>
      )}
      {noteLines(report).map(note => (
        <details key={note.key} className="text-ao-body text-ao-secondary">
          <summary className="cursor-pointer">{note.text}</summary>
          <p className="mt-1 break-all text-ao-caption text-ao-muted">{note.paths.map(shownPath).join('、')}</p>
        </details>
      ))}
      {mayHaveOldContent(project, report) && <OldContent />}
    </div>
  );
}

/** Lines the user agrees to, exactly as hashed into the request: white space stays as it is in a folder's name. */
const Lines = ({ lines }: { lines: string[] }) => (
  <ul className="space-y-2">{lines.map(line => <li key={line} className="text-ao-body text-ao-secondary break-words whitespace-pre-wrap">{line}</li>)}</ul>
);

/** Guarded import/re-import button inside FolderPanel, and the one of RecognizeFolder: pressOrigin + secondPress + non-color cooling cue. */
export function GuardedImportButton({
  guardName,
  showing,
  label,
  testId,
  className,
  disabled,
  ariaDescribedBy,
  onAgree,
  onNotMeant,
}: {
  guardName: string;
  showing: string;
  label: string;
  testId?: string;
  className: string;
  disabled: boolean;
  ariaDescribedBy?: string;
  onAgree: () => void;
  onNotMeant: (why: NotMeant) => void;
}) {
  const cooling = useGuardCooling(guardName);
  const onChanged = useCallback(() => {}, []);
  const second = useSecondPress<string>([showing], onChanged);
  const showCooling = cooling && !disabled;
  return (
    <>
      <button
        type="button"
        data-testid={testId}
        disabled={disabled}
        aria-disabled={disabled || cooling || undefined}
        aria-describedby={ariaDescribedBy}
        {...agreesTo(
          guardName,
          (waited) => {
            if (disabled) return false;
            if (!waited || second.press(showing, guardName, false, waited) !== 'agree') {
              onNotMeant('just-changed');
              return false;
            }
            onAgree();
            return true;
          },
          onNotMeant,
        )}
        className={`${className}${showCooling ? ` ${GUARD_COOLING_CLASS}` : ''}`}
      >
        {label}
      </button>
      <span data-seen-count="" className="w-full flex justify-end text-ao-caption text-ao-muted order-last">
        <GuardLabel label="" cooling={showCooling} />
      </span>
    </>
  );
}

/** Everything about one picked folder. Keyed by folder and project. */
function FolderPanel({ titleId, title }: { titleId: string; title: RefObject<HTMLHeadingElement> }) {
  const flow = useLocalFolders(s => s.flow);
  const project = useLocalFolders(s => (s.flow?.projectId ? s.projects[s.flow.projectId] : undefined)) ?? null;
  const heardAt = useLocalFolders(s => s.heardAt);
  const act = useLocalFolders.getState;
  const copyStep = useCopyStep(flow?.projectId ?? undefined);
  const [ticked, setTicked] = useState<string[]>(project?.include ?? []);
  const [raise, setRaise] = useState(false);
  const [skip, setSkip] = useState<string[]>([]);
  const [restored, setRestored] = useState<string[]>([]);
  /** The question whether to remove the project is open. */
  const [removing, setRemoving] = useState(false);
  const [notTaken, setNotTaken] = useState('');
  // Ticks never outlive the list they were made on. The panel itself stays: the button with the focus is not put in anew.
  const scannedAt = flow?.report?.scannedAt;
  const [scan, setScan] = useState(scannedAt);
  if (scan !== scannedAt) {
    setScan(scannedAt);
    setTicked(project?.include ?? []);
    setRaise(false);
    setSkip([]);
    setRestored([]);
  }
  const step = folderStep(flow?.inspection ?? null, project);
  const [lastStep, setLastStep] = useState(step);
  if (lastStep !== step) {
    setLastStep(step);
    setNotTaken('');
  }
  // The control that had the focus went away with the last step: on to the new title, never to a button
  // that agrees to something. Focus that is anywhere else stays there.
  useLayoutEffect(() => {
    const active = document.activeElement;
    if (!active || active === document.body || active === title.current?.closest('[role="dialog"]')) title.current?.focus({ preventScroll: true });
  }, [step, removing, title]);
  const body = useRef<HTMLDivElement>(null);
  const whyOff = useId();
  const consent = step === 'consent' && flow?.inspection ? consentLines(flow.path, flow.inspection.dataDir, flow.inspection.volume) : null;
  // Only the consent asks to be read to its end: nobody agrees to lines that were never in sight.
  const { below, seen } = useSeenToEnd(body, consent && consent.join('\n'), flow?.error);
  if (!flow) return null;
  const report = flow.report;
  const share = project ? progressShare(project) : null;
  const busy = flow.busy;
  const skipChange: UpdateLocalProjectRequest | null =
    project && skip.length ? { ignore: [...new Set([...project.ignore, ...skip.map(ignoreRuleFor)])] } : null;
  const change = project && step === 'report' ? reportChange(project, ticked, raise, restored) : null;
  const pickDir = (path: string) => setSkip(list => toggled(list, path));
  const failure = flow.error ? explainAny(flow.error) : null;
  const warnings = ['ask', 'tooLarge', 'failed', 'report'].includes(step) ? volumeWarnings(flow.volume) : [];
  // The folder became a Git project meanwhile: checked again, it opens as one.
  const nowGit = project?.problem?.code === 'LOCAL_FOLDER_IS_GIT';
  const deleting = project?.status === 'DELETING';
  const settled = step === 'failed' || step === 'report';
  const goneText = settled ? folderAwayText(flow.folder) : '';
  // Both are a removal that stopped on its way: before the first file went, or after.
  const halfDeleted = project?.problem?.code === 'LOCAL_PROJECT_DELETE_FAILED' || project?.problem?.code === 'LOCAL_PROJECT_REMOVAL_STOPPED';
  const missing = project?.problem?.code === 'LOCAL_FOLDER_MISSING';
  // Told by the last reading, and no longer so.
  const back = missing && flow.folder?.state === 'there';
  const canRemove = settled && (halfDeleted || (step === 'report' && ((missing && !back) || goneText !== '')));
  // A folder that was never imported has none to remove, unless something of it was found after all.
  const asksRemoval = ((settled || deleting) && removing) || Boolean(flow.check);
  /** Also of what an earlier yes left of the copy: that one is over. */
  const askRemoval = () => { setRemoving(true); void act().remove(); };
  if (removing && flow.stopped) setRemoving(false);
  const pickNew = async () => {
    const dir = await pickWorkspaceDirectory();
    if (dir) await act().pick(dir);
  };
  const system = gitGuideSystem(getDesktopPlatform(), navigator.platform);
  const gitVersion = flow.inspection?.gitVersion ?? null;

  return (
    <>
      <header className="px-4 py-3 border-b border-ao-hairline flex items-center gap-2">
        <Folder className="w-4 h-4 shrink-0 text-ao-muted" aria-hidden="true" />
        <h2 id={titleId} ref={title} tabIndex={-1} className="min-w-0 truncate rounded-sm text-ao-title font-semibold text-ao-primary">{asksRemoval ? REMOVE_TITLE : deleting ? '正在删除' : step === 'checking' && failure ? '没能读取这个文件夹' : step === 'noGit' ? gitInstallGuide(system, gitVersion).title : TITLES[step]}</h2>
      </header>
      {/* The consent can be reached by Tab, so that the keyboard scrolls it. */}
      <div ref={body} className="min-h-0 flex-1 overflow-y-auto px-4 py-3 space-y-3 focus-visible:-outline-offset-2" data-step={step} data-testid="local-folder-body"
        {...(consent && { tabIndex: 0, role: 'group', 'aria-label': '要同意的内容', 'aria-describedby': seen ? undefined : whyOff })}>
        {step !== 'consent' && step !== 'ask' && <p className="text-ao-body text-ao-muted break-all">{project?.path ?? flow.path}</p>}
        {step === 'checking' && !failure && <Loader2 className="w-4 h-4 animate-spin text-ao-muted" aria-label="正在读取" />}
        {step === 'unsupported' && <p className="text-ao-body text-ao-secondary">{flow.inspection?.reason}</p>}
        {step === 'noGit' && (
          <GitInstallGuide system={system} foundVersion={gitVersion} checking={busy} onRecheck={() => void act().recheck()} />
        )}
        {step === 'gitSilent' && flow.inspection && (
          <div data-testid="git-silent" className="flex items-start gap-2">
            <CircleHelp className="w-4 h-4 mt-0.5 shrink-0 text-ao-muted" aria-hidden="true" />
            <div className="min-w-0 space-y-2">
              {gitSilentLines(flow.inspection).map(line => <p key={line} className="text-ao-body text-ao-secondary break-words">{line}</p>)}
            </div>
          </div>
        )}
        {consent && <Lines lines={consent} />}
        {!asksRemoval && deleting && <CopyProgress step={copyStep} />}
        {step === 'running' && !deleting && project && (
          <div className="space-y-2">
            <p role="status" className="sr-only">{phaseText(project)}</p>
            <p data-testid="local-folder-progress" className="text-ao-body text-ao-secondary">{[progressText(project), remainingText(project, heardAt)].filter(Boolean).join(' · ')}</p>
            <div role="progressbar" aria-label="进度" aria-valuetext={progressText(project)} aria-valuemin={0} aria-valuemax={100} aria-valuenow={share === null ? undefined : Math.round(share * 100)}
              className="h-1.5 rounded-full bg-ao-hover overflow-hidden">
              <div className={'h-full rounded-full bg-ao-accent-dot ' + (share === null ? 'w-1/3 ao-breathe' : '')} style={share === null ? undefined : { width: `${share * 100}%` }} />
            </div>
            <p className="text-ao-caption text-ao-muted">可以先收起这个窗口，有结果时窗口最上面会提醒你。你的文件夹只会被读取，不会改动。</p>
          </div>
        )}
        {step === 'ask' && project && <Lines lines={askLines(project)} />}
        {step === 'tooLarge' && <>
          <p className="text-ao-body text-ao-secondary">{tooLargeText(report)}</p>
          {project?.hasCopy && <p className="text-ao-body text-ao-secondary">之前导入的内容还在，成员看到的是上一次的。</p>}
        </>}
        {asksRemoval && <div data-testid="local-folder-remove-lines" className="space-y-3">
          <Lines lines={REMOVE_LINES} />
          {busy && <CopyProgress step={copyStep} />}
          {!busy && flow.check && <>
            <CheckBody check={flow.check} />
            {isHeavy(flow.check) && <p className="text-ao-body text-ao-muted break-words">{WAY_OUT}</p>}
          </>}
        </div>}
        {!asksRemoval && flow.stopped && <p role="status" data-testid="local-folder-stopped" className="text-ao-body text-ao-secondary">{STOPPED_TEXT}</p>}
        {!asksRemoval && goneText && (
          <p role="alert" data-testid="local-folder-away" data-state={flow.folder?.state} className={WARNING + ' flex items-start gap-2'}>
            <TriangleAlert className="mt-0.5 w-4 h-4 shrink-0" aria-hidden="true" />
            <span className="min-w-0">{goneText}{step === 'report' && !halfDeleted && '成员看到的还是之前的内容。'}</span>
          </p>
        )}
        {/* What was wrong the last time is told by the line above already, when it is about the same. */}
        {!asksRemoval && step === 'failed' && project?.problem && !(missing && goneText) && <p className="text-ao-body text-ao-secondary">{back ? FOLDER_BACK_TEXT : problemText(project.problem)}</p>}
        {!asksRemoval && step === 'report' && project?.problem && !(missing && goneText) && (
          <p role="alert" data-testid="local-folder-problem" className={WARNING + ' flex items-start gap-2'}>
            <TriangleAlert className="mt-0.5 w-4 h-4 shrink-0" aria-hidden="true" />
            <span className="min-w-0 break-words">{back ? FOLDER_BACK_TEXT : problemText(project.problem)}{!halfDeleted && !goneText && '成员看到的还是之前的内容。'}</span>
          </p>
        )}
        {!asksRemoval && settled && (flow.setAside ?? []).map(one => (
          <div key={one.path} data-testid="local-set-aside" className={WARNING + ' flex items-start gap-2'}>
            <TriangleAlert className="mt-0.5 w-4 h-4 shrink-0" aria-hidden="true" />
            <div className="min-w-0 break-words">{setAsideText(one)}<p className="mt-0.5 break-all font-mono text-ao-caption text-ao-secondary select-text">{one.path}</p></div>
          </div>
        ))}
        {warnings.map(line => <p key={line} role="alert" className={WARNING}>{line}</p>)}
        {(step === 'ask' || step === 'tooLarge') && report && <LargestFolders report={report} picked={skip} onPick={pickDir} />}
        {(step === 'ask' || step === 'tooLarge') && project?.hasCopy && <OldContent />}
        {step === 'report' && !asksRemoval && project && report && (
          <ReportBody project={project} report={report} defaultRules={flow.defaultRules} ticked={ticked} onTick={path => setTicked(list => toggled(list, path))} raise={raise} onRaise={() => setRaise(on => !on)}
            restored={restored} onRestore={rule => setRestored(list => toggled(list, rule))} />
        )}
        {step === 'report' && !asksRemoval && !report && !busy && <p className="text-ao-body text-ao-muted">没有上次的导入记录，点「重新读取文件夹」会再读一次。</p>}
        {failure && asksRemoval && <CopyFailure testId="local-folder-error" error={flow.error} />}
        {failure && !asksRemoval && <FormFailure testId="local-folder-error" detail={failure} headline={`${failure.reason}。`} hint={failure.hint} />}
      </div>
      {asksRemoval ? (
        <footer className="px-4 py-3 border-t border-ao-hairline">
          <CopyAnswers check={flow.check} busy={busy} step={copyStep} no="不移除" yes={flow.check && isHeavy(flow.check) ? '里面的东西不要了，移除' : '移除'} noId="local-folder-keep" yesId="local-folder-remove-yes"
            onNo={() => { setRemoving(false); act().keep(); }} onYes={digest => void act().remove(digest)} onStop={() => void act().stopRemoving()}
            more={failure && !flow.check ? <button type="button" data-testid="local-folder-check-again" className={PLAIN} disabled={busy} onClick={() => void act().remove()}>再查一次</button> : null} />
        </footer>
      ) : (
      <footer data-focus-place {...oneClickPerBurst} className="px-4 py-3 border-t border-ao-hairline flex flex-wrap items-center justify-end gap-2">
        {notTaken && <p role="alert" data-testid="local-folder-not-meant" className="w-full text-ao-caption text-red-600 dark:text-red-400">{notTaken}</p>}
        {/* It takes the room that is left and no line of its own: coming and going, it does not change what fits above. */}
        {consent && (
          <p id={whyOff} role="status" data-testid="local-folder-below" className="min-w-0 flex-1 flex items-center gap-1.5 text-ao-caption text-ao-secondary">
            {below && <><ArrowDown className="w-4 h-4 shrink-0" aria-hidden="true" /><span>{CONSENT_BELOW}{!seen && CONSENT_UNREAD}</span></>}
          </p>
        )}
        {/* What says no comes first: the Tab key passes it on the way to anything that agrees. */}
        <button type="button" data-testid="local-folder-close" className={PLAIN} onClick={() => act().close()}>{step === 'running' ? '收起' : step === 'consent' ? '取消' : '关闭'}</button>
        {project && !project.hasCopy && ['ask', 'tooLarge', 'failed'].includes(step) && !halfDeleted &&
          <button type="button" data-testid="local-folder-give-up" className={PLAIN} disabled={busy} onClick={() => void act().giveUp()}>先不导入</button>}
        {settled && goneText && isElectronDesktop() && <button type="button" data-testid="local-folder-elsewhere" className={PLAIN} disabled={busy} onClick={() => void pickNew()}>重新指定位置</button>}
        {project?.hasCopy && step === 'ask' && <button type="button" className={PLAIN} disabled={busy} onClick={() => void act().keepOld()}>先不刷新</button>}
        {step === 'checking' && failure && <button type="button" className={PRIMARY} disabled={busy} onClick={() => void act().recheck()}>再试一次</button>}
        {step === 'gitSilent' && <button type="button" data-testid="git-ask-again" className={PRIMARY} disabled={busy} onClick={() => void act().recheck()}>{busy ? '正在检测…' : '再试一次'}</button>}
        {step === 'consent' && (
          <GuardedImportButton
            guardName={`local-folder-agree ${flow.path}`}
            showing={`consent:${flow.path}:${consent?.join('\n') ?? ''}`}
            label="开始导入"
            testId="local-folder-agree"
            className={PRIMARY}
            disabled={busy || !seen}
            ariaDescribedBy={seen ? undefined : whyOff}
            onAgree={() => { setNotTaken(''); void act().agree(); }}
            onNotMeant={(why) => setNotTaken(whyNot(why, '没有导入', '导入说明', '开始导入', 'import'))}
          />
        )}
        {step === 'running' && !deleting && <button type="button" data-testid="local-folder-cancel" className={PLAIN} disabled={busy} onClick={() => void act().cancel()}>{project?.hasCopy ? '取消这次读取' : '取消导入'}</button>}
        {step === 'ask' && (skipChange
          ? (
            <GuardedImportButton
              key="skip"
              guardName={`local-folder-ask-skip ${project?.id ?? flow.path}`}
              showing={`ask-skip:${project?.id ?? flow.path}:${skip.join(',')}`}
              label="去掉勾选的，重新导入"
              className={PRIMARY}
              disabled={busy}
              onAgree={() => { setNotTaken(''); void act().again(skipChange); }}
              onNotMeant={(why) => setNotTaken(whyNot(why, '没有导入', '文件夹大小说明', '去掉勾选的，重新导入', 'import'))}
            />
          )
          : (
            <GuardedImportButton
              key="answer"
              guardName={`local-folder-answer ${project?.id ?? flow.path}`}
              showing={`ask-answer:${project?.id ?? flow.path}`}
              label="仍然导入"
              testId="local-folder-answer"
              className={PRIMARY}
              disabled={busy}
              onAgree={() => { setNotTaken(''); void act().answer(); }}
              onNotMeant={(why) => setNotTaken(whyNot(why, '没有导入', '文件夹大小说明', '仍然导入', 'import'))}
            />
          ))}
        {step === 'tooLarge' && (
          <GuardedImportButton
            guardName={`local-folder-too-large ${project?.id ?? flow.path}`}
            showing={`tooLarge:${project?.id ?? flow.path}:${skip.join(',')}`}
            label={skipChange ? '去掉勾选的，重新导入' : '重新读取'}
            testId="local-folder-again"
            className={PRIMARY}
            disabled={busy}
            onAgree={() => { setNotTaken(''); void act().again(skipChange); }}
            onNotMeant={(why) => setNotTaken(whyNot(why, '没有导入', '文件夹说明', skipChange ? '去掉勾选的，重新导入' : '重新读取', 'import'))}
          />
        )}
        {nowGit && (step === 'failed' || step === 'report') && <button type="button" className={PRIMARY} disabled={busy} onClick={() => void act().recheck()}>按 Git 项目打开</button>}
        {step === 'failed' && !nowGit && (
          <GuardedImportButton
            guardName={`local-folder-failed-again ${project?.id ?? flow.path}`}
            showing={`failed:${project?.id ?? flow.path}`}
            label="重新导入"
            testId="local-folder-again"
            className={PRIMARY}
            disabled={busy}
            onAgree={() => { setNotTaken(''); void act().again(); }}
            onNotMeant={(why) => setNotTaken(whyNot(why, '没有导入', '文件夹说明', '重新导入', 'import'))}
          />
        )}
        {step === 'report' && <>
          <GuardedImportButton
            guardName={`local-folder-refresh ${project?.id ?? flow.path}`}
            showing={`report:${project?.id ?? flow.path}:${scannedAt ?? 0}:${JSON.stringify(change ?? null)}`}
            label={change ? '按勾选重新导入' : '重新读取文件夹'}
            testId="local-folder-refresh"
            className={change ? PRIMARY : PLAIN}
            disabled={busy}
            onAgree={() => { setNotTaken(''); void act().again(change); }}
            onNotMeant={(why) => setNotTaken(whyNot(why, '没有导入', '导入情况', change ? '按勾选重新导入' : '重新读取文件夹', 'import'))}
          />
          <button type="button" data-testid="local-folder-open" className={change ? PLAIN : PRIMARY} disabled={busy} onClick={() => void act().open()}>打开项目</button>
        </>}
        {/* At the end where the question has its no: its yes comes up at the other one. */}
        {canRemove && <button type="button" data-testid="local-folder-remove" className={PLAIN} disabled={busy} onClick={askRemoval}>移除这个项目</button>}
      </footer>
      )}
    </>
  );
}

/** Mounted once in App: the panel for a picked folder, and the project list kept fresh across reconnects. */
export const LocalFolderDialog: React.FC = () => {
  const titleId = useId();
  const title = useRef<HTMLHeadingElement>(null);
  const content = useRef<HTMLDivElement>(null);
  // Every button here takes a new press of its own: a key held down, or down since the step before, does nothing.
  usePressGate(content);
  const flow = useLocalFolders(s => s.flow);
  const connected = useOfficeStore(s => s.wsStatus === 'connected');
  useEffect(() => {
    // Without the list only the tab icons are missing; the next reconnect tries again.
    if (connected) void useLocalFolders.getState().load().catch(() => {});
  }, [connected]);
  return (
    <Dialog
      open={Boolean(flow)}
      onClose={() => useLocalFolders.getState().close()}
      closeOnBackdrop={false}
      labelledBy={titleId}
      initialFocus={title}
      testId="local-folder-dialog"
      reclaimFocus
      className="w-full max-w-[600px] max-h-[82vh] bg-ao-surface border border-ao-hairline rounded-xl shadow-ao-modal flex flex-col overflow-hidden"
    >
      <div ref={content} className="contents">
        <FolderPanel key={`${flow?.path}|${flow?.projectId}`} titleId={titleId} title={title} />
      </div>
    </Dialog>
  );
};

/**
 * In the title bar for imports whose panel was put away: how the next one stands, those that ended
 * first. Nothing opens by itself; the outcome is read out politely, without moving the focus.
 */
export const LocalImportPill: React.FC = () => {
  const away = useLocalFolders(s => s.away);
  const projects = useLocalFolders(s => s.projects);
  const button = useRef<HTMLButtonElement>(null);
  // Closing the panel by key brings the focus back here: the same press does not open it again.
  usePressGate(button);
  const all = away.flatMap(id => (projects[id] ? [projects[id]] : []));
  const ended = all.filter(p => awayState(p) !== 'running');
  const next = ended[0] ?? all[0];
  const state = next && awayState(next);
  // A shape for each: the colour alone does not tell them apart.
  const Icon = state === 'running' ? Loader2 : state === 'done' ? CircleCheck : state === 'ask' ? CircleHelp : TriangleAlert;
  return (
    <>
      <span role="status" data-testid="local-import-news" className="sr-only">{ended.map(awayText).join('；')}</span>
      {next && (
        <button ref={button} type="button" data-testid="local-import-pill" data-state={state} title={`${awayText(next)}\n${next.path}`} onClick={() => void useLocalFolders.getState().show(next.id)}
          className={'ao-no-drag h-7 px-2 rounded-md flex items-center gap-1 text-ao-body ao-btn-quiet cursor-pointer shrink-0 ' +
            (state === 'running' ? 'text-ao-muted hover:text-ao-primary' : 'text-ao-primary font-medium')}>
          <Icon className={'w-3.5 h-3.5 shrink-0 ' + (state === 'running' ? 'animate-spin' : state === 'done' ? 'text-emerald-600 dark:text-emerald-400' : 'text-amber-600 dark:text-amber-400')} aria-hidden="true" />
          {/* Only the name is cut short, never how it went. */}
          <span className="shrink-0">{awayLabel(next)}</span>
          <span className="flex"><span aria-hidden="true">「</span><span className="max-w-32 truncate">{folderName(next.path)}</span><span aria-hidden="true">」</span></span>
          {ended.length > 0 && <span data-testid="local-import-unread" className="w-1.5 h-1.5 rounded-full bg-ao-accent-dot shrink-0" aria-hidden="true" />}
          {all.length > 1 && <span className="shrink-0 text-ao-muted">共 {all.length} 个</span>}
        </button>
      )}
    </>
  );
};
