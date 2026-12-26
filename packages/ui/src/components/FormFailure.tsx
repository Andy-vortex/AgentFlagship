import React, { useEffect, useId, useRef, useState } from 'react';
import { AlertCircle, AlertTriangle } from 'lucide-react';
import { REPORT_HINT, type UiError } from '../api/errors.ts';

interface FormFailureProps {
  headline: string;
  hint?: string;
  testId?: string;
  /** `changed`: somebody else was first, nothing went wrong. Told apart by its sign as well, not by the colour alone. */
  kind?: 'failed' | 'changed';
  className?: string;
  /** The failure itself: its original text can then be unfolded and copied here, where that helps. */
  detail?: Pick<UiError, 'raw' | 'known' | 'report'> | null;
  /** What can be done about it, a button. */
  children?: React.ReactNode;
}

/**
 * What did not work, said next to the button that was to do it. Enter sends a form from any of its fields, so the button
 * may be scrolled out of sight: when this appears it moves itself into view, the focus stays in the field, and role=alert
 * has it read out. The caller takes it away when it tries again, so a second refusal is shown and read again.
 */
export const FormFailure: React.FC<FormFailureProps> = ({ headline, hint, testId, kind = 'failed', className = '', detail, children }) => {
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => { box.current?.scrollIntoView({ block: 'nearest' }); }, []);
  const failed = kind === 'failed';
  const Sign = failed ? AlertCircle : AlertTriangle;
  const raw = detail && (detail.report || !detail.known) ? detail.raw : '';
  return (
    <div className={`px-3 py-2 rounded-md border text-left ${failed ? 'border-red-500/50 bg-red-500/10' : 'border-amber-500/60 bg-amber-500/10'} ${className}`}>
      {/* Only the words are the alert: what can be unfolded below is not read out with them. */}
      <div ref={box} role="alert" data-testid={testId} className={`flex items-start gap-2 ${raw ? 'scroll-mb-16' : 'scroll-mb-2'}`}>
        <Sign className={`mt-0.5 w-3.5 h-3.5 shrink-0 ${failed ? 'text-red-700 dark:text-red-300' : 'text-amber-700 dark:text-amber-300'}`} aria-hidden="true" />
        <div className="min-w-0 flex-1 space-y-1">
          <p className={`text-ao-body font-medium break-words ${failed ? 'text-red-700 dark:text-red-300' : 'text-amber-700 dark:text-amber-300'}`}>{headline}</p>
          {hint && <p className="text-ao-caption text-ao-secondary break-words">{hint}</p>}
          {children}
        </div>
      </div>
      {raw && <Original key={raw} raw={raw} text={[headline, hint, raw].filter(Boolean).join('\n')} report={!!detail?.report} />}
    </div>
  );
};

const SMALL = 'h-6 px-1.5 rounded-md text-ao-caption text-ao-primary underline underline-offset-2 hover:bg-ao-active cursor-pointer';

/** The original text on request, as the bar under the top bar has it (ErrorBanner). Inside forms: neither button sends one. */
const Original: React.FC<{ raw: string; text: string; report: boolean }> = ({ raw, text, report }) => {
  const [open, setOpen] = useState(false);
  const [copied, setCopied] = useState(false);
  const id = useId();
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
    } catch {
      // No clipboard permission: the unfolded text can be selected instead.
      setOpen(true);
    }
  };
  return (
    <div className="mt-1 pl-[22px]">
      <div className="flex flex-wrap items-center gap-x-1">
        {report && <p className="text-ao-caption text-ao-secondary">{REPORT_HINT}</p>}
        <button type="button" data-testid="failure-detail-toggle" aria-expanded={open} aria-controls={open ? id : undefined} onClick={() => setOpen(!open)} className={SMALL}>
          {open ? '收起' : '详情'}
        </button>
        <button type="button" data-testid="failure-detail-copy" onClick={() => void copy()} className={SMALL}>{copied ? '已复制' : '复制'}</button>
        <span role="status" className="sr-only">{copied ? '已复制原始信息' : ''}</span>
      </div>
      {open && (
        <pre id={id} data-testid="failure-detail" className="mt-1 max-h-40 overflow-auto whitespace-pre-wrap break-all font-mono text-ao-caption text-ao-secondary select-text">{raw}</pre>
      )}
    </div>
  );
};
