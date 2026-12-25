import React, { useSyncExternalStore } from 'react';
import { CircleAlert, CircleHelp, Hourglass } from 'lucide-react';
import { kernelVersion, type VersionState } from '../api/session';

/**
 * Whether the kernel has said that it is the one this UI belongs to. Until it has, the buttons that agree to something
 * are off and `KernelGate` says why: a click is never kept for later.
 */
export const useKernelVersion = (): VersionState => useSyncExternalStore(kernelVersion.subscribe, kernelVersion.state, kernelVersion.state);

const line = 'w-full flex items-start gap-2 text-ao-body text-ao-primary';
const icon = 'mt-0.5 w-4 h-4 shrink-0';

export const OtherKernel: React.FC<{ id?: string }> = ({ id }) => (
  <p id={id} role="alert" data-testid="other-kernel" className={line}>
    <CircleAlert className={icon} aria-hidden="true" />
    <span>本地服务和界面不是同一版，请重启应用。在那之前，这里不能确认任何事。</span>
  </p>
);

/** Beside the buttons that are off because of it. */
export const KernelGate: React.FC<{ id?: string; version: VersionState }> = ({ id, version }) => {
  if (version === 'same') return null;
  if (version === 'other') return <OtherKernel id={id} />;
  const asking = version === 'asking';
  const Icon = asking ? Hourglass : CircleHelp;
  return (
    <div data-testid="kernel-gate" data-version={version} className={line}>
      <Icon className={icon} aria-hidden="true" />
      <p id={id} role="status" className="min-w-0 flex-1">
        {asking
          ? '正在核对本地服务和界面是不是同一版，核对完才能确认。这期间的点击不算数，按钮能用以后请再按一次。'
          : '还没有读到本地服务的版本，现在不能确认任何事。读到以后按钮才能用，到时请再按一次；一直这样的话，请重启应用。'}
      </p>
      {!asking && (
        <button type="button" className="h-7 px-3 shrink-0 rounded-md ao-btn text-ao-body text-ao-primary cursor-pointer"
          onClick={() => void kernelVersion.matches().catch(() => {})}>
          重新核对
        </button>
      )}
    </div>
  );
};
