// Rules for a roster card (名单, OfficeDirectoryView): the line about the member's task and how the action
// buttons at the bottom behave when the card is narrow. Pure, so the rules are tested without a browser.
import type { ThreadNode } from '@agent-office/shared';
import { shownStatus, type ShownStatus } from '../utils/shownStatus.ts';

/**
 * The action row wraps whole buttons onto the next line when they do not fit; a button never wraps
 * inside its own label (「点名调/用」). Every button stays a plain button in the Tab order.
 */
export const ROSTER_ACTION_ROW = 'flex flex-wrap items-center gap-1';
export const ROSTER_ACTION_BUTTON = 'h-6 px-2 rounded-md flex items-center gap-1 whitespace-nowrap shrink-0 cursor-pointer ao-btn';

/** What the card says a member is doing with a thread, by the thread's own status (same words as the state chip). */
const TASK_WORD: Partial<Record<ShownStatus, string>> = {
  PAUSED: '已暂停',
  PENDING: '排队中',
  DISPATCHING: '刚接手',
  RUNNING: '正在执行',
  REVIEWING: '验收中',
  REWORKING: '返工中',
};

/**
 * The card's task line, or null when the thread is not in progress. A queued thread is 「排队中」, not
 * 「正在执行」 (the chip says 等同事 for it). Without the kernel connection the line is the state from
 * before the disconnect and says so.
 */
export function rosterTaskLine(thread: Pick<ThreadNode, 'status' | 'paused' | 'title' | 'reworkReason' | 'receipt'> | undefined, connected: boolean): string | null {
  if (!thread) return null;
  const word = TASK_WORD[shownStatus(thread)];
  if (!word) return null;
  const title = thread.title.replace(/\s+/g, ' ').trim() || '这一步';
  return `${connected ? '' : '断开前'}${word}：${title}`;
}

/** Shown over the roster while the kernel connection is down. */
export const ROSTER_OFFLINE_NOTE = '已和本地服务断开：下面是断开前的状态，不是现在的。';

/** Tooltip / accessible hint for the disabled @ mention button on an uninstalled member card. */
export const ROSTER_UNINSTALLED_MENTION_HINT = '还没安装，先到设置里安装';
/** Shared DOM id for the screen-reader description linked via aria-describedby. */
export const ROSTER_UNINSTALLED_MENTION_HINT_ID = 'roster-uninstalled-mention-hint';

/** Disabled and hint attributes for the roster card's 「@ 点名调用」 button. */
export function rosterMentionProps(installed: boolean): {
  disabled: boolean;
  ariaDisabled: 'true' | undefined;
  hint: string | undefined;
} {
  return installed
    ? { disabled: false, ariaDisabled: undefined, hint: undefined }
    : { disabled: true, ariaDisabled: 'true', hint: ROSTER_UNINSTALLED_MENTION_HINT };
}
