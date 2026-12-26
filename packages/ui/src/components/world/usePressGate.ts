import { useEffect, type RefObject } from 'react';
import { oneStepPerPress } from '../heldKeys.ts';

/**
 * Inside `container` every Enter and every Space does one step at most, and none while another such key is down
 * (pressGate.ts). For places where a press spends, agrees to or opens something; that a held key presses a button once and
 * sends a form once holds on the whole page without it (heldKeys.ts). Keys are followed on the whole page, so one already
 * down when the focus comes in counts.
 */
export function usePressGate(container: RefObject<HTMLElement | null>): void {
  useEffect(() => oneStepPerPress(() => container.current), [container]);
}
