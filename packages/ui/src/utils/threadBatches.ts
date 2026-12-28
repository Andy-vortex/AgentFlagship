import type { ThreadNode } from '@agent-office/shared';
import { isLiveThread } from './memberState.ts';

/**
 * The kernel adds the run to a task only when the conversation is read as a whole: what an event tells of has none. Until it
 * is read (store/runPlaces.ts) nobody says which run it is: `asked`, or `unread` when the kernel did not tell.
 * All of this, and that file, can go once THREAD_UPDATED carries the run.
 */
export type Unplaced = 'asked' | 'unread';
type PlacedNode = ThreadNode & { runPlace?: Unplaced };
export const unplaced = (thread: ThreadNode): Unplaced | undefined => (thread.runId ? undefined : (thread as PlacedNode).runPlace);
/** Of several: whether any is without its run, and whether it could not be read. */
export const unplacedAmong = (threads: readonly ThreadNode[]): Unplaced | undefined => {
  const all = threads.map(unplaced);
  return all.includes('unread') ? 'unread' : all.includes('asked') ? 'asked' : undefined;
};

export interface ThreadRunBatch {
  runId: string;
  /** null: the tasks of which it is not known yet; they are one group, and it comes first. */
  index: number | null;
  label: string;
  startedAt: number;
  threads: ThreadNode[];
  primaryTitle: string;
}

/**
 * 将历史与实时线程按任务派发轮次分组（按时间最新轮次排在首位）：
 * - 优先依据后端传递的 thread.runId 分组
 * - 对历史没有 runId 的旧记录，按 createdAt <= 15 秒窗口聚合为同一批
 * - 还在核对属于哪一轮的（unplaced）不归进任何一轮，单独放在最前；这时也不说哪一轮是「当前」
 */
export function groupThreadsIntoRuns(threads: ThreadNode[]): ThreadRunBatch[] {
  if (threads.length === 0) return [];

  const open = threads.filter(unplaced).sort((a, b) => a.createdAt - b.createdAt);
  const chronological = threads.filter((t) => !unplaced(t)).sort((a, b) => a.createdAt - b.createdAt);
  const groups: Array<{ runId: string; startedAt: number; threads: ThreadNode[] }> = [];

  for (const thread of chronological) {
    if (thread.runId) {
      const existing = groups.find((g) => g.runId === thread.runId);
      if (existing) {
        existing.threads.push(thread);
      } else {
        groups.push({
          runId: thread.runId,
          startedAt: thread.createdAt,
          threads: [thread],
        });
      }
      continue;
    }

    const last = groups[groups.length - 1];
    if (
      last &&
      last.runId.startsWith('legacy_') &&
      Math.abs(thread.createdAt - last.startedAt) <= 15_000
    ) {
      last.threads.push(thread);
    } else {
      groups.push({
        runId: `legacy_${thread.createdAt}_${groups.length + 1}`,
        startedAt: thread.createdAt,
        threads: [thread],
      });
    }
  }

  // An older run that is taken up again has the newest task, and is the current one then.
  groups.sort((a, b) => a.threads.at(-1)!.createdAt - b.threads.at(-1)!.createdAt);
  const total = groups.length;
  const placed: ThreadRunBatch[] = groups
    .map((g, idx) => ({
      runId: g.runId,
      index: idx + 1,
      label: idx === total - 1 && !open.length ? `当前第 ${idx + 1} 轮` : `第 ${idx + 1} 轮`,
      startedAt: g.startedAt,
      threads: g.threads,
      primaryTitle: g.threads[0]?.title ?? '工作流执行',
    }))
    .reverse();
  if (!open.length) return placed;
  return [{ runId: 'unplaced', index: null, label: '还不知道是哪一轮', startedAt: open[0].createdAt, threads: open, primaryTitle: open[0].title }, ...placed];
}

/** What an event tells of a task, with what is known of its run: that stays, and never comes from the task's title. */
export function withRun(incoming: ThreadNode, known: ThreadNode | undefined): ThreadNode {
  if (incoming.runId) return incoming;
  if (known?.runId) return { ...incoming, runId: known.runId };
  // Asked for when it is new and whenever it gets further, not with every line of its output.
  const runPlace: Unplaced | undefined = known?.status === incoming.status ? unplaced(known) : 'asked';
  return runPlace ? { ...incoming, runPlace } as PlacedNode : incoming;
}

/**
 * The runs of the tasks that have none yet, as the whole conversation tells them; null: it could not be read. `more`: it is
 * read once more, for what came after the question. An ended task that the kernel has in no run belongs to none: also one
 * that had a run, when the run was taken up again without it.
 */
export function withRunsRead(threads: ThreadNode[], read: readonly ThreadNode[] | null, more = false): ThreadNode[] {
  const told = new Map(read?.map((t) => [t.id, t.runId]));
  return threads.map((thread) => {
    const inNone = told.has(thread.id) && !told.get(thread.id) && !isLiveThread(thread);
    if (thread.runId) return inNone ? { ...thread, runId: undefined } : thread;
    if (!told.get(thread.id) && (more || unplaced(thread) !== 'asked')) return thread;
    const { runPlace: _, ...rest } = thread as PlacedNode;
    const runId = told.get(thread.id);
    if (runId) return { ...rest, runId };
    return inNone ? rest : { ...rest, runPlace: 'unread' } as PlacedNode;
  });
}

/**
 * The newest run: what somebody is at now is told by it alone, whichever run is chosen to look at. While it is not known
 * whether a task belongs to it, both are now: that task, and what still goes on in the newest run that is known.
 */
export function newestRun(threads: ThreadNode[]): ThreadNode[] {
  const [first, known] = groupThreadsIntoRuns(threads);
  if (first?.index !== null) return first?.threads ?? [];
  return [...(known?.threads.filter(isLiveThread) ?? []), ...first.threads];
}

/** The run of that id when there is a newer one; null for the newest, for 'latest' and 'all', and for one that is not known. */
export function pastRun(batches: readonly ThreadRunBatch[], runId: string | undefined): (ThreadRunBatch & { index: number }) | null {
  const known = batches.filter((b): b is ThreadRunBatch & { index: number } => b.index !== null);
  const at = known.findIndex((b) => b.runId === runId);
  return at > 0 ? known[at] : null;
}

/**
 * 清洗终端日志中的 ANSI 控制码与系统启动前缀，提取最新若干行可读输出
 */
export function extractLatestLogLines(rawLog?: string, count = 2): string[] {
  if (!rawLog) return [];
  const clean = rawLog
    .replace(/\x1b\[[0-9;?]*[a-zA-Z]/g, '')
    .replace(/\r\n/g, '\n')
    .replace(/\r/g, '\n');

  const lines = clean
    .split('\n')
    .map((l) => l.trim())
    .filter(
      (l) =>
        Boolean(l) &&
        !l.startsWith('[AgentOffice]') &&
        !l.startsWith('工作目录:') &&
        !l.startsWith('尝试轮次:') &&
        !l.startsWith('--------')
    );

  if (lines.length === 0) return [];
  return lines.slice(-count);
}

/**
 * 清洗并截取一段可读执行正文摘录
 */
export function extractReadableOutput(rawLog?: string, maxChars = 420): string {
  const lines = extractLatestLogLines(rawLog, 40).filter(
    (l) =>
      !l.startsWith('$ ') &&
      !l.startsWith('[进程退出') &&
      !l.startsWith('[超时保护]')
  );
  const text = lines.join('\n').trim();
  if (!text) return '';
  if (text.length <= maxChars) return text;
  return `…${text.slice(-maxChars).trimStart()}`;
}
