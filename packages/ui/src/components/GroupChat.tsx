import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'framer-motion';
import { Upload, WifiOff } from 'lucide-react';
import type { ChatMessage } from '@agent-office/shared';
import { useOfficeStore } from '../store/useOfficeStore';
import { isVisible } from '../utils/timeline';
import { historyWindow, HISTORY_PAGE_SIZE } from '../utils/historyWindow';
import { groupThreadsIntoRuns, type ThreadRunBatch } from '../utils/threadBatches';
import { MOTION_BASE } from '../utils/motion';
import { pendingCards, sendHint } from '../utils/teamVoice';
import { ChatTimeline, type TimelineItem } from './ChatTimeline';
import { Composer } from './Composer';
import { ConversationHeader } from './ConversationHeader';
import { RunningWorkLine } from './RunningWorkLine';
import { CONNECTION_TEXT } from './connectionText.ts';
import { Tail, readFirst } from '../utils/followTail';
import { useAttachmentUpload } from './useAttachmentUpload';
import { useTeam } from './useTeam';
import { useShownWorldName } from './world/useShownWorldName';
import { WELCOME_FALLBACK, welcomeHeading } from './world/worldName';

/** 把「活分下去」按时间插进消息之间，只插当前这一页时间范围里的。 */
function interleave(messages: ChatMessage[], batches: ThreadRunBatch[], browsing: boolean, firstPage: boolean): TimelineItem[] {
  if (messages.length === 0) return [];
  const from = firstPage ? -Infinity : messages[0].timestamp;
  const to = browsing ? messages[messages.length - 1].timestamp : Infinity;
  const pending = batches.filter((b) => b.startedAt >= from && b.startedAt <= to).sort((a, b) => a.startedAt - b.startedAt);
  const out: TimelineItem[] = [];
  let i = 0;
  for (const msg of messages) {
    while (i < pending.length && pending[i].startedAt < msg.timestamp) out.push({ kind: 'dispatch', batch: pending[i++] });
    out.push({ kind: 'message', msg });
  }
  while (i < pending.length) out.push({ kind: 'dispatch', batch: pending[i++] });
  return out;
}

/** 空着的时候：先说清楚能做什么，再给一个下一步。 */
const EmptyState: React.FC = () => {
  const openSettings = useOfficeStore((s) => s.openSettings);
  const session = useOfficeStore((s) => s.activeSession);
  const { members, leader } = useTeam();
  const world = useShownWorldName(WELCOME_FALLBACK);
  const ready = members.filter((m) => m.presence.tone !== 'absent');
  if (ready.length === 0) {
    return (
      <div className="flex-1 flex flex-col items-center justify-center text-center px-6 py-12">
        <h2 className="text-ao-heading font-semibold text-ao-primary">先请几位成员进来</h2>
        <p className="mt-2 max-w-[420px] text-ao-body text-ao-secondary leading-relaxed">
          成员可以是装在这台电脑上的编程工具，比如 Claude Code、Codex，也可以是接入的在线模型。有了成员，你说一句话，他们会分工去做。
        </p>
        <div className="mt-6 flex items-center gap-2">
          <button type="button" onClick={() => openSettings('cli')} className="h-8 px-4 rounded-lg text-ao-body font-medium ao-btn-primary cursor-pointer">
            添加成员
          </button>
          <button type="button" onClick={() => openSettings('providers')} className="h-8 px-4 rounded-lg text-ao-body text-ao-primary ao-btn cursor-pointer">
            接入在线模型
          </button>
        </div>
      </div>
    );
  }
  return (
    <div className="flex-1 flex flex-col items-center justify-center text-center px-6 py-12">
      <h2
        data-testid="welcome-heading"
        aria-hidden={world.pending ? true : undefined}
        className={`text-ao-heading font-semibold text-ao-primary ${world.pending ? 'invisible' : ''}`}
      >
        {welcomeHeading(world)}
      </h2>
      <p className="mt-2 max-w-[440px] text-ao-body text-ao-secondary leading-relaxed">
        用平常说话的方式写下来就行。{sendHint(leader?.installed ? leader.displayName : undefined, session?.requirePlanApproval ?? true)}。
      </p>
    </div>
  );
};

/** 连不上本机内核时，在对话顶上说一句，并给一个重新连接。 */
const ConnectionNotice: React.FC = () => {
  const ws = useOfficeStore((s) => s.wsStatus);
  const bootstrap = useOfficeStore((s) => s.bootstrap);
  if (ws === 'connected') return null;
  return (
    <div role="status" data-testid="connection-notice" className="shrink-0 min-h-9 py-1 px-4 sm:px-6 flex items-center gap-2 text-ao-body border-b border-ao-hairline text-amber-700 dark:text-amber-300">
      <WifiOff className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
      {/* Two balanced lines when it wraps, so no single character is left alone on the second one. */}
      <span className="flex-1 min-w-0 [text-wrap:balance]">{ws === 'connecting' ? CONNECTION_TEXT.connecting : CONNECTION_TEXT.disconnected}</span>
      {ws === 'disconnected' && (
        <button type="button" onClick={() => void bootstrap()} className="h-7 px-3 rounded-md text-ao-caption text-ao-primary ao-btn cursor-pointer whitespace-nowrap shrink-0">
          重新连接
        </button>
      )}
    </div>
  );
};

/**
 * 对话：你和团队的群聊。上面是对话标题，中间是消息和「谁接手了什么」，
 * 下面是此刻在做的事和输入框。
 */
export const GroupChat: React.FC = () => {
  const activeSession = useOfficeStore((s) => s.activeSession);
  const messages = useOfficeStore((s) => s.messages);
  const threads = useOfficeStore((s) => s.threads);
  const recoveryCount = useOfficeStore((s) => s.recoveries.length + s.deliveries.length + Number(!!s.recoveryError));
  const planFocus = useOfficeStore((s) => s.planFocus);
  const history = useOfficeStore((s) => s.history);
  const turnPage = useOfficeStore((s) => s.turnPage);
  const { leader } = useTeam();
  const sessionId = activeSession?.id;
  const { upload } = useAttachmentUpload(sessionId);

  const [dragging, setDragging] = useState(false);
  const dragDepth = useRef(0);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const endRef = useRef<HTMLDivElement | null>(null);
  const tail = useRef(new Tail());

  const visibleMessages = useMemo(() => messages.filter(isVisible), [messages]);
  const [historyEnd, setHistoryEnd] = useState<string>();
  const page = useMemo(() => {
    if (!history) return historyWindow(visibleMessages, historyEnd);
    return {
      visible: visibleMessages,
      start: history.start,
      total: history.total,
      end: history.start + history.ids.length,
      older: history.start > 0 ? history.ids[0] : undefined,
      newer: history.ids.at(-1),
      pending: visibleMessages.filter((m) => m.planPayload?.status === 'PENDING').length,
    };
  }, [visibleMessages, historyEnd, history]);
  const pageKey = history && page.end < page.total ? history.ids.at(-1) : historyEnd;
  const browsing = page.end < page.total;
  const last = visibleMessages.at(-1);
  const lastLen = last?.streaming ? last.content.length : 0;

  const batches = useMemo(() => groupThreadsIntoRuns(threads), [threads]);
  const latest = batches[0] ?? null;
  const liveCount = (latest?.threads ?? []).filter((t) => ['PENDING', 'DISPATCHING', 'RUNNING', 'REVIEWING', 'REWORKING'].includes(t.status)).length;

  // 旧记录兜底：最新一轮都结束了却没有总结消息时，补一段结果
  const showRunSummary = useMemo(() => {
    if (browsing || !latest || latest.index === null || latest.threads.length === 0 || liveCount > 0) return false;
    if (latest.threads.some((t) => t.runId?.startsWith('run_plan_'))) return false;
    const ids = new Set(latest.threads.map((t) => t.id));
    return !visibleMessages.some(
      (m) => m.type === 'EXECUTION_FEEDBACK' && ((m.linkedThreadId && ids.has(m.linkedThreadId)) || m.timestamp >= latest.startedAt),
    );
  }, [browsing, latest, liveCount, visibleMessages]);

  const items = useMemo(() => interleave(page.visible, batches, browsing, page.start === 0), [page.visible, page.start, batches, browsing]);

  // 换会话时回到最新一页；翻到的那页已经是最新时也不再记着它。在渲染时调整，不在 effect 里同步 setState。
  const [historySession, setHistorySession] = useState(sessionId);
  if (historySession !== sessionId) {
    setHistorySession(sessionId);
    setHistoryEnd(undefined);
  } else if (historyEnd && !browsing) {
    setHistoryEnd(undefined);
  }

  useLayoutEffect(() => {
    tail.current.following = true;
  }, [sessionId]);

  useLayoutEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    tail.current.following = !browsing;
    el.scrollTop = 0;
    if (!browsing) tail.current.toEnd(el, readFirst(el));
  }, [historyEnd, pageKey, browsing, sessionId]);

  useLayoutEffect(() => {
    const el = scrollRef.current;
    if (!browsing && el && tail.current.following) tail.current.toEnd(el, readFirst(el));
  }, [browsing, last?.id, lastLen, recoveryCount, threads.length]);

  // Content that grows after it is shown (the delivery board loading, a card opening, the window getting
  // shorter) keeps the newest message in view while the reader is at the bottom, so the last line is never
  // left half under the edge.
  const contentRef = useRef<HTMLDivElement | null>(null);
  useEffect(() => (scrollRef.current ? tail.current.listen(scrollRef.current) : undefined), []);
  useEffect(() => {
    const el = scrollRef.current;
    const content = contentRef.current;
    if (!el || !content || typeof ResizeObserver === 'undefined') return;
    const keep = () => {
      if (!browsing && tail.current.following) tail.current.toEnd(el, readFirst(el));
    };
    const observer = new ResizeObserver(keep);
    observer.observe(content);
    observer.observe(el);
    return () => observer.disconnect();
  }, [browsing]);

  useEffect(() => {
    if (!planFocus) return;
    const target = document.getElementById('approval-' + planFocus);
    if (!target) return;
    tail.current.following = false;
    target.scrollIntoView({ block: 'center' });
    target.focus({ preventScroll: true });
    useOfficeStore.setState({ planFocus: null });
  }, [planFocus, messages]);

  const onSent = useCallback(() => {
    if (history && browsing) void turnPage('latest');
    setHistoryEnd(undefined);
    tail.current.following = true;
    endRef.current?.scrollIntoView({ block: 'end' });
  }, [history, browsing, turnPage]);

  const scrollTo = useCallback((selector: string) => {
    const el = scrollRef.current?.querySelector(selector);
    if (!el) return;
    tail.current.following = false;
    el.scrollIntoView({ block: 'center', behavior: 'smooth' });
  }, []);

  const onShowPendingPlan = useCallback(() => scrollTo('[data-pending-plan]'), [scrollTo]);
  const onShowDelivery = useCallback(() => scrollTo('[data-reason]'), [scrollTo]);

  const empty = visibleMessages.length === 0 && !showRunSummary && !recoveryCount;

  return (
    <div
      onDragEnter={(e) => {
        e.preventDefault();
        dragDepth.current += 1;
        if (e.dataTransfer.types.includes('Files')) setDragging(true);
      }}
      onDragOver={(e) => e.preventDefault()}
      onDragLeave={(e) => {
        e.preventDefault();
        dragDepth.current = Math.max(0, dragDepth.current - 1);
        if (dragDepth.current === 0) setDragging(false);
      }}
      onDrop={(e) => {
        e.preventDefault();
        dragDepth.current = 0;
        setDragging(false);
        if (e.dataTransfer.files?.length) void upload(e.dataTransfer.files);
      }}
      className="relative h-full w-full flex flex-col overflow-hidden"
    >
      <ConversationHeader />
      <ConnectionNotice />

      <AnimatePresence>
        {dragging && (
          <motion.div
            initial={{ opacity: 0 }}
            animate={{ opacity: 1 }}
            exit={{ opacity: 0 }}
            transition={MOTION_BASE}
            className="absolute inset-4 top-16 z-40 rounded-2xl ao-frost border border-dashed border-ao-strong flex flex-col items-center justify-center gap-2 pointer-events-none"
          >
            <Upload className="w-5 h-5 text-ao-secondary" aria-hidden="true" />
            <span className="text-ao-title text-ao-primary">松手就放进这段对话</span>
            <span className="text-ao-caption text-ao-muted">文档、截图都可以，发出去时一起交给团队</span>
          </motion.div>
        )}
      </AnimatePresence>

      {page.total > HISTORY_PAGE_SIZE && (
        <nav aria-label="对话历史" className="shrink-0 h-9 px-4 flex flex-wrap justify-center items-center gap-x-4 text-ao-caption text-ao-secondary border-b border-ao-hairline">
          <button type="button" data-testid="history-older" disabled={!page.older} className="text-ao-accent disabled:text-ao-muted disabled:opacity-50 cursor-pointer disabled:cursor-default" onClick={() => (history ? void turnPage('older') : setHistoryEnd(page.older))}>
            往前翻
          </button>
          <span className="font-mono-tabular">
            第 {page.start + 1}–{page.end} 条，共 {page.total} 条
          </span>
          {browsing && (
            <>
              <button type="button" data-testid="history-newer" className="text-ao-accent cursor-pointer" onClick={() => (history ? void turnPage('newer') : setHistoryEnd(page.newer))}>
                往后翻
              </button>
              <button type="button" data-testid="history-latest" className="text-ao-accent cursor-pointer" onClick={() => (history ? void turnPage('latest') : setHistoryEnd(undefined))}>
                回到最新（<span>{page.total - page.end} 条</span>）
              </button>
            </>
          )}
          {page.pending > 0 && (
            <button type="button" data-testid="history-pending" className="h-6 px-2 rounded-md bg-amber-500/10 text-amber-700 dark:text-amber-300 cursor-pointer" onClick={() => scrollTo('[data-pending-plan]')}>
              {pendingCards(page.pending, page.visible)}
            </button>
          )}
        </nav>
      )}

      <div
        ref={scrollRef}
        className="flex-1 min-h-0 overflow-y-auto px-4 sm:px-6"
        onScroll={(e) => tail.current.scrolled(e.currentTarget)}
      >
        <div ref={contentRef} className="w-full max-w-[760px] mx-auto min-h-full flex flex-col pb-3">
          {empty ? (
            <EmptyState />
          ) : (
            <ChatTimeline
              items={items}
              leaderId={leader?.id}
              leaderName={leader?.displayName}
              summary={showRunSummary ? latest : null}
              endRef={endRef}
            />
          )}
        </div>
      </div>

      <div className="shrink-0 px-4 sm:px-6 pb-4 pt-2">
        <div className="w-full max-w-[760px] mx-auto">
          <RunningWorkLine onShowPendingPlan={onShowPendingPlan} onShowDelivery={onShowDelivery} />
          <Composer onSent={onSent} />
        </div>
      </div>
    </div>
  );
};
