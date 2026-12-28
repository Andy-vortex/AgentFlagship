import React, { useEffect, useState } from 'react';
import { AnimatePresence, motion } from 'framer-motion';
import { CircleHelp, Network, RotateCw, Square, SquareTerminal } from 'lucide-react';
import { useOfficeStore } from '../store/useOfficeStore';
import { MOTION_BASE } from '../utils/motion';
import { runNow, type RunNow } from '../utils/memberState';
import { workLine } from '../utils/teamVoice';
import { BEFORE } from './uiNames';
import { leaveForPlace } from './disabledFocus';
import { MemberAvatar } from './MemberAvatar';
import { MemberToneMark } from './MemberToneMark';
import { useTeam } from './useTeam';
import { NOT_KNOWN, ReadRunsAgain, RECEIPTS_UNREAD } from './PastRound';
import { receiptsUnread } from '../store/recoverySlice';
import { unplacedAmong } from '../utils/threadBatches';
import { useMemberNames } from '../world/hooks';

const ACTIVE = new Set(['DISPATCHING', 'RUNNING', 'REVIEWING', 'REWORKING']);
/** A quick answer needs no words: they would push the page about each time a conversation is opened. */
const SAY_AFTER_MS = 1000;
const quiet =
  'h-7 px-2 rounded-md flex items-center gap-1 text-ao-caption text-ao-secondary hover:text-ao-primary ao-btn-quiet cursor-pointer whitespace-nowrap';

/**
 * 输入框上方的一行：此刻谁在做什么、做到哪了。只有在有事进行或等你时才出现，
 * 「停下」也只在有事在做时出现。和本机内核断开时，这一行写明是断开前的样子，不再显示成在做，也没有「停下」。
 * 一行放不下时按钮整组换到下一行，句子不截断。
 */
export const RunningWorkLine: React.FC<{ onShowPendingPlan: () => void; onShowDelivery: () => void }> = ({
  onShowPendingPlan,
  onShowDelivery,
}) => {
  const session = useOfficeStore((s) => s.activeSession);
  const openStageFloat = useOfficeStore((s) => s.openStageFloat);
  const selectThread = useOfficeStore((s) => s.selectThread);
  const stopAll = useOfficeStore((s) => s.stopAll);
  const connected = useOfficeStore((s) => s.wsStatus === 'connected');
  const nameOf = useMemberNames();
  const { leader, latestThreads, signals, plan } = useTeam();
  const receipt = useOfficeStore((s) => s.deliveries.find((d) => d.runId === latestThreads[0]?.runId));

  const unread = useOfficeStore(receiptsUnread);
  const readAgain = useOfficeStore((s) => s.refreshRecoveries);
  const [long, setLong] = useState(false);
  useEffect(() => {
    if (unread !== 'asked') return;
    const id = window.setTimeout(() => setLong(true), SAY_AFTER_MS);
    return () => { window.clearTimeout(id); setLong(false); };
  }, [unread, session?.id]);
  // The user's own press is answered at once.
  const readReceiptsAgain = (e: React.MouseEvent<HTMLButtonElement>) => {
    leaveForPlace(e.currentTarget);
    setLong(true);
    void readAgain();
  };

  const running = latestThreads.filter((t) => ACTIVE.has(t.status)).length;
  const canStop = connected && (running > 0 || session?.planStatus === 'EXECUTING');
  const line = workLine(latestThreads, plan, (id) => nameOf(id).name, session?.planStatus === 'EXECUTING');
  const leaderName = leader?.displayName ?? '带队的成员';

  // Which of all this comes first, and with which sign, is decided where the state of a member is. Here it gets its words.
  const now = runNow({ threads: latestThreads, leader, planStatus: session?.planStatus, receipt, signals });
  const texts: Partial<Record<RunNow['why'], { key: string; text: string; who?: string }>> = {
    approval: { key: 'approve', who: leader?.id, text: `${leaderName} 拿出了方案，等你点头` },
    held: { key: 'approve', who: leader?.id, text: '有句定时的话没有自动开始，等你点' },
    receipt: {
      key: 'receipt',
      text: receipt?.integration === 'pending' ? '改动做好了，要不要合进代码由你决定'
        : receipt?.integration === 'unknown' ? '改动做好了，但没能核对有没有合进代码' : '有一步需要你处理一下',
    },
    // 会话还在执行，但这一轮没有人手上有事：只说这个，不猜带队的在干什么
    wrapUp: { key: 'wrap', text: '这一轮还没结束，眼下没有人在做具体的事' },
    planning: { key: 'plan', who: leader?.id, text: `${leaderName} 在想怎么拆这件事` },
    reviewing: { key: 'review', text: '活都交回来了，在等验收' },
  };
  let content: { key: string; who?: string; text: string; sub?: string } | null = null;
  if (now?.thread && line) content = { key: 'work', who: line.thread.agentId, text: line.who, sub: line.progress };
  else if (now) content = { ...texts[now.why]!, sub: line?.progress };
  // Which run it is is not known: then neither how many of it are done, nor whether its receipt waits for somebody.
  const place = unplacedAmong(latestThreads);
  if (place && content?.key === 'work') content.sub = NOT_KNOWN[place];
  else if (place && (!content || content.key === 'wrap')) content = { key: 'place', text: `眼下没有人在做；刚才的活${NOT_KNOWN[place]}${place === 'unread' ? '，还不知道要不要你处理' : ''}` };
  // The receipts tell what waits for the user, and that a run is being checked: without them nobody at work is all that is known.
  else if (latestThreads.length > 0 && (unread === 'unread' || (unread && long)) && (!content || content.key === 'wrap')) {
    content = { key: 'receipts', text: `眼下没有人在做；${RECEIPTS_UNREAD[unread]}` };
  }
  if (content && !connected) content = { ...content, text: BEFORE + content.text };
  const tone = connected && now ? now.tone : 'idle';
  const whoAgent = useOfficeStore((s) => s.agents.find((a) => a.id === content?.who));

  return (
    // Always there: whatever becomes of the line after a press, the focus stays here, on no button.
    <div role="group" aria-label="此刻的进展" data-focus-place tabIndex={-1} className="rounded-xl outline-none focus-visible:ring-2 focus-visible:ring-[color:var(--ao-focus-ring)]">
    <AnimatePresence initial={false}>
      {content && (
        <motion.div
          key="running-line"
          initial={{ opacity: 0, y: 6 }}
          animate={{ opacity: 1, y: 0 }}
          exit={{ opacity: 0, y: 6 }}
          transition={MOTION_BASE}
          data-testid={content.key === 'work' ? 'chat-live-task-bar' : 'chat-status-line'}
          className="mb-2 min-h-10 pl-2 pr-1 py-1 rounded-xl ao-glass flex flex-wrap items-center gap-x-2 gap-y-1"
          style={{ ['--ao-dot-ring' as string]: 'var(--ao-bg-surface)' }}
        >
          {whoAgent ? (
            <MemberAvatar agent={whoAgent} size="sm" tone={tone} mark={now?.name} />
          ) : tone !== 'idle' ? (
            <MemberToneMark tone={tone} name={now?.name} className="mx-1" />
          ) : content.key === 'place' || content.key === 'receipts' ? (
            <CircleHelp className="w-3.5 h-3.5 mx-1 shrink-0 text-ao-primary" aria-hidden="true" />
          ) : (
            <span className="w-2 h-2 mx-1.5 rounded-full shrink-0 bg-ao-muted" aria-hidden="true" />
          )}
          <p aria-live="polite" className="flex-1 min-w-[12rem] break-words [text-wrap:pretty] text-ao-body text-ao-primary">
            {content.text}
            {content.sub && <span className="ml-2 text-ao-caption text-ao-muted whitespace-nowrap">{content.sub}</span>}
          </p>
          <div className="ml-auto flex items-center gap-0.5 shrink-0">
            {content.key === 'approve' && (
              <button type="button" onClick={onShowPendingPlan} className={`${quiet} text-ao-primary`}>
                去看看
              </button>
            )}
            {(content.key === 'receipt' || content.key === 'review') && (
              <button type="button" onClick={onShowDelivery} className={`${quiet} text-ao-primary`}>
                去看看
              </button>
            )}
            {line && (
              <>
                <button
                  type="button"
                  data-testid="live-bar-open-terminal"
                  onClick={() => selectThread(line.thread.id, true, true, 'terminal')}
                  title="右边打开终端输出和改动的代码"
                  className={quiet}
                >
                  <SquareTerminal className="w-3.5 h-3.5" aria-hidden="true" />
                  看过程
                </button>
                <button type="button" data-testid="live-bar-open-2d" onClick={() => openStageFloat('2d')} title="谁在做哪件事，画成一张图" className={quiet}>
                  <Network className="w-3.5 h-3.5" aria-hidden="true" />
                  流程图
                </button>
              </>
            )}
            <ReadRunsAgain place={place} />
            {content.key === 'receipts' && unread === 'unread' && (
              <button type="button" data-testid="read-receipts-again" onClick={readReceiptsAgain} className={`${quiet} text-ao-primary`}>
                <RotateCw className="w-3.5 h-3.5" aria-hidden="true" />
                再读一次
              </button>
            )}
            {canStop && (
              <button
                type="button"
                aria-label="全部停止"
                title="让大家都停下，这一轮不再合入"
                onClick={() => void stopAll()}
                className="h-7 px-2 rounded-md flex items-center gap-1 text-ao-caption text-red-600 dark:text-red-400 hover:bg-red-500/10 border border-transparent hover:border-red-500/25 cursor-pointer whitespace-nowrap transition-colors duration-ao-fast"
              >
                <Square className="w-3 h-3 fill-current" aria-hidden="true" />
                全部停止
              </button>
            )}
          </div>
        </motion.div>
      )}
    </AnimatePresence>
    </div>
  );
};
