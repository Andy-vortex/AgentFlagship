import { useCallback, useState } from 'react';
import {
  Ban,
  CheckCircle2,
  CircleCheck,
  Loader2,
  ShieldAlert,
  Trash2,
  TriangleAlert,
} from 'lucide-react';
import type { WorktreeLeftover, WorktreeLeftoverReport, WorktreeLeftoverState } from '@agent-office/shared';
import { GUARD_COOLING_CLASS, GuardLabel } from './GuardLabel.tsx';
import { oneClickPerBurst } from './oneClick.ts';
import { agreesTo, longestWhyNot, readFirst, useGuardCooling, whyNot, type WhyNotScene } from './pressOrigin.ts';
import { useSecondPress } from './secondPress.ts';

const PLAIN =
  'h-8 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed';
const DELETE_BTN =
  'h-8 px-3 rounded-md text-ao-body font-medium border border-red-500/40 bg-red-500/10 text-red-700 dark:text-red-300 cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed inline-flex items-center gap-1.5';
const TEXT = 'text-ao-body leading-relaxed text-ao-secondary break-words';

export const DELETE_BUTTON_LABEL = '删除这个文件夹';
export const CANCEL_DELETE_LABEL = '先不删';
export const COLLAPSE_REPORT_LABEL = '收起';
export const IRREVERSIBLE_WARNING = '删除后不能恢复，不会进回收站。';
export const REGISTRATION_TITLE = '文件夹已经不在了；要清掉的是它在项目仓库里留下的登记';
export const REGISTRATION_BUTTON_LABEL = '清掉这条登记';
export const REGISTRATION_CANCEL_LABEL = '先不清';
export const REGISTRATION_REMOVING_LABEL = '正在清掉登记…';
export const REGISTRATION_WARNING = '确认后会从项目仓库里移除这条工作目录登记，不会删分支，也没有文件夹会被删。';
export const UNCOUNTED_SIZE_TEXT = '有内容没看全，数不出确切的文件数和大小';
export const CANNOT_DELETE_YET_TEXT = '现在删不了，原因请看上面“没能确认的”。';
export const NOTHING_LOST_TEXT = '里面没有别处没有的东西。';

export function isRegistrationOnlyState(state: WorktreeLeftoverState): boolean {
  return state === 'gone' || state === 'removed';
}

export function formatReportBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const units = ['KB', 'MB', 'GB', 'TB'];
  let value = bytes / 1024;
  let unitIndex = 0;
  while (value >= 1024 && unitIndex < units.length - 1) {
    value /= 1024;
    unitIndex += 1;
  }
  const fixed = value >= 100 ? value.toFixed(0) : value.toFixed(1);
  return `${fixed} ${units[unitIndex]}`;
}

export function formatReportSize(report: Pick<WorktreeLeftoverReport, 'files' | 'bytes'>): string {
  if (report.files === null || report.bytes === null) {
    return UNCOUNTED_SIZE_TEXT;
  }
  return `共 ${report.files} 个文件，大小 ${formatReportBytes(report.bytes)}`;
}

interface WorktreeLeftoverInspectBoxProps {
  entry: WorktreeLeftover;
  report: WorktreeLeftoverReport;
  removing: boolean;
  onRemove: (entry: WorktreeLeftover, seen: string) => void;
  onCancel: (path: string) => void;
}

class ScrollTracker {
  private el: HTMLDivElement | null = null;
  attach(node: HTMLDivElement | null) {
    this.el = node;
  }
  atEnd(): boolean {
    const el = this.el;
    return !el || el.scrollHeight <= el.clientHeight + 1 || el.scrollTop + el.clientHeight >= el.scrollHeight - 2;
  }
}

export function WorktreeLeftoverInspectBox({
  entry,
  report,
  removing,
  onRemove,
  onCancel,
}: WorktreeLeftoverInspectBoxProps) {
  const registrationOnly = isRegistrationOnlyState(entry.state);
  const targetTitle = registrationOnly ? REGISTRATION_TITLE : '将要删除的文件夹';
  const actionButtonLabel = registrationOnly ? REGISTRATION_BUTTON_LABEL : DELETE_BUTTON_LABEL;
  const cancelButtonLabel = registrationOnly ? REGISTRATION_CANCEL_LABEL : CANCEL_DELETE_LABEL;
  const removingLabel = registrationOnly ? REGISTRATION_REMOVING_LABEL : '正在删除…';
  const warningText = registrationOnly ? REGISTRATION_WARNING : IRREVERSIBLE_WARNING;
  const notAction = registrationOnly ? '没有清掉登记' : '没有删除';
  const notAllSeenAction = registrationOnly ? '请先看完，没有清掉登记' : '请先看完，没有删除';
  const actionScene: WhyNotScene = registrationOnly ? 'remove' : 'delete';
  const guardName = `${entry.path} ${report.seen ?? ''}`;
  const cooling = useGuardCooling(report.seen !== null ? guardName : '');
  const showCooling = cooling && !removing;

  const targetFolder = entry.nowAt ?? entry.path;
  const shows = JSON.stringify([
    entry.path,
    entry.nowAt,
    entry.state,
    report.seen,
    report.lost,
    report.unclear,
    report.stays,
    report.nothing,
    report.files,
    report.bytes,
  ]);

  const [tracker] = useState(() => new ScrollTracker());
  const [seenForShows, setSeenForShows] = useState<string | null>(null);
  const [pressNoticeState, setPressNoticeState] = useState<{ forShows: string; text: string } | null>(null);

  const pressNotice = pressNoticeState?.forShows === shows ? pressNoticeState.text : null;
  const setPressNotice = useCallback(
    (text: string | null) => {
      setPressNoticeState(text === null ? null : { forShows: shows, text });
    },
    [shows],
  );

  const onChanged = useCallback(() => {
    setPressNotice(whyNot('changed', notAction, '查看结果', actionButtonLabel, actionScene));
  }, [actionButtonLabel, actionScene, notAction, setPressNotice]);

  const second = useSecondPress<string>(report.seen !== null ? [shows] : [], onChanged);

  const checkScroll = useCallback(() => {
    if (tracker.atEnd()) {
      setSeenForShows(shows);
    }
  }, [tracker, shows]);

  const hasUnreadOverflow = () => {
    if (seenForShows === shows) return false;
    if (tracker.atEnd()) {
      setSeenForShows(shows);
      return false;
    }
    return true;
  };

  const handleDeletePress = (waited: boolean) => {
    if (report.seen === null) return false;
    const pressed = second.press(shows, entry.path, hasUnreadOverflow(), waited);
    if (pressed === 'agree') {
      setPressNotice(null);
      onRemove(entry, report.seen);
      return true;
    }
    setPressNotice(
      pressed === 'asked'
        ? whyNot('not-all-seen', notAllSeenAction, '查看结果', actionButtonLabel, actionScene)
        : whyNot('just-changed', notAction, '查看结果', actionButtonLabel, actionScene),
    );
    return false;
  };

  return (
    <div
      data-focus-place
      data-testid="worktree-leftover-inspect-box"
      className="mt-2 rounded-lg border border-ao-hairline bg-ao-canvas p-3 space-y-3"
      {...oneClickPerBurst}
    >
      <div
        ref={(node) => {
          tracker.attach(node);
        }}
        data-agreed-text
        data-testid="worktree-leftover-inspect-content"
        onScroll={checkScroll}
        className="max-h-72 overflow-y-auto space-y-2.5 pr-1"
      >
        <div className="space-y-1">
          <p className="text-ao-body font-medium text-ao-primary">{targetTitle}</p>
          <p
            className="text-ao-body text-ao-muted break-all select-text font-mono"
            data-testid="worktree-leftover-target-path"
          >
            {targetFolder}
          </p>
          <p className={TEXT} data-testid="worktree-leftover-size">
            {formatReportSize(report)}
          </p>
        </div>

        {report.nothing && (
          <p
            data-testid="worktree-leftover-nothing"
            data-icon="CircleCheck"
            className="flex items-start gap-1.5 text-ao-body text-ao-primary"
          >
            <CircleCheck className="mt-0.5 w-4 h-4 shrink-0" aria-hidden="true" />
            <span className="min-w-0 break-words">{NOTHING_LOST_TEXT}</span>
          </p>
        )}

        {report.lost.length > 0 && (
          <div
            data-testid="worktree-leftover-lost"
            className="rounded-md border border-ao-hairline bg-ao-surface p-2.5 space-y-1.5"
          >
            <h4 className="flex items-center gap-1.5 text-ao-body font-semibold text-ao-primary" data-icon="TriangleAlert">
              <TriangleAlert className="w-4 h-4 shrink-0" aria-hidden="true" />
              <span>删了就再也没有了的</span>
            </h4>
            <ul className="list-disc pl-5 space-y-1 text-ao-body text-ao-primary">
              {report.lost.map((item, idx) => (
                <li key={idx} className="break-words whitespace-pre-wrap select-text">
                  {item}
                </li>
              ))}
            </ul>
          </div>
        )}

        {report.unclear.length > 0 && (
          <div
            data-testid="worktree-leftover-unclear"
            className="rounded-md border border-ao-hairline bg-ao-surface p-2.5 space-y-1.5"
          >
            <h4 className="flex items-center gap-1.5 text-ao-body font-semibold text-ao-primary" data-icon="ShieldAlert">
              <ShieldAlert className="w-4 h-4 shrink-0" aria-hidden="true" />
              <span>没能确认的（可能还有会丢的内容，但没看出来）</span>
            </h4>
            <ul className="list-disc pl-5 space-y-1 text-ao-body text-ao-primary">
              {report.unclear.map((item, idx) => (
                <li key={idx} className="break-words whitespace-pre-wrap select-text">
                  {item}
                </li>
              ))}
            </ul>
          </div>
        )}

        {report.stays.length > 0 && (
          <div
            data-testid="worktree-leftover-stays"
            className="rounded-md border border-ao-hairline bg-ao-surface p-2.5 space-y-1.5"
          >
            <h4 className="flex items-center gap-1.5 text-ao-body font-medium text-ao-secondary" data-icon="CheckCircle2">
              <CheckCircle2 className="w-4 h-4 shrink-0" aria-hidden="true" />
              <span>删了之后还在的</span>
            </h4>
            <ul className="list-disc pl-5 space-y-1 text-ao-body text-ao-secondary">
              {report.stays.map((item, idx) => (
                <li key={idx} className="break-words whitespace-pre-wrap select-text">
                  {item}
                </li>
              ))}
            </ul>
          </div>
        )}
      </div>

      {report.seen === null ? (
        <div className="space-y-2 pt-1 border-t border-ao-hairline">
          <p
            data-testid="worktree-leftover-cannot-delete"
            data-icon="Ban"
            className="flex items-start gap-1.5 text-ao-body font-medium text-ao-primary"
          >
            <Ban className="mt-0.5 w-4 h-4 shrink-0" aria-hidden="true" />
            <span className="min-w-0 break-words">{CANNOT_DELETE_YET_TEXT}</span>
          </p>
          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              data-testid="worktree-leftover-cancel-inspect"
              className={PLAIN}
              disabled={removing}
              onClick={() => onCancel(entry.path)}
            >
              {COLLAPSE_REPORT_LABEL}
            </button>
          </div>
        </div>
      ) : (
        <div className="space-y-2 pt-1 border-t border-ao-hairline">
          <p
            data-testid="worktree-leftover-irreversible"
            data-icon="TriangleAlert"
            className="flex items-start gap-1.5 text-ao-body text-ao-primary"
          >
            <TriangleAlert className="mt-0.5 w-4 h-4 shrink-0" aria-hidden="true" />
            <span className="min-w-0 break-words">{warningText}</span>
          </p>

          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              data-testid="worktree-leftover-delete"
              className={`${DELETE_BTN}${showCooling ? ` ${GUARD_COOLING_CLASS}` : ''}`}
              disabled={removing}
              aria-disabled={removing || cooling || undefined}
              {...readFirst}
              {...agreesTo(
                guardName,
                (waited) => handleDeletePress(waited),
                (why) => setPressNotice(whyNot(why, notAction, '查看结果', actionButtonLabel, actionScene)),
              )}
            >
              {removing ? (
                <>
                  <Loader2 className="w-3.5 h-3.5 shrink-0 animate-spin" aria-hidden="true" />
                  <span>{removingLabel}</span>
                </>
              ) : (
                <>
                  <Trash2 className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
                  <GuardLabel label={actionButtonLabel} cooling={showCooling} />
                </>
              )}
            </button>

            <button
              type="button"
              data-testid="worktree-leftover-cancel-inspect"
              className={PLAIN}
              disabled={removing}
              onClick={() => onCancel(entry.path)}
            >
              {cancelButtonLabel}
            </button>
          </div>

          <div
            data-room={longestWhyNot(notAllSeenAction, '查看结果', actionButtonLabel, actionScene)}
            className="grid text-ao-caption [&>*]:[grid-area:1/1] before:[grid-area:1/1] before:invisible before:content-[attr(data-room)]"
          >
            {pressNotice && (
              <p
                role="alert"
                data-testid="worktree-leftover-press-alert"
                className="flex items-start gap-1.5 text-ao-caption text-red-700 dark:text-red-300"
              >
                <TriangleAlert className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />
                <span className="min-w-0 break-words">{pressNotice}</span>
              </p>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
