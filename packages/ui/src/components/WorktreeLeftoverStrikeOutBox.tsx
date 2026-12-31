import { useCallback, useEffect, useRef, useState } from 'react';
import { ListX, Loader2, TriangleAlert } from 'lucide-react';
import type { WorktreeLeftover } from '@agent-office/shared';
import { GUARD_COOLING_CLASS, GuardLabel } from './GuardLabel.tsx';
import { oneClickPerBurst } from './oneClick.ts';
import { agreesTo, longestWhyNot, readFirst, useGuardCooling, whyNot } from './pressOrigin.ts';
import { useSecondPress } from './secondPress.ts';

const PLAIN =
  'h-8 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed';
const STRIKE_CONFIRM_BTN =
  'h-8 px-3 rounded-md text-ao-body font-medium border border-ao-hairline bg-ao-surface text-ao-primary hover:bg-ao-active cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed inline-flex items-center gap-1.5';
const TEXT = 'text-ao-body leading-relaxed text-ao-secondary break-words';

export const STRIKE_OUT_TITLE = '确认从残留清单里划掉这一条';
export const STRIKE_OUT_EXPLAIN =
  '只把这条记录从残留清单里拿掉；不删任何文件夹、不动项目仓库里的登记、不删分支。';
export const STRIKE_OUT_STILL_REGISTERED_NOTE =
  '这条在项目仓库里的登记还留着，或者现在说不清；划掉以后程序不再提醒；如果它还在隔离清单里，划掉不会解除隔离，下次启动还会再列出来；恢复办法是在对应的项目仓库里运行 git worktree prune，或者把项目所在的盘接回来。';
export const STRIKE_CONFIRM_LABEL = '确认从清单划掉';
export const STRIKE_CANCEL_LABEL = '先不划';
export const STRIKE_IN_PROGRESS_LABEL = '正在划掉…';

interface WorktreeLeftoverStrikeOutBoxProps {
  entry: WorktreeLeftover;
  striking: boolean;
  onConfirm: (entry: WorktreeLeftover) => void;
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

export function WorktreeLeftoverStrikeOutBox({
  entry,
  striking,
  onConfirm,
  onCancel,
}: WorktreeLeftoverStrikeOutBoxProps) {
  const cancelRef = useRef<HTMLButtonElement | null>(null);
  const guardName = `strike-out ${entry.path}`;
  const cooling = useGuardCooling(guardName);
  const showCooling = cooling && !striking;
  const shows = JSON.stringify([entry.path, entry.place, entry.state, entry.stillRegistered, entry.quarantined]);

  const [tracker] = useState(() => new ScrollTracker());
  const [seenForShows, setSeenForShows] = useState<string | null>(null);
  const [pressNoticeState, setPressNoticeState] = useState<{ forShows: string; text: string } | null>(null);

  useEffect(() => {
    cancelRef.current?.focus?.();
  }, [entry.path]);

  const pressNotice = pressNoticeState?.forShows === shows ? pressNoticeState.text : null;
  const setPressNotice = useCallback(
    (text: string | null) => {
      setPressNoticeState(text === null ? null : { forShows: shows, text });
    },
    [shows],
  );

  const onChanged = useCallback(() => {
    setPressNotice(whyNot('changed', '没有划掉', '划掉说明', STRIKE_CONFIRM_LABEL, 'strike'));
  }, [setPressNotice]);

  const second = useSecondPress<string>([shows], onChanged);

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

  const handleConfirmPress = (waited: boolean) => {
    const pressed = second.press(shows, entry.path, hasUnreadOverflow(), waited);
    if (pressed === 'agree') {
      setPressNotice(null);
      onConfirm(entry);
      return true;
    }
    setPressNotice(
      pressed === 'asked'
        ? whyNot('not-all-seen', '请先看完，没有划掉', '划掉说明', STRIKE_CONFIRM_LABEL, 'strike')
        : whyNot('just-changed', '没有划掉', '划掉说明', STRIKE_CONFIRM_LABEL, 'strike'),
    );
    return false;
  };

  return (
    <div
      data-focus-place
      data-testid="worktree-leftover-strike-box"
      className="mt-2 rounded-lg border border-ao-hairline bg-ao-canvas p-3 space-y-3"
      {...oneClickPerBurst}
    >
      <div
        ref={(node) => {
          tracker.attach(node);
        }}
        data-agreed-text
        data-testid="worktree-leftover-strike-content"
        onScroll={checkScroll}
        className="max-h-72 overflow-y-auto space-y-2 pr-1"
      >
        <p className="flex items-center gap-1.5 text-ao-body font-medium text-ao-primary" data-icon="ListX">
          <ListX className="w-4 h-4 shrink-0" aria-hidden="true" />
          <span>{STRIKE_OUT_TITLE}</span>
        </p>
        <p className="text-ao-body text-ao-muted break-all select-text font-mono">{entry.place}</p>
        <p className={TEXT}>{STRIKE_OUT_EXPLAIN}</p>
        {entry.stillRegistered && (
          <p
            data-testid="worktree-leftover-strike-still-registered"
            data-icon="TriangleAlert"
            className="flex items-start gap-1.5 text-ao-body text-ao-primary"
          >
            <TriangleAlert className="mt-0.5 w-4 h-4 shrink-0" aria-hidden="true" />
            <span className="min-w-0 break-words">{STRIKE_OUT_STILL_REGISTERED_NOTE}</span>
          </p>
        )}
      </div>

      <div className="space-y-2 pt-1 border-t border-ao-hairline">
        <div className="flex flex-wrap items-center gap-2">
          <button
            ref={cancelRef}
            type="button"
            data-testid="worktree-leftover-strike-cancel"
            className={PLAIN}
            disabled={striking}
            onClick={() => onCancel(entry.path)}
          >
            {STRIKE_CANCEL_LABEL}
          </button>

          <button
            type="button"
            data-testid="worktree-leftover-strike-confirm"
            className={`${STRIKE_CONFIRM_BTN}${showCooling ? ` ${GUARD_COOLING_CLASS}` : ''}`}
            disabled={striking}
            aria-disabled={striking || cooling || undefined}
            {...readFirst}
            {...agreesTo(
              guardName,
              (waited) => handleConfirmPress(waited),
              (why) => setPressNotice(whyNot(why, '没有划掉', '划掉说明', STRIKE_CONFIRM_LABEL, 'strike')),
            )}
          >
            {striking ? (
              <>
                <Loader2 className="w-3.5 h-3.5 shrink-0 animate-spin" aria-hidden="true" />
                <span>{STRIKE_IN_PROGRESS_LABEL}</span>
              </>
            ) : (
              <>
                <ListX className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
                <GuardLabel label={STRIKE_CONFIRM_LABEL} cooling={showCooling} />
              </>
            )}
          </button>
        </div>

        <div
          data-room={longestWhyNot('请先看完，没有划掉', '划掉说明', STRIKE_CONFIRM_LABEL, 'strike')}
          className="grid text-ao-caption [&>*]:[grid-area:1/1] before:[grid-area:1/1] before:invisible before:content-[attr(data-room)]"
        >
          {pressNotice && (
            <p
              role="alert"
              data-testid="worktree-leftover-strike-press-alert"
              className="flex items-start gap-1.5 text-ao-caption text-red-700 dark:text-red-300"
            >
              <TriangleAlert className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />
              <span className="min-w-0 break-words">{pressNotice}</span>
            </p>
          )}
        </div>
      </div>
    </div>
  );
}
