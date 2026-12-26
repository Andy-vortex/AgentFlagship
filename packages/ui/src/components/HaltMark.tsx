import { Pause, StepForward, type LucideIcon } from 'lucide-react';
import type { HaltShape } from '../utils/shownStatus.ts';

/** Two bars: it stands. A bar and a triangle: some of it stands, the rest goes on. Told apart by shape, on any screen and in grey. */
export const HALT_ICONS: Readonly<Record<HaltShape, LucideIcon>> = { pause: Pause, partly: StepForward };

export function HaltMark({ shape, className }: { shape: HaltShape; className?: string }) {
  const Icon = HALT_ICONS[shape];
  return <Icon className={`fill-current ${className ?? ''}`} aria-hidden="true" />;
}
