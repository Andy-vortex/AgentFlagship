import { previewAsset } from './LocalPreview';
import React, { useMemo, useState } from 'react';
import ReactMarkdown from 'react-markdown';
import remarkGfm from 'remark-gfm';
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ExternalLink,
  Eye,
  Image as ImageIcon,
  LayoutGrid,
  Loader2,
  ShieldCheck,
  Terminal,
} from 'lucide-react';
import { SUPERVISOR_STREAM_THREAD_ID, type ChatMessage, type DeliveryVerificationResult } from '@agent-office/shared';
import { useOfficeStore } from '../store/useOfficeStore';
import { sanitizeSupervisorReport } from './ChatFormatting';
import { buildWorkspaceAssetUrl, createFeedbackMarkdownComponents } from './ChatMarkdown';
import { splitStreamingCodeFence, useSmoothStreamText } from './ChatStreaming';
import { MemberMessage, messageAction } from './MemberMessage';

/**
 * 将后端拼接的“系统任务总结头 + #### 💬 执行说明与回答 + 真正正文”拆分：
 * 台前直接呈现真正回答正文，系统总结与子任务清单收进可展开的过程详情。
 */
function splitFeedbackSummaryAndBody(report: string): {
  processSummary: string;
  answerBody: string;
} {
  const trimmed = report.trim();
  if (!trimmed) return { processSummary: '', answerBody: '' };

  // 匹配后端 orchestrator 拼接的标准分隔锚点（---\n#### 💬 ...）
  const headingRegex = /(?:^|\n)(?:---\s*\n+)?####\s*💬[^\n]*\n?/;
  const match = headingRegex.exec(trimmed);
  if (!match || match.index === undefined) {
    return { processSummary: '', answerBody: trimmed };
  }

  const before = trimmed.slice(0, match.index).trim();
  const matchedHeading = match[0];
  const after = trimmed.slice(match.index + matchedHeading.length).trim();

  if (!after) {
    return { processSummary: '', answerBody: trimmed };
  }

  // 若存在多个子任务回答块（仍有后续 #### 💬），保留首块标题便于区分不同 Agent
  const hasMultipleAnswers = /(?:^|\n)####\s*💬/.test(after);
  const answerBody = hasMultipleAnswers
    ? `${matchedHeading.replace(/^\s*---\s*/, '').trim()}\n\n${after}`
    : after;

  return {
    processSummary: before,
    answerBody,
  };
}

/** 工作任务汇报与模型原生回答卡片（极简模式：正文直出，核验与工程入口折叠按需展开） */
export const ExecutionFeedbackCard: React.FC<{
  message: ChatMessage;
}> = React.memo(({ message }) => {
  const openStageFloat = useOfficeStore((s) => s.openStageFloat);
  const selectThread = useOfficeStore((s) => s.selectThread);
  const hasSupervisorPty = useOfficeStore((s) => Boolean(s.ptyBuffers[SUPERVISOR_STREAM_THREAD_ID]));
  const activeSessionId = useOfficeStore((s) => s.activeSession?.id);
  const threads = useOfficeStore((s) => s.threads);
  const [expanded, setExpanded] = useState(false);
  const [showProcess, setShowProcess] = useState(false);
  const [showStreamingRawCode, setShowStreamingRawCode] = useState(false);

  const isStreaming = Boolean(message.streaming);

  const deliveryCheck = useMemo<DeliveryVerificationResult | null>(() => {
    if (isStreaming || !message.linkedThreadId || threads.length === 0) return null;
    const linked = threads.find((t) => t.id === message.linkedThreadId);
    if (!linked) return null;
    const batchThreads = linked.runId
      ? threads.filter((t) => t.runId === linked.runId)
      : [linked];
    const checksList = batchThreads
      .map((t) => t.receipt?.deliveryCheck)
      .filter((d): d is DeliveryVerificationResult => Boolean(d));
    if (checksList.length === 0) return null;
    if (checksList.length === 1) return checksList[0];

    const byKind = new Map<string, DeliveryVerificationResult['checks'][number]>();
    const assetsMap = new Map<string, DeliveryVerificationResult['landedAssets'][number]>();
    const linkSet = new Set<string>();
    const expectedSet = new Set<DeliveryVerificationResult['expectedKinds'][number]>();
    for (const dc of checksList) {
      dc.expectedKinds.forEach((k) => expectedSet.add(k));
      dc.links.forEach((u) => linkSet.add(u));
      dc.landedAssets.forEach((a) => assetsMap.set(a.path, a));
      for (const item of dc.checks) {
        const prev = byKind.get(item.kind);
        if (!prev) {
          byKind.set(item.kind, { ...item });
        } else {
          prev.required = prev.required || item.required;
          prev.ok = prev.ok && item.ok;
          prev.count = (prev.count ?? 0) + (item.count ?? 0);
          prev.detail = `${prev.detail}；${item.detail}`;
        }
      }
    }
    const mergedChecks = Array.from(byKind.values());
    const missingLabels = mergedChecks.filter((c) => c.required && !c.ok).map((c) => c.label);
    const passed = missingLabels.length === 0;
    return {
      passed,
      expectedKinds: Array.from(expectedSet),
      checks: mergedChecks,
      missingLabels,
      links: Array.from(linkSet).slice(0, 12),
      landedAssets: Array.from(assetsMap.values()).slice(0, 12),
      summary: passed ? '多任务交付物均已核验落地' : `缺少或未通过交付项：${missingLabels.join('、')}`,
    };
  }, [isStreaming, message.linkedThreadId, threads]);

  const markdownComponents = useMemo(
    () =>
      createFeedbackMarkdownComponents({
        sessionId: activeSessionId,
        threadId: message.linkedThreadId,
      }),
    [activeSessionId, message.linkedThreadId],
  );

  const hasWarning =
    !isStreaming &&
    (Boolean(deliveryCheck && !deliveryCheck.passed) ||
      /未合入|没有合入|没能确认有没有合入|停在一半|做到一半|未授权|未确认合入|未生成可验收|候选已保留/.test(message.content) ||
      message.content.includes('❌') ||
      message.content.includes('未能完成') ||
      message.content.includes('未能通过') ||
      message.content.includes('⚠️'));
  const managed = threads.some(t => t.id === message.linkedThreadId && t.runId?.startsWith('run_plan_'));
  const cleanedReport = managed ? message.content : sanitizeSupervisorReport(message.content, isStreaming);
  const { processSummary, answerBody } = useMemo(
    () =>
      isStreaming || managed
        ? { processSummary: '', answerBody: cleanedReport }
        : splitFeedbackSummaryAndBody(cleanedReport),
    [cleanedReport, isStreaming, managed],
  );
  const smoothReport = useSmoothStreamText(answerBody, isStreaming);
  const streamSplit = useMemo(
    () => splitStreamingCodeFence(smoothReport, isStreaming),
    [smoothReport, isStreaming],
  );
  const isLongReport = !isStreaming && answerBody.length > 700;
  const terminalThreadId =
    message.linkedThreadId ||
    (hasSupervisorPty || isStreaming
      ? SUPERVISOR_STREAM_THREAD_ID
      : undefined);

  const previewableAssets = useMemo(
    () =>
      (deliveryCheck?.landedAssets ?? []).filter(
        (a) => a.kind === 'image' || a.kind === 'html_svg',
      ),
    [deliveryCheck?.landedAssets],
  );

  const hasProcessDrawer =
    Boolean(processSummary) ||
    Boolean(deliveryCheck && !isStreaming) ||
    Boolean(message.linkedThreadId && !isStreaming) ||
    Boolean(terminalThreadId);

  const btn =
    'h-6 px-2 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 whitespace-nowrap cursor-pointer ao-btn';
  return (
    <MemberMessage
      testId={`feedback-card-${message.id}`}
      senderId={message.senderId}
      name={message.senderName || '带队的成员'}
      timestamp={message.timestamp}
      status={
        isStreaming ? (
          <span className="text-ao-caption text-ao-accent">还在写</span>
        ) : hasWarning ? (
          <span className="text-ao-caption text-amber-700 dark:text-amber-300">有地方要你看一下</span>
        ) : null
      }
      actions={
        <>
          {isLongReport && (
            <button type="button" aria-expanded={expanded} onClick={() => setExpanded((v) => !v)} className={messageAction}>
              <span>{expanded ? '收起' : '展开全文'}</span>
              <ChevronDown className={`w-3 h-3 transition-transform duration-ao-fast ${expanded ? 'rotate-180' : ''}`} aria-hidden="true" />
            </button>
          )}
          {hasProcessDrawer && (
            <button type="button" aria-expanded={showProcess} onClick={() => setShowProcess((v) => !v)} title="怎么做的、交付物核对和终端入口" className={messageAction}>
              <span>{showProcess ? '收起过程' : '看过程'}</span>
              <ChevronDown className={`w-3 h-3 transition-transform duration-ao-fast ${showProcess ? 'rotate-180' : ''}`} aria-hidden="true" />
            </button>
          )}
        </>
      }
    >
    <div className="mt-1 rounded-2xl rounded-tl-md bg-ao-surface border border-ao-hairline overflow-hidden">
      {/* 过程：默认收起 */}
      {showProcess && hasProcessDrawer && (
        <div className="px-4 py-3 border-b border-ao-hairline space-y-2 text-ao-caption">
          <div className="flex flex-wrap items-center gap-1">
            <button type="button" onClick={() => openStageFloat('2d')} className={btn}>
              <LayoutGrid className="w-3 h-3 text-ao-muted" aria-hidden="true" />
              <span>流程图</span>
            </button>
            {message.linkedThreadId && !isStreaming && (
              <button
                type="button"
                data-testid="feedback-open-worktree-btn"
                onClick={() => selectThread(message.linkedThreadId!, true, true, 'receipt')}
                className={btn}
              >
                <Check className="w-3 h-3 text-ao-muted" aria-hidden="true" />
                <span>看改动</span>
              </button>
            )}
            {terminalThreadId && (
              <button
                type="button"
                data-testid="feedback-open-terminal-btn"
                onClick={() => selectThread(terminalThreadId, true, true, 'terminal')}
                className={btn}
              >
                <Terminal className="w-3 h-3 text-ao-muted" aria-hidden="true" />
                <span>看终端输出</span>
              </button>
            )}
          </div>

          {deliveryCheck && !isStreaming && (
            <div
              data-testid={`delivery-check-bar-${message.id}`}
              className="flex flex-wrap items-center gap-1 text-ao-caption"
            >
              <span
                className={`inline-flex items-center gap-1 font-medium ${
                  deliveryCheck.passed
                    ? 'text-emerald-700 dark:text-emerald-400'
                    : 'text-amber-700 dark:text-amber-300'
                }`}
                title={deliveryCheck.summary}
              >
                {deliveryCheck.passed ? (
                  <ShieldCheck className="w-3 h-3 shrink-0" aria-hidden="true" />
                ) : (
                  <AlertTriangle className="w-3 h-3 shrink-0" aria-hidden="true" />
                )}
                <span>{deliveryCheck.passed ? '交付物都找到了' : '交付物还没对上'}</span>
              </span>
              {deliveryCheck.checks
                .filter((c) => c.required || c.ok)
                .map((c) => (
                  <span
                    key={c.kind}
                    title={c.detail}
                    className={`inline-flex items-center gap-1 px-1 rounded text-ao-caption ${
                      c.ok ? 'text-emerald-700 dark:text-emerald-300' : 'text-amber-700 dark:text-amber-300'
                    }`}
                  >
                    <span>{c.ok ? '有' : '缺'}</span>
                    <span>{c.label}</span>
                    {typeof c.count === 'number' && c.count > 0 && <span>({c.count})</span>}
                  </span>
                ))}
            </div>
          )}

          {processSummary && (
            <div className="pt-2 border-t border-ao-hairline ao-markdown text-ao-caption text-ao-secondary">
              <ReactMarkdown remarkPlugins={[remarkGfm]}>{processSummary}</ReactMarkdown>
            </div>
          )}
        </div>
      )}

      {/* 核心回答正文区 */}
      <div
        className={`px-4 py-3 ao-markdown text-ao-body overflow-y-auto ${
          expanded || isStreaming ? 'max-h-none' : 'max-h-[460px]'
        }`}
      >
        {managed ? <div className="whitespace-pre-wrap break-words">{answerBody}</div> : isStreaming && !smoothReport ? (
          <div className="flex items-center gap-2 text-ao-body text-ao-muted py-1">
            <Loader2 className="w-3 h-3 animate-spin text-sky-500" />
            <span>正在写…</span>
          </div>
        ) : (
          <>
            {(streamSplit.prose || !streamSplit.openFence) && (
              <ReactMarkdown
                remarkPlugins={[remarkGfm]}
                components={markdownComponents}
              >
                {streamSplit.prose ||
                  (hasProcessDrawer ? '这次没有写说明。想知道做了什么，可以点「看过程」。' : '这次没有写说明。')}
              </ReactMarkdown>
            )}
            {streamSplit.openFence && (
              <div className="my-2 rounded-lg border border-sky-500/30 bg-sky-500/5 overflow-hidden">
                <div className="px-3 py-2 flex flex-wrap items-center justify-between gap-2 text-ao-caption">
                  <div className="flex flex-wrap items-center gap-x-2 gap-y-1 min-w-0 flex-1 text-ao-primary">
                    <Loader2 className="w-3 h-3 animate-spin text-sky-500 shrink-0" />
                    <span className="font-medium">
                      正在写 {streamSplit.openFence.lang.toUpperCase()} 代码
                    </span>
                    <span className="text-ao-muted font-mono-tabular">
                      {streamSplit.openFence.lines} 行，写完后可以预览
                    </span>
                  </div>
                  <button
                    type="button"
                    onClick={() => setShowStreamingRawCode((v) => !v)}
                    className="h-6 px-2 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary shrink-0 whitespace-nowrap ml-auto cursor-pointer ao-btn"
                  >
                    {showStreamingRawCode ? '隐藏源码' : '查看源码'}
                  </button>
                </div>
                {showStreamingRawCode && (
                  <pre className="px-3 py-2 border-t border-ao-hairline text-ao-caption font-mono-tabular text-ao-secondary max-h-[240px] overflow-y-auto m-0">
                    <code>{streamSplit.openFence.code}</code>
                  </pre>
                )}
              </div>
            )}
            {isStreaming && !streamSplit.openFence && (
              <span
                aria-hidden="true"
                className="inline-block w-1.5 h-3 ml-1 align-middle bg-sky-500 animate-pulse rounded-xs"
              />
            )}
          </>
        )}
      </div>
      {previewableAssets.length > 0 && !isStreaming && (
        <div className="px-4 py-2 border-t border-ao-hairline flex flex-wrap items-center gap-1">
          {previewableAssets.map((asset) => {
            const assetUrl = buildWorkspaceAssetUrl(
              asset.path,
              activeSessionId,
              message.linkedThreadId,
            );
            if (!assetUrl) return null;
            return (
              <a
                key={asset.path}
                href={assetUrl}
                onClick={previewAsset}
                target="_blank"
                rel="noopener noreferrer"
                title={`点击在新窗口预览工作区文件：${asset.path}`}
                className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md border border-sky-500/30 bg-sky-500/10 text-sky-700 dark:text-sky-300 hover:bg-sky-500/20 text-ao-caption font-mono-tabular"
              >
                {asset.kind === 'image' ? (
                  <ImageIcon className="w-2.5 h-2.5 shrink-0" />
                ) : (
                  <Eye className="w-2.5 h-2.5 shrink-0" />
                )}
                <span className="max-w-[160px] truncate">{asset.path}</span>
                <ExternalLink className="w-2 h-2 shrink-0 opacity-80" />
              </a>
            );
          })}
        </div>
      )}
    </div>
    </MemberMessage>
  );
});
