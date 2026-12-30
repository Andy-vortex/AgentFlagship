import type { DeliveryReceipt, ThreadNode } from '@agent-office/shared';
import { beingAccepted, foremost, isLiveThread, type Why } from './memberState.ts';
import { stateOf } from './shownStatus.ts';
import { unplaced } from './threadBatches.ts';

export interface RunWords {
  title: string;
  hint: string;
  /** What stands under 执行. */
  word: string;
}

const LATER = '结果回传后再验收。';
const OPEN: RunWords = { title: '这一轮还没结束', hint: `眼下没有人在做具体的事；${LATER}`, word: '未结束' };
/** Something is done of which it is not known whether it belongs here. */
const NOT_KNOWN: RunWords = { title: '这一轮还没结束', hint: `还有活没核对到是不是这一轮的；${LATER}`, word: '未结束' };
const WORDS: Partial<Record<Why, RunWords>> = {
  ask: { title: '有任务等你决定', hint: '它还没有开始：到流程图里点「恢复」或「取消任务」。', word: '等你决定' },
  unfinished: { title: '有任务可能没做完', hint: '打开它的过程看原因；其余的收尾后，这里会更新。', word: '可能没做完' },
  failed: { title: '有任务没做成', hint: '打开它的过程看原因；其余的收尾后，这里会更新。', word: '有没做成的' },
  working: { title: '成员正在工作', hint: LATER, word: '进行中' },
  reviewing: { title: '活已交回，在等验收', hint: '正在收集改动、核对交付。', word: '等验收' },
  queued: { title: '还没开始，在排队', hint: `轮到时自己开始；${LATER}`, word: '排队中' },
};

/**
 * What a receipt says while its run is not over. The kernel calls all of that ACTIVE, also when nobody does anything; what is
 * told first is the same as everywhere else ({@link foremost}).
 */
export function openRunWords(d: Pick<DeliveryReceipt, 'sessionId' | 'runId' | 'execution' | 'review' | 'reason'>, threads: readonly ThreadNode[]): RunWords {
  if (beingAccepted(d)) return { title: '已回传，等待验收', hint: '正在核对同一提交的差异和检查。', word: '已回传' };
  const open = threads.some((t) => unplaced(t) && isLiveThread(t));
  const own = threads.filter((t) => t.runId === d.runId);
  // An old record names no run at all: then it is one of the whole conversation. One whose run is not known yet is not told of here.
  const first = foremost(own.length || open ? own : threads.filter((t) => !t.runId && !unplaced(t) && t.sessionId === d.sessionId), null);
  if (first?.why === 'partly' || first?.why === 'paused') {
    const { list, remedy } = stateOf(first.thread!);
    return remedy ? { title: `有成员${list}`, hint: `打开它的过程，${remedy}；${LATER}`, word: list } : { title: `成员${list}`, hint: `恢复后接着做，${LATER}`, word: list };
  }
  return (first && WORDS[first.why]) ?? (open ? NOT_KNOWN : OPEN);
}
