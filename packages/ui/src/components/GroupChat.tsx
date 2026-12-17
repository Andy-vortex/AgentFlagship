import { useEnabledSkills } from '../store/useEnabledSkills';
import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'framer-motion';
import {
  ArrowUpRight,
  AtSign,
  Box,
  Brain,
  Check,
  ChevronDown,
  Crown,
  FileText,
  Image as ImageIcon,
  LayoutGrid,
  Loader2,
  Paperclip,
  Puzzle,
  Send,
  ShieldCheck,
  Sparkles,
  Terminal,
  Upload,
  Users,
  X,
  Zap,
} from 'lucide-react';
import { assessTaskComplexity, getThinkingLevelMeta, type ThinkingMode } from '@agent-office/shared';
import { ThinkingLevelBadge } from './ThinkingLevelBadge';
import { useOfficeStore } from '../store/useOfficeStore';
import { isVisible } from '../utils/timeline';
import { historyWindow, HISTORY_PAGE_SIZE } from '../utils/historyWindow';
import { RecoveryPanel } from './RecoveryPanel';
import {
  formatBytes,
  formatDuration,
  formatTimeHms,
  getAgentStatusMeta,
  getThreadStatusMeta,
  SPRING_CONFIG,
} from '../utils/format';
import { CliBrandIcon, getCliTheme, getCliTileStyle } from '../utils/cliTheme';
import { groupThreadsIntoRuns } from '../utils/threadBatches';
import { useComposerDraft } from '../store/composerDraft';
import { apiClient } from '../api/client';
import { renderFormattedText } from './ChatStreaming';
import { ExecutionFeedbackCard } from './ExecutionFeedbackCard';
import { StreamingPlanCard, PlanApprovalCard } from './PlanCards';

/**
 * 中间靠下主聊天协作区：
 * - 顶部：横向可滚动「在岗 CLI 矩阵」精致微卡片（Micro-Badges）
 * - 中部：单列居中阅读时间轴（max-w-[820px]）
 * - 底部：居中沉浸式指令发送舱（min-h-[104px] 自动增高至 240px + 快捷键胶囊底栏）
 */
export const GroupChat: React.FC = () => {
  const activeSession = useOfficeStore((s) => s.activeSession);
  const agents = useOfficeStore((s) => s.agents);
  const messages = useOfficeStore((s) => s.messages);
  const recoveryCount = useOfficeStore((s) => s.recoveries.length + s.deliveries.length + Number(!!s.recoveryError));
  const threads = useOfficeStore((s) => s.threads);
  const skills = useEnabledSkills();
  const pendingMentionInsert = useOfficeStore((s) => s.pendingMentionInsert);
  const thinkingMode = useOfficeStore((s) => s.thinkingMode);

  const selectThread = useOfficeStore((s) => s.selectThread);
  const openStageFloat = useOfficeStore((s) => s.openStageFloat);
  const openSettings = useOfficeStore((s) => s.openSettings);
  const sendMessage = useOfficeStore((s) => s.sendMessage);
  const planFocus = useOfficeStore((s) => s.planFocus);
  const setPreviewAttachment = useOfficeStore((s) => s.setPreviewAttachment);
  const setThinkingMode = useOfficeStore((s) => s.setThinkingMode);
  const consumePendingMention = useOfficeStore((s) => s.consumePendingMention);

  const draft = useComposerDraft(activeSession?.id ?? '');
  const { inputText, setInputText, sending, setSending, pendingAttachments, setPendingAttachments } = draft;
  const [draggingOver, setDraggingOver] = useState(false);
  const [thinkingMenuOpen, setThinkingMenuOpen] = useState(false);
  const [prerequisitesActive, setPrerequisitesActive] = useState(true);

  // @ / / Command 快捷补全浮层状态
  const [commandMenu, setCommandMenu] = useState<{
    trigger: '@' | '/';
    query: string;
    startIndex: number;
  } | null>(null);
  const [commandHighlight, setCommandHighlight] = useState(0);

  const timelineScrollRef = useRef<HTMLDivElement | null>(null);
  const timelineEndRef = useRef<HTMLDivElement | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const thinkingDropdownRef = useRef<HTMLDivElement | null>(null);
  const dragCounterRef = useRef(0);

  // 点击外部或按 Esc 自动收起思考档位菜单
  useEffect(() => {
    if (!thinkingMenuOpen) return;
    const onPointerDown = (e: MouseEvent) => {
      if (
        thinkingDropdownRef.current &&
        !thinkingDropdownRef.current.contains(e.target as Node)
      ) {
        setThinkingMenuOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setThinkingMenuOpen(false);
    };
    window.addEventListener('mousedown', onPointerDown);
    window.addEventListener('keydown', onKeyDown);
    return () => {
      window.removeEventListener('mousedown', onPointerDown);
      window.removeEventListener('keydown', onKeyDown);
    };
  }, [thinkingMenuOpen]);

  // 根据输入文本、附件大小与显式 Skill 实时预判复杂度
  const liveComplexity = useMemo(() => {
    const skillMatch = inputText.match(/\/skill:([^\s]+)/);
    const attachmentTotalBytes = pendingAttachments.reduce((sum, item) => sum + item.size, 0);
    return assessTaskComplexity({
      text: inputText,
      attachmentCount: pendingAttachments.length,
      attachmentTotalBytes,
      skillName: skillMatch?.[1],
      mode: thinkingMode,
    });
  }, [inputText, pendingAttachments, thinkingMode]);

  const hasComposerDraft =
    inputText.trim().length > 0 || pendingAttachments.length > 0;

  // 主聊天仅保留：我与主 Agent 对话 + 工作任务汇总反馈（过滤子 Agent 接单卡片与内部返工刷屏）
  const mainChatMessages = useMemo(() => messages.filter(isVisible), [messages]);
  const sessionId = activeSession?.id;
  const history = useOfficeStore(s => s.history);
  const turnPage = useOfficeStore(s => s.turnPage);
  const [historyEnd, setHistoryEnd] = useState<string>();
  const page = useMemo(() => {
    if (!history) return historyWindow(mainChatMessages, historyEnd);
    return {
      visible: mainChatMessages, start: history.start, total: history.total,
      end: history.start + history.ids.length,
      older: history.start > 0 ? history.ids[0] : undefined, newer: history.ids.at(-1),
      pending: mainChatMessages.filter(m => m.planPayload?.status === 'PENDING').length,
    };
  }, [mainChatMessages, historyEnd, history]);
  const pageKey = history && page.end < page.total ? history.ids.at(-1) : historyEnd;
  const browsing = page.end < page.total;
  const followTail = useRef(true);
  const lastMessage = mainChatMessages.at(-1);
  const lastMsgContentLen = lastMessage?.streaming ? lastMessage.content.length : 0;

  useLayoutEffect(() => {
    setHistoryEnd(undefined);
    followTail.current = true;
  }, [sessionId]);

  useLayoutEffect(() => {
    if (historyEnd && !browsing) setHistoryEnd(undefined);
    const scroller = timelineScrollRef.current;
    if (!scroller) return;
    followTail.current = !browsing;
    scroller.scrollTop = browsing ? 0 : scroller.scrollHeight;
  }, [historyEnd, pageKey, browsing, sessionId]);

  useLayoutEffect(() => {
    const scroller = timelineScrollRef.current;
    if (!browsing && scroller && followTail.current) scroller.scrollTop = scroller.scrollHeight;
  }, [browsing, lastMessage?.id, lastMsgContentLen, recoveryCount]);

  // 监听来自全局 ⌘K 面板 / 底部栏等外部组件的文本插入事件
  useEffect(() => {
    const onInsert = (evt: Event) => {
      const detail = (evt as CustomEvent<string | { text?: string }>).detail;
      const text = typeof detail === 'string' ? detail : detail?.text;
      if (!text) return;
      setInputText((prev) => {
        const prefix = prev && !prev.endsWith(' ') ? `${prev} ` : prev;
        return `${prefix}${text}`;
      });
      requestAnimationFrame(() => textareaRef.current?.focus());
    };
    window.addEventListener('ao:insert-composer-text', onInsert);
    return () => window.removeEventListener('ao:insert-composer-text', onInsert);
  }, []);

  // 输入框随内容自动增高（82px 起步，最高 220px）
  useEffect(() => {
    const el = textareaRef.current;
    if (!el) return;
    el.style.height = 'auto';
    const nextHeight = Math.min(220, Math.max(82, el.scrollHeight));
    el.style.height = `${nextHeight}px`;
  }, [inputText]);

  useEffect(() => {
    if (!pendingMentionInsert || !draft.ready) return;
    setInputText((prev) => {
      const prefix = prev && !prev.endsWith(' ') ? `${prev} ` : prev;
      return `${prefix}@${pendingMentionInsert} `;
    });
    consumePendingMention();
    textareaRef.current?.focus();
  }, [pendingMentionInsert, consumePendingMention, draft.ready, setInputText]);

  useEffect(() => {
    if (!planFocus) return;
    const target = document.getElementById('approval-' + planFocus);
    if (!target) return;
    followTail.current = false;
    target.scrollIntoView({ block: 'center' });
    target.focus({ preventScroll: true });
    useOfficeStore.setState({ planFocus: null });
  }, [planFocus, messages]);

  const enabledSkills = useMemo(() => skills.filter((s) => s.enabled), [skills]);
  const enabledPrerequisiteSkills = useMemo(
    () => enabledSkills.filter((s) => s.isPrerequisite),
    [enabledSkills]
  );
  const readyAgents = useMemo(() => agents.filter((a) => a.installed), [agents]);

  const supervisorAgent = useMemo(() => {
    if (!activeSession) return agents.find((a) => a.isSupervisor) ?? agents[0];
    return (
      agents.find((a) => a.id === activeSession.supervisorAgentId) ??
      agents.find((a) => a.isSupervisor) ??
      agents[0]
    );
  }, [agents, activeSession]);

  // 在岗 CLI 矩阵排序：主控最前 -> 已安装优先 -> 名称排序
  const matrixAgents = useMemo(() => {
    return [...agents].sort((a, b) => {
      const aSup = Number(a.id === supervisorAgent?.id);
      const bSup = Number(b.id === supervisorAgent?.id);
      if (aSup !== bSup) return bSup - aSup;
      const aInst = Number(a.installed);
      const bInst = Number(b.installed);
      if (aInst !== bInst) return bInst - aInst;
      return a.displayName.localeCompare(b.displayName);
    });
  }, [agents, supervisorAgent?.id]);

  const commandCandidates = useMemo(() => {
    if (!commandMenu) return [];
    const q = commandMenu.query.toLowerCase();
    if (commandMenu.trigger === '@') {
      return readyAgents
        .filter(
          (a) =>
            a.name.toLowerCase().includes(q) || a.displayName.toLowerCase().includes(q),
        )
        .map((a) => ({
          id: a.id,
          agentId: a.id,
          label: a.displayName,
          subLabel: `@${a.name}`,
          insertText: `@${a.name} `,
          kind: a.kind,
        }));
    }
    return enabledSkills
      .filter(
        (sk) =>
          sk.name.toLowerCase().includes(q) ||
          sk.filename.replace(/\.md$/i, '').toLowerCase().includes(q)
      )
      .map((sk) => {
        const slug = sk.filename.replace(/\.md$/i, '');
        const scopeTag = sk.isPrerequisite
          ? sk.prerequisiteScope === 'supervisor'
            ? '[前置·主控] '
            : sk.prerequisiteScope === 'worker'
              ? '[前置·执行] '
              : '[前置] '
          : '';
        return {
          id: sk.id,
          agentId: undefined,
          label: sk.name,
          subLabel: `${scopeTag}${sk.description || 'Skill SOP'}`,
          insertText: `/skill:${slug} `,
          kind: 'skill' as const,
        };
      });
  }, [commandMenu, readyAgents, enabledSkills]);

  const detectCommandTrigger = (value: string, cursorPos: number) => {
    const beforeCursor = value.slice(0, cursorPos);
    const match = beforeCursor.match(/(?:^|\s)([@/])([^\s]*)$/);
    if (match) {
      const trigger = match[1] as '@' | '/';
      const query = match[2];
      const startIndex = beforeCursor.length - query.length - 1;
      setCommandMenu({ trigger, query, startIndex });
      setCommandHighlight(0);
    } else {
      setCommandMenu(null);
    }
  };

  const applyCommandCandidate = (insertText: string) => {
    if (!commandMenu || !textareaRef.current) return;
    const cursorPos = textareaRef.current.selectionStart ?? inputText.length;
    const before = inputText.slice(0, commandMenu.startIndex);
    const after = inputText.slice(cursorPos);
    const next = `${before}${insertText}${after}`;
    setInputText(next);
    setCommandMenu(null);
    requestAnimationFrame(() => {
      if (!textareaRef.current) return;
      const pos = before.length + insertText.length;
      textareaRef.current.focus();
      textareaRef.current.setSelectionRange(pos, pos);
    });
  };

  const handleUploadFiles = useCallback(
    async (files: FileList | File[]) => {
      const list = Array.from(files);
      if (list.length === 0 || !sessionId || !draft.ready) return;

      for (const file of list) {
        const localId = `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
        const isImage = file.type.startsWith('image/');
        const previewObjectUrl = isImage ? URL.createObjectURL(file) : undefined;

        setPendingAttachments((prev) => [
          ...prev,
          {
            localId,
            fileName: file.name,
            size: file.size,
            uploading: true,
            previewObjectUrl,
          },
        ]);

        try {
          const { attachment: uploaded } = await apiClient.uploadAttachment(sessionId, file);
          setPendingAttachments((prev) =>
            prev.map((item) =>
              item.localId === localId
                ? { ...item, uploading: false, attachment: uploaded }
                : item,
            ),
          );
        } catch (err) {
          setPendingAttachments((prev) =>
            prev.map((item) =>
              item.localId === localId
                ? {
                    ...item,
                    uploading: false,
                    error: err instanceof Error ? err.message : '上传失败',
                  }
                : item,
            ),
          );
        }
      }
    },
    [sessionId, draft.ready, setPendingAttachments],
  );

  const removePendingAttachment = (localId: string) => {
    setPendingAttachments((prev) => {
      const target = prev.find((i) => i.localId === localId);
      if (target?.previewObjectUrl) URL.revokeObjectURL(target.previewObjectUrl);
      return prev.filter((i) => i.localId !== localId);
    });
  };

  const handleSend = async () => {
    const trimmed = inputText.trim();
    const readyAtts = pendingAttachments
      .filter((i) => !i.uploading && i.attachment)
      .map((i) => i.attachment!);

    if (!draft.ready || useOfficeStore.getState().activeSession?.id !== sessionId) return;
    if ((!trimmed && readyAtts.length === 0) || sending) return;
    if (pendingAttachments.some((i) => i.uploading)) return;

    let targetAgentId: string | undefined;
    const mentionMatch = trimmed.match(/@([\w.-]+)/);
    if (mentionMatch) {
      const token = mentionMatch[1].toLowerCase();
      const matched = agents.find(
        (a) =>
          a.name.toLowerCase() === token ||
          a.displayName.toLowerCase() === token ||
          a.id.toLowerCase() === token,
      );
      if (matched) targetAgentId = matched.id;
    }

    let skillName: string | undefined;
    const skillMatch = trimmed.match(/\/skill:([^\s]+)/);
    if (skillMatch) {
      skillName = skillMatch[1];
    }

    setSending(true);
    try {
      await sendMessage({
        content: trimmed || '请查收附件并开始分析。',
        attachmentIds: readyAtts.map((a) => a.id),
        targetAgentId,
        skillName,
        disablePrerequisites: enabledPrerequisiteSkills.length > 0 ? !prerequisitesActive : false,
      });
      pendingAttachments.forEach((item) => {
        if (item.previewObjectUrl) URL.revokeObjectURL(item.previewObjectUrl);
      });
      draft.clearSent(inputText, pendingAttachments);
      if (useOfficeStore.getState().activeSession?.id !== sessionId) return;
      if (history && browsing) void turnPage('latest');
      setHistoryEnd(undefined);
      followTail.current = true;
      timelineEndRef.current?.scrollIntoView({ block: 'end' });
      setCommandMenu(null);
    } catch {
      // A failed send leaves the draft intact; the store displays the error.
    } finally {
      setSending(false);
    }
  };

  const handleTextareaKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (commandMenu && commandCandidates.length > 0) {
      if (e.key === 'ArrowDown') {
        e.preventDefault();
        setCommandHighlight((i) => (i + 1) % commandCandidates.length);
        return;
      }
      if (e.key === 'ArrowUp') {
        e.preventDefault();
        setCommandHighlight((i) => (i - 1 + commandCandidates.length) % commandCandidates.length);
        return;
      }
      if (e.key === 'Enter' || e.key === 'Tab') {
        e.preventDefault();
        applyCommandCandidate(commandCandidates[commandHighlight].insertText);
        return;
      }
      if (e.key === 'Escape') {
        e.preventDefault();
        setCommandMenu(null);
        return;
      }
    }

    if ((e.metaKey || e.ctrlKey) && e.key === 'Enter') {
      e.preventDefault();
      void handleSend();
    }
  };

  const handlePaste = (e: React.ClipboardEvent<HTMLTextAreaElement>) => {
    const items = e.clipboardData?.items;
    if (!items) return;
    const imageFiles: File[] = [];
    for (let i = 0; i < items.length; i += 1) {
      const item = items[i];
      if (item.kind === 'file') {
        const f = item.getAsFile();
        if (f) imageFiles.push(f);
      }
    }
    if (imageFiles.length > 0) {
      e.preventDefault();
      void handleUploadFiles(imageFiles);
    }
  };

  const handleDragEnter = (e: React.DragEvent) => {
    e.preventDefault();
    dragCounterRef.current += 1;
    if (e.dataTransfer.types.includes('Files')) {
      setDraggingOver(true);
    }
  };

  const handleDragLeave = (e: React.DragEvent) => {
    e.preventDefault();
    dragCounterRef.current = Math.max(0, dragCounterRef.current - 1);
    if (dragCounterRef.current === 0) {
      setDraggingOver(false);
    }
  };

  const handleDrop = (e: React.DragEvent) => {
    e.preventDefault();
    dragCounterRef.current = 0;
    setDraggingOver(false);
    if (e.dataTransfer.files && e.dataTransfer.files.length > 0) {
      void handleUploadFiles(e.dataTransfer.files);
    }
  };

  const runBatches = useMemo(() => groupThreadsIntoRuns(threads), [threads]);
  const latestBatch = runBatches[0] ?? null;

  const liveThreads = useMemo(
    () =>
      (latestBatch?.threads ?? []).filter((t) =>
        ['PENDING', 'DISPATCHING', 'RUNNING', 'REVIEWING', 'REWORKING'].includes(t.status),
      ),
    [latestBatch],
  );

  // 历史/旧后端兜底：如果最新轮次已全部完成且消息中未含对应的 EXECUTION_FEEDBACK，则合成一条简洁结果反馈卡
  const showSyntheticLatestFeedback = useMemo(() => {
    if (browsing || !latestBatch || latestBatch.threads.some(t => t.runId?.startsWith('run_plan_')) || latestBatch.threads.length === 0 || liveThreads.length > 0) {
      return false;
    }
    const latestThreadIds = new Set(latestBatch.threads.map((t) => t.id));
    const hasNativeFeedback = mainChatMessages.some(
      (m) =>
        m.type === 'EXECUTION_FEEDBACK' &&
        ((m.linkedThreadId && latestThreadIds.has(m.linkedThreadId)) ||
          m.timestamp >= latestBatch.startedAt),
    );
    return !hasNativeFeedback;
  }, [latestBatch, liveThreads.length, mainChatMessages, browsing]);

  /** 工具底栏点击触发 @ 点名或 / 技能补全菜单 */
  const insertTriggerChar = (trigger: '@' | '/') => {
    const el = textareaRef.current;
    const currentVal = inputText;
    const cursorPos = el ? (el.selectionStart ?? currentVal.length) : currentVal.length;
    const before = currentVal.slice(0, cursorPos);
    const after = currentVal.slice(cursorPos);
    const needsSpace = before.length > 0 && !/\s$/.test(before);
    const inserted = `${needsSpace ? ' ' : ''}${trigger}`;
    const nextVal = `${before}${inserted}${after}`;
    const nextCursor = before.length + inserted.length;
    setInputText(nextVal);
    detectCommandTrigger(nextVal, nextCursor);
    requestAnimationFrame(() => {
      if (!textareaRef.current) return;
      textareaRef.current.focus();
      textareaRef.current.setSelectionRange(nextCursor, nextCursor);
    });
  };

  /** 点击在岗 CLI 微卡片直接插入 @agentName */
  const handleInsertAgentMention = (agentName: string) => {
    setInputText((prev) => {
      const prefix = prev && !prev.endsWith(' ') ? `${prev} ` : prev;
      return `${prefix}@${agentName} `;
    });
    setCommandMenu(null);
    requestAnimationFrame(() => {
      textareaRef.current?.focus();
    });
  };

  const isEmptyState = mainChatMessages.length === 0 && !showSyntheticLatestFeedback && !recoveryCount;

  return (
    <div
      onDragEnter={handleDragEnter}
      onDragOver={(e) => e.preventDefault()}
      onDragLeave={handleDragLeave}
      onDrop={handleDrop}
      className="relative h-full w-full flex flex-col bg-ao-canvas overflow-hidden"
    >
      {/* 主画布中心透明暗标 Logo 水印（空状态清晰低调呈现，对话开始后自动淡隐） */}
      <div
        aria-hidden="true"
        className="pointer-events-none select-none absolute inset-0 z-0 flex flex-col items-center justify-center pb-28 transition-opacity duration-300"
      >
        <img
          src="/agentflagship-watermark.png"
          alt=""
          className={`h-auto transition-all duration-300 ${
            isEmptyState
              ? 'w-[220px] sm:w-[250px] opacity-[0.09] saturate-[0.65] dark:opacity-[0.1] dark:brightness-[2.1] dark:saturate-[0.42]'
              : 'w-[190px] sm:w-[210px] opacity-[0.035] saturate-[0.4] dark:opacity-[0.04] dark:brightness-[2.1] dark:saturate-[0.35]'
          }`}
        />
        {isEmptyState && (
          <span className="mt-3 text-ao-body font-semibold tracking-[0.28em] uppercase text-ao-primary opacity-[0.16] dark:opacity-[0.14]">
            AgentFlagship
          </span>
        )}
      </div>
      {/* 拖拽上传覆盖提示层 */}
      <AnimatePresence>
        {draggingOver && (
          <motion.div
            initial={{ opacity: 0 }}
            animate={{ opacity: 1 }}
            exit={{ opacity: 0 }}
            className="absolute inset-4 z-40 rounded-xl ao-frost border border-dashed border-ao-strong flex flex-col items-center justify-center gap-2 pointer-events-none"
          >
            <Upload className="w-6 h-6 text-ao-secondary" />
            <span className="text-ao-body text-ao-primary font-medium">
              释放以上传开发文档或 UI 截图至当前会话
            </span>
            <span className="text-ao-caption text-ao-muted">
              CLI 主控将直接读取本机绝对路径 · API 模型自动转码注入
            </span>
          </motion.div>
        )}
      </AnimatePresence>

      {/* 顶部「在岗 CLI 矩阵」横向微卡片条（桌面端已收敛至 LeftRail 空间导轨，仅窄屏显示以释放垂直空间） */}
      <div className="md:hidden shrink-0 w-full px-4 sm:px-6 pt-2.5 pb-2 border-b border-ao-hairline bg-ao-canvas">
        <div className="w-full max-w-[820px] mx-auto flex items-center gap-2.5">
          <div className="shrink-0 flex items-center gap-1.5 pr-1">
            <span className="text-ao-caption font-medium text-ao-secondary">在岗 CLI</span>
            <span className="px-1.5 py-0.2 rounded-full bg-ao-elevated border border-ao-hairline text-ao-caption font-mono-tabular text-ao-muted">
              {readyAgents.length}
            </span>
          </div>

          <div
            data-testid="on-duty-cli-matrix"
            className="flex-1 min-w-0 flex items-center gap-2 overflow-x-auto no-scrollbar py-0.5"
          >
            {matrixAgents.map((agent) => {
              const cliTheme = getCliTheme(agent.id || agent.name, agent.kind);
              const statusMeta = getAgentStatusMeta(agent.status);
              const isSupervisor = agent.id === supervisorAgent?.id;
              const isSpinning =
                agent.status === 'RUNNING' ||
                agent.status === 'PLANNING' ||
                agent.status === 'AWAITING_PLAN_APPROVAL';
              const isError = agent.status === 'REWORKING';
              const isIdleReady = agent.installed && agent.status === 'IDLE';

              return (
                <button
                  key={agent.id}
                  type="button"
                  data-testid={`cli-micro-card-${agent.id}`}
                  onClick={() => handleInsertAgentMention(agent.name)}
                  title={`点击插入 @${agent.name}（${statusMeta.label}${agent.installed ? '' : ' · 未安装'}）`}
                  className={`group shrink-0 h-8 pl-1.5 pr-2.5 rounded-lg border bg-ao-surface hover:bg-ao-elevated transition-all flex items-center gap-2 cursor-pointer ${
                    agent.installed
                      ? 'border-ao-hairline hover:border-ao-strong'
                      : 'border-ao-hairline opacity-55'
                  }`}
                >
                  {/* 品牌原生 App Icon 瓷砖底板 */}
                  <span
                    className="w-5 h-5 rounded-[5px] flex items-center justify-center shrink-0"
                    style={getCliTileStyle(cliTheme)}
                  >
                    <CliBrandIcon
                      agentIdOrName={agent.id || agent.name}
                      kind={agent.kind}
                      size={12}
                      onTile
                    />
                  </span>

                  {/* 名称 + 皇冠 */}
                  <span className="text-ao-caption font-medium text-ao-primary whitespace-nowrap">
                    {agent.displayName}
                  </span>
                  {isSupervisor && (
                    <Crown className="w-3 h-3 text-ao-muted shrink-0" aria-label="当前主控" />
                  )}

                  {/* CLI / API 类型角标 */}
                  <span className="text-ao-caption px-1 py-0.2 rounded font-mono-tabular uppercase leading-tight shrink-0 bg-ao-hover text-ao-muted">
                    {cliTheme.badgeLabel}
                  </span>

                  {/* 状态灯：运行中旋转环 / 异常红点 / 空闲绿点 / 离线灰点 */}
                  {isSpinning ? (
                    <Loader2
                      className="w-3 h-3 animate-spin shrink-0"
                      style={{ color: statusMeta.color }}
                      aria-label={statusMeta.label}
                    />
                  ) : (
                    <span
                      className="w-1.5 h-1.5 rounded-full shrink-0"
                      aria-label={statusMeta.label}
                      style={{
                        backgroundColor: isError
                          ? '#EF4444'
                          : isIdleReady
                            ? '#10B981'
                            : '#71717A',
                      }}
                    />
                  )}
                </button>
              );
            })}
          </div>
        </div>
      </div>

      {/* 居中阅读时间轴区（主 Agent 对话 + 工作任务反馈） */}
      {page.total > HISTORY_PAGE_SIZE && (
        <nav aria-label="对话历史" className="relative z-10 flex flex-wrap justify-center items-center gap-x-3 gap-y-1 px-3 py-1.5 text-ao-body text-ao-secondary border-b border-ao-hairline">
          <button type="button" data-testid="history-older" disabled={!page.older}
            className="text-ao-accent disabled:text-ao-muted disabled:opacity-50" onClick={() => history ? void turnPage('older') : setHistoryEnd(page.older)}>较早一页</button>
          <span className="font-mono-tabular">{page.start + 1}–{page.end} / {page.total}</span>
          {browsing && <>
            <button type="button" data-testid="history-newer" className="text-ao-accent" onClick={() => history ? void turnPage('newer') : setHistoryEnd(page.newer)}>较新一页</button>
            <button type="button" data-testid="history-latest" className="text-ao-accent" onClick={() => history ? void turnPage('latest') : setHistoryEnd(undefined)}>
              回到最新（<span>{page.total - page.end} 条</span>）
            </button>
          </>}
          {page.pending > 0 && <button type="button" data-testid="history-pending"
            className="rounded bg-amber-500/10 px-2 py-1 text-amber-700 dark:text-amber-300"
            onClick={() => timelineScrollRef.current?.querySelector('[data-pending-plan]')?.scrollIntoView({ block: 'start' })}>
            待确认方案 · {page.pending}（跨页保留）
          </button>}
        </nav>
      )}
      <div ref={timelineScrollRef} className="relative z-10 flex-1 min-h-0 overflow-y-auto px-4 sm:px-6"
        onScroll={e => {
          const el = e.currentTarget;
          followTail.current = el.scrollHeight - el.scrollTop - el.clientHeight < 140;
        }}>
        <div className="w-full max-w-[840px] mx-auto h-full flex flex-col">
          {isEmptyState ? (
            <div className="flex-1 min-h-[120px]" />
          ) : (
            <div className="py-5 space-y-4">
              {page.visible.map((msg, msgIndex) => {
                // 1. 用户指令条目：右对齐主题色气泡，与左侧 Agent 回复形成清晰「一问一答」视觉分区
                if (msg.type === 'USER_TEXT') {
                  return (
                    <div
                      key={msg.id}
                      className={`flex flex-col items-end ${
                        msgIndex > 0 ? 'pt-4 border-t border-ao-hairline' : ''
                      }`}
                    >
                      <div className="max-w-[84%] rounded-2xl rounded-tr-sm px-4 py-2.5 bg-ao-elevated space-y-1.5">
                        <div className="flex items-center justify-end gap-2">
                          {msg.skillUsed && (
                            <span className="text-ao-caption px-1.5 py-0.2 rounded bg-ao-elevated border border-ao-hairline text-amber-700 dark:text-amber-300 font-mono-tabular">
                              /skill:{msg.skillUsed}
                            </span>
                          )}
                          <span className="text-ao-caption font-semibold text-ao-accent">
                            我
                          </span>
                          <span className="text-ao-caption text-ao-muted font-mono-tabular">
                            {formatTimeHms(msg.timestamp)}
                          </span>
                        </div>
                        <div className="text-ao-title text-ao-primary leading-[1.65] whitespace-pre-wrap break-words">
                          {renderFormattedText(msg.content)}
                        </div>

                        {msg.attachments && msg.attachments.length > 0 && (
                          <div className="pt-1 flex flex-wrap justify-end gap-1.5">
                            {msg.attachments.map((att) => (
                              <button
                                key={att.id}
                                type="button"
                                onClick={() => setPreviewAttachment(att)}
                                className="h-7 px-2.5 rounded-md bg-ao-surface hover:bg-ao-elevated border border-ao-hairline hover:border-ao-strong flex items-center gap-1.5 text-ao-caption text-ao-secondary hover:text-ao-primary transition-colors cursor-pointer"
                              >
                                {att.kind === 'image' ? (
                                  <ImageIcon className="w-3.5 h-3.5 text-ao-muted" />
                                ) : (
                                  <FileText className="w-3.5 h-3.5 text-ao-muted" />
                                )}
                                <span className="truncate max-w-[180px]">{att.originalName}</span>
                                <span className="text-ao-caption text-ao-muted font-mono-tabular">
                                  {formatBytes(att.size)}
                                </span>
                              </button>
                            ))}
                          </div>
                        )}
                      </div>
                    </div>
                  );
                }

                // 2. 方案确认单 / 主控规划卡片（含流式规划中状态）
                if (msg.type === 'SUPERVISOR_PLAN' && !msg.planPayload) {
                  return <StreamingPlanCard key={msg.id} message={msg} />;
                }

                if (
                  (msg.type === 'PLAN_APPROVAL_CARD' || msg.type === 'SUPERVISOR_PLAN') &&
                  msg.planPayload
                ) {
                  return <div key={JSON.stringify([msg.sessionId,msg.id,msg.planPayload.planId,msg.planPayload.revisionCount])}
                    id={'approval-' + msg.id} tabIndex={-1} className="rounded-xl focus:outline-sky-500">
                    <PlanApprovalCard message={msg} plan={msg.planPayload} />
                  </div>;
                }

                // 3. 主 Agent 工作任务完成汇报卡片（保留完整模型回答与代码块，支持展开全文）
                if (msg.type === 'EXECUTION_FEEDBACK') {
                  return <ExecutionFeedbackCard key={msg.id} message={msg} />;
                }

                // 4. 必要全局系统事件条目
                return (
                  <div
                    key={msg.id}
                    className="flex items-baseline gap-2.5 text-ao-body text-ao-muted pl-1"
                  >
                    <span className="text-ao-caption text-ao-muted font-mono-tabular shrink-0">
                      {formatTimeHms(msg.timestamp)}
                    </span>
                    <span className="leading-relaxed break-words">{msg.content}</span>
                  </div>
                );
              })}

              {/* 历史/旧内核最新轮次结果汇报兜底卡片（纯净自然语言，无终端黑框） */}
              {showSyntheticLatestFeedback && latestBatch && (
                <div
                  data-testid="synthetic-run-feedback-card"
                  className="bg-ao-surface border border-ao-hairline rounded-lg overflow-hidden"
                >
                  <div
                    className="h-[2px] w-full"
                    style={{
                      backgroundColor: latestBatch.threads.some((t) => t.status === 'FAILED')
                        ? '#F59E0B'
                        : '#10B981',
                    }}
                  />
                  <div className="px-3.5 py-2 border-b border-ao-hairline flex flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-2 text-ao-body">
                      <Crown className="w-3.5 h-3.5 text-ao-muted shrink-0" />
                      <span className="font-semibold text-ao-primary">
                        {supervisorAgent?.displayName || '主控 Agent'} · 工作任务汇报（
                        {latestBatch.threads.filter((t) => t.status === 'DONE').length}/
                        {latestBatch.threads.length} 项完成）
                      </span>
                    </div>
                    <div className="flex items-center gap-1.5">
                      <button
                        type="button"
                        onClick={() => openStageFloat('2d')}
                        className="h-6 px-2 rounded bg-ao-canvas hover:bg-ao-active border border-ao-hairline text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 cursor-pointer"
                      >
                        <LayoutGrid className="w-3 h-3 text-ao-accent" />
                        <span>2D 路由</span>
                      </button>
                      <button
                        type="button"
                        onClick={() => openStageFloat('list')}
                        className="h-6 px-2 rounded bg-ao-canvas hover:bg-ao-active border border-ao-hairline text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 cursor-pointer"
                      >
                        <Users className="w-3 h-3 text-ao-muted" />
                        <span>完整列表</span>
                      </button>
                    </div>
                  </div>
                  <div className="px-3.5 py-2.5 space-y-2 text-ao-body">
                    {latestBatch.threads.map((thr) => {
                      const st = getThreadStatusMeta(thr.status);
                      const dur = thr.receipt?.durationMs
                        ? formatDuration(thr.receipt.durationMs)
                        : '--';
                      return (
                        <div
                          key={thr.id}
                          className="p-2.5 rounded-md bg-ao-canvas border border-ao-hairline flex flex-wrap items-center justify-between gap-2"
                        >
                          <div className="min-w-0 flex-1 space-y-0.5">
                            <div className="flex items-center gap-2">
                              <span
                                className="text-ao-caption font-medium shrink-0"
                                style={{ color: st.color }}
                              >
                                {thr.status === 'DONE' ? '✅' : '❌'} {st.label}
                              </span>
                              <span className="font-medium text-ao-primary truncate">
                                {thr.agentName} · {thr.title}
                              </span>
                              <span className="text-ao-caption text-ao-muted font-mono-tabular shrink-0">
                                ({dur})
                              </span>
                            </div>
                            {thr.receipt?.summary && (
                              <div className="text-ao-caption text-ao-secondary">
                                {thr.receipt.summary}
                              </div>
                            )}
                          </div>
                          <div className="flex items-center gap-1.5 shrink-0 text-ao-caption">
                            <button
                              type="button"
                              onClick={() => selectThread(thr.id, true, true, 'receipt')}
                              className="h-6 px-2 rounded bg-ao-surface hover:bg-ao-active border border-ao-hairline text-emerald-600 dark:text-emerald-400 cursor-pointer"
                            >
                              代码工作树
                            </button>
                            <button
                              type="button"
                              onClick={() => selectThread(thr.id, true, true, 'terminal')}
                              className="h-6 px-2 rounded bg-ao-surface hover:bg-ao-active border border-ao-hairline text-ao-secondary hover:text-ao-primary cursor-pointer"
                            >
                              终端
                            </button>
                          </div>
                        </div>
                      );
                    })}
                  </div>
                </div>
              )}
              <RecoveryPanel />
              <div ref={timelineEndRef} />
            </div>
          )}
        </div>
      </div>

      {/* 底部居中悬浮指令输入舱 */}
      <div className="relative z-10 shrink-0 w-full px-4 sm:px-6 pb-4 pt-2">
        <div className="w-full max-w-[840px] mx-auto relative space-y-2">
          {/* 实时执行中任务自然语言进度条：主聊天区不暴露终端原始命令，需要时一键展开右栏终端与工作树 */}
          {liveThreads.length > 0 && (
            <div
              data-testid="chat-live-task-bar"
              className="px-3 py-2 rounded-lg bg-ao-surface border border-ao-hairline flex flex-wrap items-center justify-between gap-2 text-ao-caption"
            >
              <div className="flex items-center gap-2 min-w-0 flex-1">
                <Loader2 className="w-3.5 h-3.5 animate-spin text-emerald-500 shrink-0" />
                <span className="font-medium text-ao-primary truncate">
                  主控正在协同 {liveThreads.map((t) => t.agentName).join(' · ')} 推进工作任务...
                </span>
                <span className="text-ao-muted font-mono-tabular shrink-0">
                  {Math.round(
                    liveThreads.reduce((sum, t) => sum + t.progress, 0) / liveThreads.length,
                  )}
                  %
                </span>
              </div>

              <div className="flex items-center gap-1.5 shrink-0">
                <button
                  type="button"
                  data-testid="live-bar-open-2d"
                  onClick={() => openStageFloat('2d')}
                  className="h-6 px-2 rounded bg-ao-canvas hover:bg-ao-active border border-ao-hairline text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 cursor-pointer"
                >
                  <LayoutGrid className="w-3 h-3 text-ao-accent" />
                  <span>2D 路由</span>
                </button>
                <button
                  type="button"
                  data-testid="live-bar-open-3d"
                  onClick={() => openStageFloat('3d')}
                  className="h-6 px-2 rounded bg-ao-canvas hover:bg-ao-active border border-ao-hairline text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 cursor-pointer"
                >
                  <Box className="w-3 h-3 text-ao-accent" />
                  <span>3D 办公室</span>
                </button>
                <button
                  type="button"
                  data-testid="live-bar-open-terminal"
                  onClick={() => selectThread(liveThreads[0].id, true, true, 'terminal')}
                  className="h-6 px-2 rounded bg-ao-canvas hover:bg-ao-active border border-ao-hairline text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 cursor-pointer"
                >
                  <Terminal className="w-3 h-3 text-ao-muted" />
                  <span>右侧终端与代码树</span>
                </button>
              </div>
            </div>
          )}
          {/* @ / / Command 快捷补全浮层 */}
          <AnimatePresence>
            {commandMenu && commandCandidates.length > 0 && (
              <motion.div
                initial={{ opacity: 0, y: 6 }}
                animate={{ opacity: 1, y: 0 }}
                exit={{ opacity: 0, y: 6 }}
                transition={SPRING_CONFIG}
                className="absolute left-0 right-0 bottom-full mb-2 bg-ao-surface border border-ao-hairline rounded-lg shadow-ao-card overflow-hidden z-30"
              >
                <div className="px-3 py-1.5 border-b border-ao-hairline flex items-center justify-between text-ao-caption text-ao-muted">
                  <span>
                    {commandMenu.trigger === '@' ? '点名直通智能体' : '挂载 Skill 技能 SOP'}
                  </span>
                  <span className="font-mono-tabular">↑↓ / ↵</span>
                </div>
                <div className="max-h-[190px] overflow-y-auto py-1">
                  {commandCandidates.map((cand, idx) => (
                    <button
                      key={cand.id}
                      type="button"
                      onMouseEnter={() => setCommandHighlight(idx)}
                      onClick={() => applyCommandCandidate(cand.insertText)}
                      className={`w-full px-3 py-1.5 flex items-center justify-between text-left text-ao-body cursor-pointer ${
                        idx === commandHighlight ? 'bg-ao-active' : 'hover:bg-ao-hover'
                      }`}
                    >
                      <div className="flex items-center gap-2 min-w-0">
                        {cand.kind === 'skill' ? (
                          <Puzzle className="w-3.5 h-3.5 text-ao-muted shrink-0" />
                        ) : (
                          <CliBrandIcon
                            agentIdOrName={cand.agentId || cand.label}
                            kind={cand.kind}
                            size={13}
                            className="shrink-0"
                          />
                        )}
                        <span className="text-ao-primary font-medium truncate">{cand.label}</span>
                        <span className="text-ao-caption text-ao-muted font-mono-tabular truncate">
                          {cand.subLabel}
                        </span>
                      </div>
                      <span className="text-ao-caption text-ao-muted font-mono-tabular uppercase shrink-0">
                        {cand.kind}
                      </span>
                    </button>
                  ))}
                </div>
              </motion.div>
            )}
          </AnimatePresence>

          {/* 沉浸式悬浮指令输入舱 */}
          <div
            data-testid="immersive-composer"
            className="rounded-2xl bg-ao-surface border border-ao-hairline ao-composer-shell transition-all"
          >
            {/* 待发送附件胶囊条 */}
            <AnimatePresence>
              {pendingAttachments.length > 0 && (
                <motion.div
                  initial={{ opacity: 0, height: 0 }}
                  animate={{ opacity: 1, height: 'auto' }}
                  exit={{ opacity: 0, height: 0 }}
                  className="px-3.5 pt-2.5 flex flex-wrap gap-1.5"
                >
                  {pendingAttachments.map((item) => (
                    <div
                      key={item.localId}
                      className="h-7 pl-1.5 pr-1 rounded-md bg-ao-elevated border border-ao-hairline flex items-center gap-1.5 text-ao-caption"
                    >
                      {item.previewObjectUrl ? (
                        <img
                          src={item.previewObjectUrl}
                          alt={item.fileName}
                          onClick={() => item.attachment && setPreviewAttachment(item.attachment)}
                          className="w-4 h-4 rounded-sm object-cover cursor-pointer"
                        />
                      ) : (
                        <FileText className="w-3.5 h-3.5 text-ao-muted" />
                      )}

                      <button
                        type="button"
                        onClick={() => item.attachment && setPreviewAttachment(item.attachment)}
                        className="text-ao-primary truncate max-w-[140px] hover:underline cursor-pointer"
                      >
                        {item.fileName}
                      </button>

                      <span className="text-ao-caption text-ao-muted font-mono-tabular">
                        {item.uploading
                          ? '上传中…'
                          : item.error
                            ? '失败'
                            : formatBytes(item.size)}
                      </span>

                      <button
                        type="button"
                        aria-label={`移除附件 ${item.fileName}`}
                        onClick={() => removePendingAttachment(item.localId)}
                        className="p-0.5 text-ao-muted hover:text-ao-primary cursor-pointer"
                      >
                        <X className="w-3 h-3" />
                      </button>
                    </div>
                  ))}
                </motion.div>
              )}
            </AnimatePresence>

            {draft.status === 'failed' && <button type="button" onClick={draft.retry} role="alert"
              className="text-ao-body px-4 py-1 text-amber-600 dark:text-amber-400">草稿未同步：{draft.error} · 重试</button>}
            {/* 宽敞多行指令输入框（min-h-[82px]，随内容自动撑高至 220px） */}
            <textarea
              ref={textareaRef}
              disabled={!draft.ready}
              data-testid="composer-textarea"
              aria-label="研发指令输入框"
              data-draft={draft.status}
              value={inputText}
              onChange={(e) => {
                const val = e.target.value;
                setInputText(val);
                detectCommandTrigger(val, e.target.selectionStart ?? val.length);
              }}
              onKeyDown={handleTextareaKeyDown}
              onPaste={handlePaste}
              placeholder="输入研发指令，@点名直通 Agent，/ 选择 Skill，或直接拖入 SPEC 文档与 UI 截图..."
              className="w-full min-h-[84px] max-h-[220px] bg-transparent px-4 pt-3.5 pb-2 text-ao-title leading-[1.65] text-ao-primary placeholder:text-ao-muted outline-none resize-none overflow-y-auto"
            />

            {/* 轻量工具底栏：左侧无框幽灵微按钮 + 右侧紧凑高对比 发送 ⌘⏎ */}
            <div className="px-3.5 pb-2.5 pt-2 border-t border-ao-hairline flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-1">
                {/* 隐藏文件选择器 */}
                <input
                  ref={fileInputRef}
                  type="file"
                  multiple
                  className="hidden"
                  onChange={(e) => {
                    if (e.target.files) void handleUploadFiles(e.target.files);
                    e.target.value = '';
                  }}
                />

                {/* 微按钮 1：@ 点名 */}
                <button
                  type="button"
                  data-testid="composer-pill-mention"
                  onClick={() => insertTriggerChar('@')}
                  title="插入 @ 点名直通智能体"
                  className="h-7 px-2.5 rounded-md hover:bg-ao-hover text-ao-body text-ao-secondary hover:text-ao-primary flex items-center gap-1 transition-colors cursor-pointer"
                >
                  <AtSign className="w-3.5 h-3.5 text-ao-muted" />
                  <span>点名</span>
                </button>

                {/* 微按钮 2：技能 SOP */}
                <button
                  type="button"
                  data-testid="composer-pill-skill"
                  onClick={() => insertTriggerChar('/')}
                  title="选择或挂载 Skill 技能 SOP"
                  className="h-7 px-2.5 rounded-md hover:bg-ao-hover text-ao-body text-ao-secondary hover:text-ao-primary flex items-center gap-1 transition-colors cursor-pointer"
                >
                  <Puzzle className="w-3.5 h-3.5 text-ao-muted" />
                  <span>技能</span>
                </button>

                {/* 微按钮 2.5：前置规范快捷开关 */}
                {enabledPrerequisiteSkills.length > 0 ? (
                  <button
                    type="button"
                    data-testid="composer-pill-prerequisites"
                    onClick={() => setPrerequisitesActive((v) => !v)}
                    title={
                      prerequisitesActive
                        ? `当前已启用 ${enabledPrerequisiteSkills.length} 项前置技能（${enabledPrerequisiteSkills
                            .map((s) => s.name)
                            .join('、')}），点击可在本轮临时暂停自动注入`
                        : '前置技能已在本轮暂停注入，点击恢复自动注入'
                    }
                    className={`h-7 px-2.5 rounded-md text-ao-body flex items-center gap-1 transition-colors whitespace-nowrap cursor-pointer ${
                      prerequisitesActive
                        ? 'bg-amber-500/12 hover:bg-amber-500/20 text-amber-700 dark:text-amber-300'
                        : 'hover:bg-ao-hover text-ao-muted hover:text-ao-primary'
                    }`}
                  >
                    <ShieldCheck
                      className={`w-3.5 h-3.5 shrink-0 ${
                        prerequisitesActive ? 'text-amber-500' : 'text-ao-muted'
                      }`}
                    />
                    <span className="font-mono-tabular">
                      {prerequisitesActive
                        ? `前置·${enabledPrerequisiteSkills.length}`
                        : '前置·暂停'}
                    </span>
                  </button>
                ) : (
                  <button
                    type="button"
                    data-testid="composer-pill-prerequisites-empty"
                    onClick={() => openSettings('skills')}
                    title="暂无启用中的前置技能，点击前往技能库配置"
                    className="h-7 px-2.5 rounded-md hover:bg-ao-hover text-ao-body text-ao-muted hover:text-ao-primary flex items-center gap-1 transition-colors whitespace-nowrap cursor-pointer"
                  >
                    <ShieldCheck className="w-3.5 h-3.5 text-ao-muted shrink-0" />
                    <span>前置</span>
                  </button>
                )}

                {/* 微按钮 3：📎 文档/截图 */}
                <button
                  type="button"
                  data-testid="composer-pill-attachment"
                  aria-label="上传附件文档或截图"
                  onClick={() => fileInputRef.current?.click()}
                  title="上传开发文档或 UI 截图（支持 ⌘V 直接粘贴截图）"
                  className="h-7 px-2.5 rounded-md hover:bg-ao-hover text-ao-body text-ao-secondary hover:text-ao-primary flex items-center gap-1 transition-colors cursor-pointer"
                >
                  <Paperclip className="w-3.5 h-3.5 text-ao-muted" />
                  <span>附件</span>
                </button>

                {/* 微按钮 4：思考强度自适应 / 手动档位选择器 */}
                <div ref={thinkingDropdownRef} className="relative flex items-center gap-1.5">
                  <button
                    type="button"
                    data-testid="composer-thinking-selector"
                    data-thinking-mode={thinkingMode}
                    onClick={() => setThinkingMenuOpen((v) => !v)}
                    title={
                      thinkingMode === 'auto'
                        ? '自适应思考调度：根据发送内容与附件复杂度自动调节模型推理强度'
                        : `已手动锁定思考档位：${getThinkingLevelMeta(thinkingMode).label}`
                    }
                    className="h-7 px-2 rounded-md hover:bg-ao-hover text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 transition-colors whitespace-nowrap cursor-pointer"
                  >
                    {thinkingMode === 'auto' ? (
                      <Sparkles className="w-3.5 h-3.5 text-ao-muted shrink-0" />
                    ) : thinkingMode === 'high' ? (
                      <Brain className="w-3.5 h-3.5 text-ao-muted shrink-0" />
                    ) : thinkingMode === 'low' ? (
                      <Zap className="w-3.5 h-3.5 text-ao-muted shrink-0" />
                    ) : (
                      <Sparkles className="w-3.5 h-3.5 text-ao-muted shrink-0" />
                    )}
                    <span>
                      {thinkingMode === 'auto'
                        ? '思考: 自适应'
                        : `思考: ${getThinkingLevelMeta(thinkingMode).label}`}
                    </span>
                    <ChevronDown
                      className={`w-3 h-3 text-ao-muted transition-transform ${
                        thinkingMenuOpen ? 'rotate-180' : ''
                      }`}
                    />
                  </button>

                  {thinkingMode === 'auto' && hasComposerDraft && (
                    <ThinkingLevelBadge
                      level={liveComplexity.level}
                      prefix="自动 → "
                      reason={`复杂度评分 ${liveComplexity.score}/100 · ${liveComplexity.reasons.join('；')}`}
                      testId="composer-thinking-preview"
                    />
                  )}

                  {thinkingMenuOpen && (
                    <div
                      data-testid="composer-thinking-menu"
                      className="absolute left-0 bottom-full mb-2 z-40 w-[252px] rounded-xl bg-ao-surface border border-ao-hairline shadow-ao-modal p-1.5"
                    >
                      <div className="px-2 py-1 text-ao-caption font-medium text-ao-muted flex items-center justify-between border-b border-ao-hairline mb-1">
                        <span>思考强度与模型调度</span>
                        {thinkingMode === 'auto' && hasComposerDraft && (
                          <span className="font-mono-tabular text-ao-secondary">
                            {liveComplexity.score}分
                          </span>
                        )}
                      </div>
                      {(
                        [
                          {
                            mode: 'auto' as ThinkingMode,
                            title: '自适应调度（推荐）',
                            desc: '按需求复杂度动态匹配快速 / 均衡 / 深度推理',
                            color: '#38BDF8',
                            Icon: Sparkles,
                          },
                          {
                            mode: 'low' as ThinkingMode,
                            title: '快速响应（低推理）',
                            desc: '简短问答或单点修改，低延迟优先',
                            color: '#10B981',
                            Icon: Zap,
                          },
                          {
                            mode: 'medium' as ThinkingMode,
                            title: '均衡思考（标准）',
                            desc: '常规工程实现与缺陷修复默认策略',
                            color: '#38BDF8',
                            Icon: Sparkles,
                          },
                          {
                            mode: 'high' as ThinkingMode,
                            title: '深度思考（高强度）',
                            desc: '锁定高推理预算与更强模型进行复杂推演',
                            color: '#A855F7',
                            Icon: Brain,
                          },
                        ] as const
                      ).map((opt) => {
                        const selected = thinkingMode === opt.mode;
                        return (
                          <button
                            key={opt.mode}
                            type="button"
                            data-testid={`thinking-option-${opt.mode}`}
                            onClick={() => {
                              setThinkingMode(opt.mode);
                              setThinkingMenuOpen(false);
                            }}
                            className={`w-full px-2 py-1.5 rounded-lg text-left flex items-start justify-between gap-2 transition-colors cursor-pointer ${
                              selected ? 'bg-ao-active' : 'hover:bg-ao-hover'
                            }`}
                          >
                            <div className="flex items-start gap-2 min-w-0">
                              <opt.Icon
                                className="w-3.5 h-3.5 mt-0.5 shrink-0"
                                style={{ color: opt.color }}
                              />
                              <div className="min-w-0">
                                <div className="text-ao-body font-medium text-ao-primary leading-tight">
                                  {opt.title}
                                </div>
                                <div className="text-ao-caption text-ao-muted leading-snug mt-0.5">
                                  {opt.desc}
                                </div>
                              </div>
                            </div>
                            {selected && (
                              <Check className="w-3.5 h-3.5 text-ao-accent shrink-0 mt-0.5" />
                            )}
                          </button>
                        );
                      })}
                      <div className="mt-1 pt-1 border-t border-ao-hairline">
                        <button
                          type="button"
                          data-testid="open-routing-settings-from-composer"
                          onClick={() => {
                            setThinkingMenuOpen(false);
                            openSettings('routing');
                          }}
                          className="w-full px-2 py-1 rounded-md text-left text-ao-caption text-ao-secondary hover:text-ao-primary hover:bg-ao-hover flex items-center justify-between cursor-pointer"
                        >
                          <span>配置免费优先与手工兜底模型</span>
                          <ArrowUpRight className="w-3 h-3 text-ao-muted" />
                        </button>
                      </div>
                    </div>
                  )}
                </div>
              </div>

              {/* 右侧：高对比度主色提交按钮 */}
              <button
                type="button"
                data-testid="composer-send-button"
                disabled={
                  !draft.ready || sending ||
                  pendingAttachments.some((i) => i.uploading) ||
                  (!inputText.trim() && pendingAttachments.length === 0)
                }
                onClick={() => void handleSend()}
                className="h-7 px-3 rounded-lg bg-ao-btn hover:bg-ao-btn-hover text-ao-btn-text font-medium text-ao-body flex items-center gap-1.5 transition-colors disabled:opacity-35 disabled:cursor-not-allowed cursor-pointer"
              >
                <Send className="w-3 h-3" />
                <span>发送</span>
                <span className="text-ao-caption opacity-75 font-mono-tabular">⌘⏎</span>
              </button>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
};
