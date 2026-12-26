import React, { useId, useState } from 'react';
import { AlertCircle, Check, ChevronDown, ChevronUp, Copy, RefreshCw, X } from 'lucide-react';
import { REPORT_HINT } from '../api/errors';
import { useOfficeStore } from '../store/useOfficeStore';

/**
 * The red bar under the top bar: 「<动作>失败：<原因>」, then what to do, and the original text on request.
 * Everything here is plain text (the kernel's words included); nothing is rendered as HTML.
 */
export const ErrorBanner: React.FC = () => {
  const errorBanner = useOfficeStore((s) => s.errorBanner);
  const errorDetail = useOfficeStore((s) => s.errorDetail);
  const bootstrapped = useOfficeStore((s) => s.bootstrapped);
  const bootstrap = useOfficeStore((s) => s.bootstrap);
  const clearError = useOfficeStore((s) => s.clearError);
  // Collapse again whenever a different error arrives (React's 「reset state on prop change」 pattern).
  const [expandedFor, setExpandedFor] = useState<string | null>(null);
  const [copiedFor, setCopiedFor] = useState<string | null>(null);
  const detailId = useId();
  if (!errorBanner) return null;

  // Detail written by an older error must not be shown under a newer headline set elsewhere.
  const detail = errorDetail && errorDetail.headline === errorBanner ? errorDetail : null;
  const hint = detail && detail.report && detail.raw ? `${detail.hint}${REPORT_HINT}` : detail?.hint;
  const expanded = expandedFor === errorBanner;
  const expandable = Boolean(detail?.raw) || errorBanner.length > 40;
  const copyText = [errorBanner, hint, detail?.raw].filter(Boolean).join('\n');
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(copyText);
      setCopiedFor(errorBanner);
    } catch {
      // No clipboard permission: the expanded text is selectable instead.
      setExpandedFor(errorBanner);
    }
  };

  return (
    <div
      role="alert"
      data-testid="error-banner"
      className="shrink-0 px-4 py-1.5 bg-red-500/10 border-b border-red-500/25 flex items-start justify-between gap-2 text-ao-body text-red-700 dark:text-red-300"
    >
      <div className="flex items-start gap-2 min-w-0">
        <AlertCircle className="w-3 h-3 shrink-0 mt-[3px]" aria-hidden="true" />
        <div className="min-w-0">
          <p data-testid="error-banner-text" title={errorBanner} className={`break-words ${expanded ? '' : 'line-clamp-2'}`}>
            {errorBanner}
          </p>
          {hint && (
            <p data-testid="error-banner-hint" className={`text-ao-caption break-words opacity-90 ${expanded ? '' : 'line-clamp-2'}`}>
              {hint}
            </p>
          )}
          {expanded && detail?.raw && (
            <pre
              id={detailId}
              data-testid="error-banner-detail"
              className="mt-1 max-h-40 overflow-auto whitespace-pre-wrap break-all font-mono text-ao-caption select-text opacity-90"
            >
              {detail.raw}
            </pre>
          )}
        </div>
      </div>
      <div className="flex items-center gap-1.5 shrink-0">
        {!bootstrapped && (
          <button
            type="button"
            onClick={() => void bootstrap()}
            className="h-6 px-2 rounded-md bg-red-500/20 hover:bg-red-500/30 text-ao-caption flex items-center gap-1 cursor-pointer"
          >
            <RefreshCw className="w-2.5 h-2.5" aria-hidden="true" />
            <span>重新连接</span>
          </button>
        )}
        {expandable && (
          <button
            type="button"
            data-testid="error-banner-toggle"
            aria-expanded={expanded}
            aria-controls={expanded && detail?.raw ? detailId : undefined}
            onClick={() => setExpandedFor(expanded ? null : errorBanner)}
            className="h-6 px-1.5 rounded-md hover:bg-red-500/15 text-ao-caption flex items-center gap-0.5 cursor-pointer"
          >
            {expanded ? <ChevronUp className="w-3 h-3" aria-hidden="true" /> : <ChevronDown className="w-3 h-3" aria-hidden="true" />}
            <span>{expanded ? '收起' : '详情'}</span>
          </button>
        )}
        <button
          type="button"
          data-testid="error-banner-copy"
          onClick={() => void copy()}
          className="h-6 px-1.5 rounded-md hover:bg-red-500/15 text-ao-caption flex items-center gap-0.5 cursor-pointer"
        >
          {copiedFor === errorBanner ? <Check className="w-3 h-3" aria-hidden="true" /> : <Copy className="w-3 h-3" aria-hidden="true" />}
          <span>{copiedFor === errorBanner ? '已复制' : '复制'}</span>
        </button>
        <button
          type="button"
          aria-label="关闭错误提示"
          data-testid="error-banner-close"
          onClick={clearError}
          className="h-6 w-6 rounded-md flex items-center justify-center text-red-500 hover:text-red-700 hover:bg-red-500/15 dark:text-red-400 dark:hover:text-red-200 cursor-pointer"
        >
          <X className="w-3 h-3" aria-hidden="true" />
        </button>
      </div>
    </div>
  );
};
