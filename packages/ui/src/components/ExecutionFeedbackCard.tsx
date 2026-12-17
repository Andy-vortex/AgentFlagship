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
import { formatTimeHms } from '../utils/format';
import { sanitizeSupervisorReport } from './ChatFormatting';
import { buildWorkspaceAssetUrl, createFeedbackMarkdownComponents } from './ChatMarkdown';
import { splitStreamingCodeFence, useSmoothStreamText } from './ChatStreaming';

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
}> = ({ message }) => {
  const openStageFloat = useOfficeStore((s) => s.openStageFloat);
  const selectThread = useOfficeStore((s) => s.selectThread);
  const ptyBuffers = useOfficeStore((s) => s.ptyBuffers);
  const activeSession = useOfficeStore((s) => s.activeSession);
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
        sessionId: activeSession?.id,
        threadId: message.linkedThreadId,
      }),
    [activeSession?.id, message.linkedThreadId],
  );

  const hasWarning =
    !isStreaming &&
    (Boolean(deliveryCheck && !deliveryCheck.passed) ||
      /未合入|未授权|未确认合入|未生成可验收|候选已保留/.test(message.content) ||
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
  const barColor = isStreaming ? '#38BDF8' : hasWarning ? '#F59E0B' : '#10B981';
  const terminalThreadId =
    message.linkedThreadId ||
    (ptyBuffers[SUPERVISOR_STREAM_THREAD_ID] || isStreaming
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

  return (
    <div
      data-testid={`feedback-card-${message.id}`}
      className="bg-ao-surface border border-ao-hairline rounded-xl overflow-hidden"
    >
      {/* 极简顶栏：只保留回复者、状态与时间，工程按钮与核验详情折叠至「过程与工具」 */}
      <div className="px-3.5 py-2 border-b border-ao-hairline flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-x-2 gap-y-1 min-w-0 flex-1 text-ao-body">
          <span
            className={`w-2 h-2 rounded-full shrink-0 ${isStreaming ? 'animate-pulse' : ''}`}
            style={{ backgroundColor: barColor }}
          />
          <span className="font-semibold text-ao-primary break-words">
            {message.senderName || '主控 Agent'}
          </span>
          {isStreaming ? (
            <span className="inline-flex items-center gap-1 px-1.5 py-0.2 rounded-full bg-sky-500/12 border border-sky-500/30 text-ao-caption text-sky-600 dark:text-sky-300 font-medium shrink-0 whitespace-nowrap">
              <span>回复中</span>
            </span>
          ) : hasWarning ? (
            <span className="inline-flex items-center gap-1 px-1.5 py-0.2 rounded-full bg-amber-500/12 border border-amber-500/30 text-ao-caption text-amber-700 dark:text-amber-300 font-medium shrink-0 whitespace-nowrap">
              <span>需关注</span>
            </span>
          ) : null}
          <span className="text-ao-caption text-ao-muted font-mono-tabular shrink-0 whitespace-nowrap">
            {formatTimeHms(message.timestamp)}
          </span>
        </div>
        <div className="flex items-center gap-1.5 shrink-0 ml-auto">
          {isLongReport && (
            <button
              type="button"
              onClick={() => setExpanded((v) => !v)}
              className="h-6 px-2 rounded-md bg-ao-canvas hover:bg-ao-active border border-ao-hairline text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 whitespace-nowrap cursor-pointer"
            >
              <span>{expanded ? '收起' : '展开全文'}</span>
              <ChevronDown
                className={`w-3 h-3 transition-transform ${expanded ? 'rotate-180' : ''}`}
              />
            </button>
          )}
          {hasProcessDrawer && (
            <button
              type="button"
              onClick={() => setShowProcess((v) => !v)}
              className="h-6 px-2 rounded-md bg-ao-canvas hover:bg-ao-active border border-ao-hairline text-ao-caption text-ao-muted hover:text-ao-primary flex items-center gap-1 whitespace-nowrap cursor-pointer"
              title="查看执行过程、交付核验与终端入口"
            >
              <span>{showProcess ? '收起过程' : '过程与工具'}</span>
              <ChevronDown
                className={`w-3 h-3 transition-transform ${showProcess ? 'rotate-180' : ''}`}
              />
            </button>
          )}
        </div>
      </div>

      {/* 可展开的「过程与工具」抽屉（默认收起，保持主界面清爽） */}
      {showProcess && hasProcessDrawer && (
        <div className="px-3.5 py-2.5 border-b border-ao-hairline  space-y-2 text-ao-caption">
          <div className="flex flex-wrap items-center gap-1.5">
            <button
              type="button"
              onClick={() => openStageFloat('2d')}
              className="h-6 px-2 rounded bg-ao-surface hover:bg-ao-active border border-ao-hairline text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 whitespace-nowrap cursor-pointer"
            >
              <LayoutGrid className="w-3 h-3 text-ao-accent" />
              <span>2D 路由</span>
            </button>
            {message.linkedThreadId && !isStreaming && (
              <button
                type="button"
                data-testid="feedback-open-worktree-btn"
                onClick={() => selectThread(message.linkedThreadId!, true, true, 'receipt')}
                className="h-6 px-2 rounded bg-ao-surface hover:bg-ao-active border border-ao-hairline text-ao-caption text-emerald-600 dark:text-emerald-400 hover:text-ao-primary flex items-center gap-1 whitespace-nowrap cursor-pointer"
              >
                <Check className="w-3 h-3" />
                <span>代码工作树</span>
              </button>
            )}
            {terminalThreadId && (
              <button
                type="button"
                data-testid="feedback-open-terminal-btn"
                onClick={() => selectThread(terminalThreadId, true, true, 'terminal')}
                className="h-6 px-2 rounded bg-ao-surface hover:bg-ao-active border border-ao-hairline text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 whitespace-nowrap cursor-pointer"
              >
                <Terminal className="w-3 h-3 text-ao-accent" />
                <span>实时终端</span>
              </button>
            )}
          </div>

          {deliveryCheck && !isStreaming && (
            <div
              data-testid={`delivery-check-bar-${message.id}`}
              className="flex flex-wrap items-center gap-1.5 text-ao-caption"
            >
              <span
                className={`inline-flex items-center gap-1 font-medium ${
                  deliveryCheck.passed
                    ? 'text-emerald-600 dark:text-emerald-400'
                    : 'text-amber-600 dark:text-amber-400'
                }`}
                title={deliveryCheck.summary}
              >
                {deliveryCheck.passed ? (
                  <ShieldCheck className="w-3.5 h-3.5 shrink-0" />
                ) : (
                  <AlertTriangle className="w-3.5 h-3.5 shrink-0" />
                )}
                <span>{deliveryCheck.passed ? '检测到交付产物' : '交付待核实'}</span>
              </span>
              {deliveryCheck.checks
                .filter((c) => c.required || c.ok)
                .map((c) => (
                  <span
                    key={c.kind}
                    title={c.detail}
                    className={`inline-flex items-center gap-1 px-1.5 py-0.2 rounded border text-ao-caption font-mono-tabular ${
                      c.ok
                        ? 'bg-emerald-500/10 border-emerald-500/25 text-emerald-700 dark:text-emerald-300'
                        : 'bg-amber-500/12 border-amber-500/30 text-amber-700 dark:text-amber-300'
                    }`}
                  >
                    <span>{c.ok ? '✓' : '✕'}</span>
                    <span>{c.label}</span>
                    {typeof c.count === 'number' && c.count > 0 && <span>({c.count})</span>}
                  </span>
                ))}
            </div>
          )}

          {processSummary && (
            <div className="pt-1.5 border-t border-ao-hairline ao-markdown text-ao-caption text-ao-secondary">
              <ReactMarkdown remarkPlugins={[remarkGfm]}>{processSummary}</ReactMarkdown>
            </div>
          )}
        </div>
      )}

      {/* 核心回答正文区 */}
      <div
        className={`px-3.5 py-3 ao-markdown text-ao-body overflow-y-auto ${
          expanded || isStreaming ? 'max-h-none' : 'max-h-[460px]'
        }`}
      >
        {managed ? <div className="whitespace-pre-wrap break-words">{answerBody}</div> : isStreaming && !smoothReport ? (
          <div className="flex items-center gap-2 text-ao-body text-ao-muted py-1">
            <Loader2 className="w-3.5 h-3.5 animate-spin text-sky-500" />
            <span>正在接收 Agent 实时流式响应...</span>
          </div>
        ) : (
          <>
            {(streamSplit.prose || !streamSplit.openFence) && (
              <ReactMarkdown
                remarkPlugins={[remarkGfm]}
                components={markdownComponents}
              >
                {streamSplit.prose ||
                  '工作任务已执行完毕，请在右侧工作栏查看详细代码工作树与终端信息。'}
              </ReactMarkdown>
            )}
            {streamSplit.openFence && (
              <div className="my-2 rounded-lg border border-sky-500/30 bg-sky-500/5 overflow-hidden">
                <div className="px-3 py-2 flex flex-wrap items-center justify-between gap-2 text-ao-caption">
                  <div className="flex flex-wrap items-center gap-x-2 gap-y-1 min-w-0 flex-1 text-ao-primary">
                    <Loader2 className="w-3.5 h-3.5 animate-spin text-sky-500 shrink-0" />
                    <span className="font-medium">
                      正在生成 {streamSplit.openFence.lang.toUpperCase()} 成品代码
                    </span>
                    <span className="text-ao-muted font-mono-tabular">
                      {streamSplit.openFence.lines} 行 · {streamSplit.openFence.code.length} 字符（完成后自动可视化预览）
                    </span>
                  </div>
                  <button
                    type="button"
                    onClick={() => setShowStreamingRawCode((v) => !v)}
                    className="h-6 px-2 rounded border border-ao-hairline bg-ao-surface hover:bg-ao-hover text-ao-caption text-ao-secondary hover:text-ao-primary shrink-0 whitespace-nowrap ml-auto cursor-pointer"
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
                className="inline-block w-1.5 h-3.5 ml-1 align-middle bg-sky-500 animate-pulse rounded-xs"
              />
            )}
          </>
        )}
      </div>
      {previewableAssets.length > 0 && !isStreaming && (
        <div className="px-3.5 py-2 border-t border-ao-hairline  flex flex-wrap items-center gap-1.5">
          {previewableAssets.map((asset) => {
            const assetUrl = buildWorkspaceAssetUrl(
              asset.path,
              activeSession?.id,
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
                  <ImageIcon className="w-3 h-3 shrink-0" />
                ) : (
                  <Eye className="w-3 h-3 shrink-0" />
                )}
                <span className="max-w-[160px] truncate">{asset.path}</span>
                <ExternalLink className="w-2.5 h-2.5 shrink-0 opacity-80" />
              </a>
            );
          })}
        </div>
      )}
    </div>
  );
};
