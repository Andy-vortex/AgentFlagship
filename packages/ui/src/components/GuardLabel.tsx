import React from 'react';
import { Clock } from 'lucide-react';

/** Non-color visual style while a consent guard is in its SEEN cooldown (dashed border + wait cursor). */
export const GUARD_COOLING_CLASS = '!border-dashed opacity-75 cursor-wait';

/**
 * Fixed-size label for a guarded button: both states render the exact same two stacked grid layers
 * in one cell (`[grid-area:1/1]`) and only toggle `invisible` / `aria-hidden`.
 * That structurally guarantees identical width, height, center, and `wordsIn()` across both states.
 */
export const GuardLabel: React.FC<{ label: React.ReactNode; cooling: boolean }> = ({ label, cooling }) => (
  <span className="inline-grid items-center justify-items-center whitespace-nowrap">
    <span
      data-guard-ready=""
      aria-hidden={cooling || undefined}
      className={`[grid-area:1/1] inline-flex items-center justify-center whitespace-nowrap${cooling ? ' invisible' : ''}`}
    >
      {label}
    </span>
    <span
      data-guard-cooling=""
      data-seen-count=""
      aria-hidden={!cooling || undefined}
      className={`[grid-area:1/1] inline-flex items-center justify-center gap-1 whitespace-nowrap${cooling ? '' : ' invisible'}`}
    >
      <Clock className="w-3 h-3 shrink-0" aria-hidden="true" />
      <span>{label}</span>
      <span>（请稍候）</span>
    </span>
  </span>
);
