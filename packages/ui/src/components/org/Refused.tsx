import React from 'react';
import { AlertTriangle } from 'lucide-react';
import type { Refusal } from './orgImport.ts';

/**
 * Why nothing was done: one sentence, and when there are several faults, a numbered list of all of them. `bounded`: inside a
 * dialog, where a long list scrolls by itself and leaves room for what is below it.
 */
export const Refused: React.FC<{ refusal: Refusal; testId: string; bounded?: boolean; className?: string }> = ({ refusal, testId, bounded = false, className = '' }) => (
  <div role="alert" data-testid={testId} className={`flex items-start gap-1.5 text-ao-body text-red-600 dark:text-red-400 ${className}`}>
    <AlertTriangle className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />
    <div className="min-w-0 flex-1 space-y-1 [overflow-wrap:anywhere]">
      <p>{refusal.text}</p>
      {refusal.items.length > 0 && (
        <ol
          data-testid={`${testId}-list`} aria-label="要改的地方"
          // eslint-disable-next-line jsx-a11y/no-noninteractive-tabindex -- a scrolling text: the arrow keys need it focused
          tabIndex={bounded ? 0 : undefined}
          className={`list-decimal pl-5 space-y-0.5 ${bounded ? 'max-h-[25vh] overflow-y-auto' : ''}`}
        >
          {refusal.items.map((item, i) => <li key={i}>{item}</li>)}
        </ol>
      )}
    </div>
  </div>
);
