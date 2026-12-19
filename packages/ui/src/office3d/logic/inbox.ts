// The pending strip at the bottom of the 3D office (ui/DeskInbox.tsx): what a receipt's batch is called, and
// the 「还有 N 项」 button when the strip cannot show every item. Pure; test/office3d/inbox.test.ts.
//
// A receipt (DeliveryReceipt) carries only its run id (`run_plan_…`, `private-5`, …), never a title, and the
// pieces of that id mean nothing to a person (the strip used to show 「批次 rivate-5」). What the page has
// that can name a batch, in this order:
//   1. the plan the run was started from (a plan message whose planPayload.runId is the run): its first task;
//   2. the threads of that run (thread.runId): the round number and first title, as the run picker says them;
//   3. else its place among this session's receipts: the kernel lists them newest first, so the oldest is
//      「第 1 批」.
import type { ChatMessage, DeliveryReceipt, ThreadNode } from '@agent-office/shared';
import { groupThreadsIntoRuns } from '../../utils/threadBatches.ts';

/** Display width (CJK counts two), cut with 「…」, so a long title does not take the whole strip. */
function clip(text: string, max = 16): string {
  let width = 0;
  let out = '';
  for (const ch of text) {
    const w = /[\u1100-\uffff]/.test(ch) ? 2 : 1;
    if (width + w > max) return out.trimEnd() + '…';
    out += ch;
    width += w;
  }
  return out;
}

const tidy = (t: string | undefined | null) => (t ?? '').replace(/\s+/g, ' ').trim();

/** Names of this session's batches by run id, for every receipt of the session. */
export function batchNames(
  sessionId: string | undefined,
  deliveries: readonly DeliveryReceipt[],
  messages: readonly ChatMessage[],
  threads: readonly ThreadNode[],
): Map<string, string> {
  const names = new Map<string, string>();
  if (!sessionId) return names;
  const runs: string[] = [];
  for (const d of deliveries) if (d.sessionId === sessionId && !runs.includes(d.runId)) runs.push(d.runId);
  const plans = new Map<string, string[]>();
  for (const m of messages) {
    const plan = m.planPayload;
    if (m.sessionId !== sessionId || !plan?.runId) continue;
    const titles = plan.proposedTasks.map(t => tidy(t.title)).filter(Boolean);
    if (titles.length) plans.set(plan.runId, titles);
  }
  const batches = groupThreadsIntoRuns(threads.filter(t => t.sessionId === sessionId));
  runs.forEach((runId, i) => {
    const titles = plans.get(runId);
    if (titles) {
      names.set(runId, `「${clip(titles[0])}」${titles.length > 1 ? `等 ${titles.length} 件` : ''}`);
      return;
    }
    const batch = batches.find(b => b.runId === runId);
    if (batch) {
      names.set(runId, `第 ${batch.index} 轮「${clip(tidy(batch.primaryTitle) || '工作流执行')}」`);
      return;
    }
    names.set(runId, `第 ${runs.length - i} 批`);
  });
  return names;
}

/** The overflow button of the strip: how many items it hides, or the way back. */
export function moreLabel(hidden: number, expanded: boolean): string {
  return expanded ? '收起' : `还有 ${hidden} 项`;
}
