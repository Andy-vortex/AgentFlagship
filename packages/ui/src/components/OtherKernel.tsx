import React, { useSyncExternalStore } from 'react';
import { CircleAlert } from 'lucide-react';
import { kernelVersion } from '../api/session';

/** Whether the kernel has said that it is not the one this UI belongs to: nothing the user agrees to is sent then. */
export const useOtherKernel = (): boolean => useSyncExternalStore(kernelVersion.subscribe, kernelVersion.isOther, kernelVersion.isOther);

/** Beside the buttons that are off because of it. */
export const OtherKernel: React.FC<{ id?: string }> = ({ id }) => (
  <p id={id} role="alert" data-testid="other-kernel" className="w-full flex items-start gap-2 text-ao-body text-ao-primary">
    <CircleAlert className="mt-0.5 w-4 h-4 shrink-0" aria-hidden="true" />
    <span>内核和界面不是同一版，请重启应用。在那之前，这里不能确认任何事。</span>
  </p>
);
