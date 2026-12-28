import type { ChatMessage, ThreadNode } from '@agent-office/shared';

export interface ThreadRunBatch {
  runId: string;
  index: number;
  label: string;
  startedAt: number;
  threads: ThreadNode[];
  hasActive: boolean;
  primaryTitle: string;
}

const ACTIVE_STATUS_SET = new Set([
  'PENDING',
  'DISPATCHING',
  'RUNNING',
  'REVIEWING',
  'REWORKING',
]);

/**
 * 将历史与实时线程按任务派发轮次分组（按时间最新轮次排在首位）：
 * - 优先依据后端传递的 thread.runId 分组
 * - 对历史没有 runId 的旧记录，按 createdAt <= 15 秒窗口聚合为同一批
 */
export function groupThreadsIntoRuns(threads: ThreadNode[]): ThreadRunBatch[] {
  if (threads.length === 0) return [];

  const chronological = [...threads].sort((a, b) => a.createdAt - b.createdAt);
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

  const total = groups.length;
  return groups
    .map((g, idx) => ({
      runId: g.runId,
      index: idx + 1,
      label: idx === total - 1 ? `当前第 ${idx + 1} 轮` : `第 ${idx + 1} 轮`,
      startedAt: g.startedAt,
      threads: g.threads,
      hasActive: g.threads.some((t) => ACTIVE_STATUS_SET.has(t.status)),
      primaryTitle: g.threads[0]?.title ?? '工作流执行',
    }))
    .reverse();
}

/**
 * A thread as an event tells of it, with the run it belongs to. The kernel adds the run only when the conversation is read
 * as a whole, so what an event brings has none, and its receipt and its round would not be found until the page is loaded
 * again. What is known already stays; else it is the last approved plan before it that has this task. Nothing is guessed
 * for a task that is in no plan.
 */
export function withRun(incoming: ThreadNode, known: ThreadNode | undefined, messages: readonly ChatMessage[]): ThreadNode {
  if (incoming.runId) return incoming;
  const plans = messages.filter(({ sessionId, timestamp, planPayload: plan }) => plan?.runId && sessionId === incoming.sessionId
    && timestamp <= incoming.createdAt && plan.proposedTasks.some((task) => task.title === incoming.title));
  const runId = known?.runId ?? plans.sort((a, b) => b.timestamp - a.timestamp)[0]?.planPayload?.runId;
  return runId ? { ...incoming, runId } : incoming;
}

/** The newest run: what somebody is at now is told by it alone, whichever run is chosen to look at. */
export const newestRun = (threads: ThreadNode[]): ThreadNode[] => groupThreadsIntoRuns(threads)[0]?.threads ?? [];

/** The run of that id when there is a newer one; null for the newest, for 'latest' and 'all', and for one that is not known. */
export function pastRun(batches: readonly ThreadRunBatch[], runId: string | undefined): ThreadRunBatch | null {
  const at = batches.findIndex((b) => b.runId === runId);
  return at > 0 ? batches[at] : null;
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
