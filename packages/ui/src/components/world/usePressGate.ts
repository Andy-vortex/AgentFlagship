import { useEffect, type RefObject } from 'react';
import { oneStepPerPress } from '../heldKeys.ts';

/**
 * Inside `container` every Enter and every Space does one step at most, and none while another such key is down
 * (pressGate.ts). Keys are followed on the whole page (heldKeys.ts), so one already down when the focus comes in counts.
 */
export function usePressGate(container: RefObject<HTMLElement | null>): void {
  useEffect(() => oneStepPerPress(() => container.current), [container]);
}
