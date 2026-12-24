import React, { useEffect, useRef } from 'react';
import { AlertCircle, AlertTriangle } from 'lucide-react';

interface FormFailureProps {
  headline: string;
  hint?: string;
  testId?: string;
  /** `changed`: somebody else was first, nothing went wrong. Told apart by its sign as well, not by the colour alone. */
  kind?: 'failed' | 'changed';
  className?: string;
  /** What can be done about it, a button. */
  children?: React.ReactNode;
}

/**
 * What did not work, said next to the button that was to do it. Enter sends a form from any of its fields, so the button
 * may be scrolled out of sight: when this appears it moves itself into view, the focus stays in the field, and role=alert
 * has it read out. The caller takes it away when it tries again, so a second refusal is shown and read again.
 */
export const FormFailure: React.FC<FormFailureProps> = ({ headline, hint, testId, kind = 'failed', className = '', children }) => {
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => { box.current?.scrollIntoView({ block: 'nearest' }); }, []);
  const failed = kind === 'failed';
  const Sign = failed ? AlertCircle : AlertTriangle;
  return (
    <div
      ref={box} role="alert" data-testid={testId}
      className={`px-3 py-2 rounded-md border flex items-start gap-2 text-left ${failed ? 'border-red-500/50 bg-red-500/10' : 'border-amber-500/60 bg-amber-500/10'} ${className}`}
    >
      <Sign className={`mt-0.5 w-3.5 h-3.5 shrink-0 ${failed ? 'text-red-700 dark:text-red-300' : 'text-amber-700 dark:text-amber-300'}`} aria-hidden="true" />
      <div className="min-w-0 flex-1 space-y-1">
        <p className={`text-ao-body font-medium break-words ${failed ? 'text-red-700 dark:text-red-300' : 'text-amber-700 dark:text-amber-300'}`}>{headline}</p>
        {hint && <p className="text-ao-caption text-ao-secondary break-words">{hint}</p>}
        {children}
      </div>
    </div>
  );
};
