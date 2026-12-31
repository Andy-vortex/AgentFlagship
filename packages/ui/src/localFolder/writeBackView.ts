// Pure view models for WriteBack file groups and Settings local folders.
import type { LocalProject, WriteBack } from '@agent-office/shared';
import { countText, problemText, progressText, shownPath } from './model.ts';

export type WriteBackGroupKey =
  | 'files'
  | 'elsewhere'
  | 'conflicts'
  | 'keptByUser'
  | 'kept'
  | 'busy'
  | 'denied'
  | 'notRestored'
  | 'rescued'
  | 'replaced'
  | 'undoKept'
  | 'undoRescued';

export interface WriteBackFileEntry {
  /** Raw path as returned by the kernel (used for copying). */
  path: string;
  /** Safe display path with control/bidi characters escaped and long paths elided in the middle. */
  displayPath: string;
  /** Optional short badge (e.g. 新建 / 修改 / 删除). */
  badge?: string;
  /** Optional per-file detail (e.g. conflict reason). */
  detail?: string;
}

export interface WriteBackGroup {
  key: WriteBackGroupKey;
  title: string;
  count: number;
  items: WriteBackFileEntry[];
  /** Present when the kernel truncated the list at 500 entries. */
  truncatedNote?: string;
  /** Optional truthful guidance shown under the group (e.g. pointing to RecoveryPanel without adding an action button). */
  guide?: string;
  /** Optional small note shown in the group (e.g. clarifying carried-over conflicts do not assert overwrite state). */
  note?: string;
  /** Optional note shown when `unconfirmed` is true and `message` did not already state it. */
  unconfirmedNote?: string;
}

/** Lists longer than this fold by default with a 「还有 N 个」 toggle. */
export const WRITE_BACK_FOLD_LIMIT = 5;

const KIND_BADGE: Record<'added' | 'modified' | 'deleted', string> = {
  added: '新建',
  modified: '修改',
  deleted: '删除',
};

const toEntry = (path: string, extra?: { badge?: string; detail?: string }): WriteBackFileEntry => ({
  path,
  displayPath: shownPath(path),
  ...extra,
});

/**
 * Truthful title for `WriteBack.files` based on `WriteBack.state` (`packages/shared/src/delivery.ts` &
 * `crates/kernel/src/local/publish.rs`): only `written` is confirmed in the user's folder.
 */
export function filesGroupTitle(state: WriteBack['state']): string {
  switch (state) {
    case 'written':
      return '已写回的文件';
    case 'writing':
      return '正在写回的文件';
    case 'unfinished':
      return '本次计划写回的文件（中途未完成）';
    case 'restored':
      return '本次拟写回、中断后已恢复原样的文件';
    case 'conflict':
    case 'refused':
    case 'busy':
    case 'failed':
    case 'stopped':
      return '这一轮要写回、还没写进去的文件';
  }
}

/** Whether `WriteBack.message` already explains that completion could not be confirmed or read. */
export function messageExplainsUnconfirmed(message: string): boolean {
  return /(没法确认|没能确认|没有确认|无法确认|确认收尾|确认这个结果)/.test(message);
}

/** Truthful title for `WriteBack.conflicts`: present tense only while `state === 'conflict'`, past tense without asserting overwrite state if carried over. */
export function conflictsGroupTitle(state: WriteBack['state']): string {
  return state === 'conflict' ? '有冲突的文件（没盖）' : '当时有冲突的文件';
}

/** Small note clarifying carried-over conflicts do not assert whether those files were later overwritten. */
export function conflictsPastNote(state: WriteBack['state']): string | undefined {
  return state === 'conflict' ? undefined : '这些文件现在是谁的内容，以上面的说明为准。';
}

/** Truthful guidance pointing to the actions actually offered in `RecoveryPanel.tsx`, only while `state === 'conflict'`. */
export function conflictsGuideText(w: Pick<WriteBack, 'state' | 'canOverwrite'>): string | undefined {
  if (w.state !== 'conflict') return undefined;
  if (w.canOverwrite) {
    return '请到恢复区处理：点「处理冲突的文件」，逐份选「用成员的」还是「留我的」（被换下的你的版本会先存一份，写回后也能在交付回执里撤销），或核对后点「写回文件夹」再试，也可以点「保留现场并结束」。';
  }
  return '请到恢复区处理：点「处理冲突的文件」，逐份决定（其中不能改用成员版本的文件只能选「留我的」；被换下的你的版本会先存一份，写回后也能在交付回执里撤销），或处理好后点「写回文件夹」再试，也可以点「保留现场并结束」。';
}

/** True only when the kernel explicitly returned `null` (could not tell); empty array or undefined means no notice. */
export function elsewhereUnknown(w: Pick<WriteBack, 'userChangedElsewhere'>): boolean {
  return w.userChangedElsewhere === null;
}

/**
 * Groups the file lists actually present on `WriteBack` (`packages/shared/src/delivery.ts`).
 * Empty groups are omitted; no categories are invented beyond kernel fields.
 */
export function writeBackGroups(w: WriteBack): WriteBackGroup[] {
  const groups: WriteBackGroup[] = [];

  if (w.files && w.files.length > 0) {
    const total = typeof w.fileCount === 'number' && w.fileCount >= w.files.length ? w.fileCount : w.files.length;
    groups.push({
      key: 'files',
      title: filesGroupTitle(w.state),
      count: total,
      items: w.files.map(f => toEntry(f.path, { badge: KIND_BADGE[f.kind] })),
      truncatedNote: total > w.files.length ? `共 ${countText(total)} 个，这里列出前 ${countText(w.files.length)} 个。` : undefined,
    });
  }

  if (w.userChangedElsewhere && w.userChangedElsewhere.length > 0) {
    groups.push({
      key: 'elsewhere',
      title: '你同期改过的其他文件（原样保留）',
      count: w.userChangedElsewhere.length,
      items: w.userChangedElsewhere.map(p => toEntry(p)),
    });
  }

  if (w.conflicts && w.conflicts.length > 0) {
    groups.push({
      key: 'conflicts',
      title: conflictsGroupTitle(w.state),
      count: w.conflicts.length,
      items: w.conflicts.map(c => toEntry(c.path, { detail: c.text })),
      note: conflictsPastNote(w.state),
      guide: conflictsGuideText(w),
    });
  }

  if (w.keptByUser && w.keptByUser.length > 0) {
    const total =
      typeof w.keptByUserCount === 'number' && w.keptByUserCount >= w.keptByUser.length
        ? w.keptByUserCount
        : w.keptByUser.length;
    groups.push({
      key: 'keptByUser',
      title: '按你的选择保留了你的版本（成员的改动没有写进去）',
      count: total,
      items: w.keptByUser.map(p => toEntry(p)),
      truncatedNote:
        total > w.keptByUser.length
          ? `一共 ${countText(total)} 个，这里列了前 ${countText(w.keptByUser.length)} 个`
          : undefined,
    });
  }

  if (w.kept && w.kept.length > 0) {
    groups.push({
      key: 'kept',
      title: '写回时你改过、保留你内容的文件',
      count: w.kept.length,
      items: w.kept.map(p => toEntry(p)),
    });
  }

  if (w.busy && w.busy.length > 0) {
    groups.push({
      key: 'busy',
      title: '被占用的文件',
      count: w.busy.length,
      items: w.busy.map(p => toEntry(p)),
    });
  }

  if (w.denied && w.denied.length > 0) {
    groups.push({
      key: 'denied',
      title: '系统不让读写的文件（多半没有权限，或文件夹不可写）',
      count: w.denied.length,
      items: w.denied.map(p => toEntry(p)),
    });
  }

  if (w.notRestored && w.notRestored.length > 0) {
    groups.push({
      key: 'notRestored',
      title: '可能已写入成员内容、尚未恢复原样的文件',
      count: w.notRestored.length,
      items: w.notRestored.map(p => toEntry(p)),
      unconfirmedNote: w.unconfirmed && !messageExplainsUnconfirmed(w.message)
        ? '没法确认写回是否中途停下：结果尚未确认存稳，或记录无法读取。'
        : undefined,
    });
  }

  if (w.rescued && w.rescued.length > 0) {
    groups.push({
      key: 'rescued',
      title: '另外存了一份的内容',
      count: w.rescued.length,
      items: w.rescued.map(p => toEntry(p)),
    });
  }

  if (w.replaced) {
    groups.push({
      key: 'replaced',
      title: '被换下的你的版本位置',
      count: 1,
      items: [toEntry(w.replaced)],
    });
  }

  if (w.undo?.kept && w.undo.kept.length > 0) {
    groups.push({
      key: 'undoKept',
      title: '撤销时保留的你的文件',
      count: w.undo.kept.length,
      items: w.undo.kept.map(p => toEntry(p)),
    });
  }

  if (w.undo?.rescued && w.undo.rescued.length > 0) {
    groups.push({
      key: 'undoRescued',
      title: '撤销时另外存了一份的内容',
      count: w.undo.rescued.length,
      items: w.undo.rescued.map(p => toEntry(p)),
    });
  }

  return groups;
}

/** Slices a group's items according to the fold limit when not expanded. */
export function visibleGroupItems(
  items: readonly WriteBackFileEntry[],
  expanded: boolean,
  limit = WRITE_BACK_FOLD_LIMIT,
): { shown: WriteBackFileEntry[]; hiddenCount: number } {
  if (expanded || items.length <= limit) {
    return { shown: [...items], hiddenCount: 0 };
  }
  return {
    shown: items.slice(0, limit),
    hiddenCount: items.length - limit,
  };
}

export type LocalFolderStatusKind =
  | 'ready'
  | 'readyProblem'
  | 'running'
  | 'deleting'
  | 'ask'
  | 'tooLarge'
  | 'failed';

export interface LocalFolderStatusInfo {
  kind: LocalFolderStatusKind;
  label: string;
  detail?: string;
}

/** Shape-and-text status description for a local folder in Settings. */
export function localFolderStatus(project: LocalProject): LocalFolderStatusInfo {
  if (project.status === 'DELETING') {
    return { kind: 'deleting', label: '正在移除内部副本' };
  }
  const runningText = progressText(project);
  if (runningText) {
    return { kind: 'running', label: runningText };
  }
  if (project.ask || project.status === 'NEEDS_APPROVAL') {
    return { kind: 'ask', label: '等待你确认' };
  }
  if (project.status === 'TOO_LARGE') {
    return { kind: 'tooLarge', label: '文件夹过大，未导入', detail: project.problem ? problemText(project.problem) : undefined };
  }
  if (project.status === 'READY' && project.hasCopy) {
    if (project.problem) {
      return { kind: 'readyProblem', label: '已就绪（上次刷新有问题）', detail: problemText(project.problem) };
    }
    return { kind: 'ready', label: '已就绪' };
  }
  return {
    kind: 'failed',
    label: '导入未完成',
    detail: project.problem ? problemText(project.problem) : undefined,
  };
}

export function formatSyncTime(lastSyncAt: number | null): string {
  if (lastSyncAt === null) return '尚未同步';
  return new Date(lastSyncAt).toLocaleString('zh-CN');
}
