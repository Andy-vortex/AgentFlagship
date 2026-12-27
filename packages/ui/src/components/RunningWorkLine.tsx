import React from 'react';
import { AnimatePresence, motion } from 'framer-motion';
import { Network, Square, SquareTerminal } from 'lucide-react';
import { useOfficeStore } from '../store/useOfficeStore';
import { MOTION_BASE } from '../utils/motion';
import { isAtWork, isPartlyPaused, isPaused } from '../utils/shownStatus';
import { isLiveThread, workLine } from '../utils/teamVoice';
import { HaltMark } from './HaltMark';
import { MemberAvatar } from './MemberAvatar';
import { useTeam } from './useTeam';
import { useMemberNames } from '../world/hooks';

const ACTIVE = new Set(['DISPATCHING', 'RUNNING', 'REVIEWING', 'REWORKING']);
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
  const { leader, latestThreads, plan } = useTeam();
  const receipt = useOfficeStore((s) => s.deliveries.find((d) => d.runId === latestThreads[0]?.runId));

  const held = useOfficeStore((s) => s.messages.some((m) => m.planPayload?.status === 'PENDING' && m.planPayload.heldTurn));

  const live = latestThreads.filter(isLiveThread);
  const running = latestThreads.filter((t) => ACTIVE.has(t.status)).length;
  const canStop = connected && (running > 0 || session?.planStatus === 'EXECUTING');
  const line = workLine(latestThreads, plan, (id) => nameOf(id).name);
  const leaderName = leader?.displayName ?? '带队的成员';

  const firstThread = live.find(isPartlyPaused) ?? live.find(isAtWork) ?? live.find(isPaused) ?? live[0] ?? latestThreads[0];
  let content: { key: string; who?: string; text: string; sub?: string; tone: 'work' | 'paused' | 'partly' | 'wait' | 'off' } | null = null;
  if (line) {
    content = { key: 'work', who: firstThread?.agentId, text: line.who, sub: line.progress, tone: line.partly ? 'partly' : line.paused ? 'paused' : 'work' };
  } else if (session?.planStatus === 'EXECUTING') {
    // 会话还在执行，但这一轮没有人手上有事：只说这个，不猜带队的在干什么
    content = { key: 'wrap', text: '这一轮还没结束，眼下没有人在做具体的事', tone: 'work' };
  } else if (leader?.status === 'PLANNING' || session?.planStatus === 'PLANNING') {
    content = { key: 'plan', who: leader?.id, text: `${leaderName} 在想怎么拆这件事`, tone: 'work' };
  } else if (session?.planStatus === 'AWAITING_PLAN_APPROVAL' || leader?.status === 'AWAITING_PLAN_APPROVAL') {
    content = { key: 'approve', who: leader?.id, text: held ? '有句到点的话没有自动开始，等你点' : `${leaderName} 拿出了方案，等你点头`, tone: 'wait' };
  } else if (receipt?.attention) {
    content = {
      key: 'receipt',
      text: receipt.integration === 'pending' ? '改动做好了，要不要合进代码由你决定' : '有一步需要你处理一下',
      tone: 'wait',
    };
  } else if (receipt?.review === 'waiting' && receipt.execution === 'returned') {
    content = { key: 'review', text: '活都交回来了，在等验收', tone: 'wait' };
  }

  if (content && !connected) content = { ...content, text: '断开前：' + content.text, tone: 'off' };

  const whoAgent = useOfficeStore((s) => s.agents.find((a) => a.id === content?.who));

  return (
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
            <MemberAvatar agent={whoAgent} size="sm" tone={content.tone === 'work' ? 'working' : content.tone === 'paused' || content.tone === 'partly' ? content.tone : content.tone === 'wait' ? 'waiting' : 'idle'} />
          ) : content.tone === 'paused' || content.tone === 'partly' ? (
            <HaltMark shape={content.tone === 'paused' ? 'pause' : 'partly'} className="w-3 h-3 mx-1 shrink-0 text-ao-primary" />
          ) : (
            <span className={`w-2 h-2 mx-1.5 rounded-full shrink-0 ${content.tone === 'work' ? 'bg-ao-accent-dot ao-breathe' : content.tone === 'wait' ? 'bg-amber-500' : 'bg-ao-muted'}`} aria-hidden="true" />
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
            {content.key === 'work' && firstThread && (
              <>
                <button
                  type="button"
                  data-testid="live-bar-open-terminal"
                  onClick={() => selectThread(firstThread.id, true, true, 'terminal')}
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
  );
};
