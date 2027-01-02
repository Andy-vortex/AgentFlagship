import React, { Suspense, useLayoutEffect, useRef } from 'react';
import { createPortal } from 'react-dom';
import { portalTarget } from './dialogLogic.ts';

// A panel failure must not unmount the composer or the active conversation.
export function deferredPanel(label:string, load:()=>Promise<React.ComponentType>) {
  const create = () => React.lazy(async () => ({default:await load()}));
  let Panel = create();
  return class DeferredPanel extends React.Component {
    state = {failed:false};
    static getDerivedStateFromError() { return {failed:true}; }
    render() {
      if (this.state.failed) return <div role="alert" className="p-3 text-ao-body text-ao-primary bg-ao-surface">
        {label}暂不可用，请确认本地服务连接。
        <button className="ml-2 underline" onClick={()=>{ Panel=create(); this.setState({failed:false}); }}>重试</button>
      </div>;
      return <Suspense fallback={<div className="p-3 text-ao-body text-ao-secondary" role="status">正在加载{label}…</div>}>
        <Panel />
      </Suspense>;
    }
  };
}

export interface DeferredDialogShellProps<P extends object = Record<string, never>> {
  open: boolean;
  onCancel?: () => void;
  dialogProps?: P;
}

interface DeferredDialogOptions {
  portal?: boolean;
  layerClassName?: string;
  backdropClassName?: string;
}

/**
 * Loading scrim for a lazy-loaded modal dialog:
 * - No role="dialog" (avoids flashing an unnamed empty dialog shell to screen readers).
 * - Fixed full-viewport backdrop blocks pointer clicks from passing through to the page underneath,
 *   and prevents mousedown from blurring the opener so Dialog's openerChain() captures the right control
 *   when the real dialog mounts.
 * - Escape cancels the pending open; Tab does not wander into the background while loading.
 */
const DeferredDialogFallback: React.FC<{
  label: string;
  open: boolean;
  onCancel?: () => void;
  portal: boolean;
  layerClassName: string;
  backdropClassName: string;
}> = ({ label, open, onCancel, portal, layerClassName, backdropClassName }) => {
  useLayoutEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.isComposing) return;
      if (e.key === 'Escape' && onCancel) {
        e.preventDefault();
        e.stopImmediatePropagation();
        onCancel();
      } else if (e.key === 'Tab') {
        e.preventDefault();
        e.stopImmediatePropagation();
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [open, onCancel]);

  if (!open) return null;

  const layer = (
    <div data-testid="deferred-dialog-scrim" className={`fixed inset-0 ${layerClassName}`}>
      <div
        aria-hidden="true"
        onMouseDown={(e) => {
          e.preventDefault();
          e.stopPropagation();
        }}
        onClick={(e) => {
          e.preventDefault();
          e.stopPropagation();
        }}
        className={`absolute inset-0 ${backdropClassName}`}
      />
      <span role="status" className="sr-only">正在加载{label}…</span>
    </div>
  );
  const host = portalTarget(portal, typeof document === 'undefined' ? undefined : document);
  return host ? createPortal(layer, host) : layer;
};

/**
 * Error overlay when a lazy modal dialog chunk fails to load:
 * - Moves focus to the retry button on mount, traps Tab/Shift+Tab inside, and blocks background clicks.
 * - Restores opener focus before retrying (so Dialog's openerChain captures the original trigger) or closing.
 */
const DeferredDialogError: React.FC<{
  label: string;
  open: boolean;
  onRetry: () => void;
  onClose?: () => void;
  portal: boolean;
  layerClassName: string;
  backdropClassName: string;
}> = ({ label, open, onRetry, onClose, portal, layerClassName, backdropClassName }) => {
  const retryRef = useRef<HTMLButtonElement | null>(null);
  const closeRef = useRef<HTMLButtonElement | null>(null);
  const openerRef = useRef<HTMLElement | null>(null);

  const restoreOpener = () => {
    const opener = openerRef.current;
    if (opener && opener.isConnected) {
      opener.focus({ preventScroll: true });
    }
  };

  useLayoutEffect(() => {
    if (!open) return;
    const active = document.activeElement;
    openerRef.current = active instanceof HTMLElement && active !== document.body ? active : null;
    retryRef.current?.focus({ preventScroll: true });

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.isComposing) return;
      if (e.key === 'Escape' && onClose) {
        e.preventDefault();
        e.stopImmediatePropagation();
        restoreOpener();
        onClose();
      } else if (e.key === 'Tab') {
        e.preventDefault();
        e.stopImmediatePropagation();
        const items = [retryRef.current, closeRef.current].filter((el): el is HTMLButtonElement => Boolean(el));
        if (items.length === 0) return;
        const idx = items.indexOf(document.activeElement as HTMLButtonElement);
        const next = idx < 0
          ? items[0]
          : items[(idx + (e.shiftKey ? items.length - 1 : 1)) % items.length];
        next.focus({ preventScroll: true });
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [open, onClose]);

  if (!open) return null;

  const alert = (
    <div data-testid="deferred-dialog-error" className={`fixed inset-0 flex items-center justify-center p-4 ${layerClassName}`}>
      <div
        aria-hidden="true"
        data-testid="deferred-dialog-error-backdrop"
        onMouseDown={(e) => {
          e.preventDefault();
          e.stopPropagation();
        }}
        onClick={(e) => {
          e.preventDefault();
          e.stopPropagation();
        }}
        className={`absolute inset-0 ${backdropClassName}`}
      />
      <div role="alert" className="relative p-4 rounded-lg border border-ao-hairline bg-ao-surface text-ao-body text-ao-primary shadow-ao-modal flex items-center gap-3">
        <span>{label}暂不可用，请确认本地服务连接。</span>
        <button
          ref={retryRef}
          type="button"
          data-testid="deferred-dialog-retry"
          className="underline cursor-pointer"
          onClick={() => {
            restoreOpener();
            onRetry();
          }}
        >
          重试
        </button>
        {onClose && (
          <button
            ref={closeRef}
            type="button"
            data-testid="deferred-dialog-close"
            className="underline cursor-pointer"
            onClick={() => {
              restoreOpener();
              onClose();
            }}
          >
            关闭
          </button>
        )}
      </div>
    </div>
  );
  const host = portalTarget(portal, typeof document === 'undefined' ? undefined : document);
  return host ? createPortal(alert, host) : alert;
};

/**
 * Lazy-load a modal dialog whose own <Dialog> manages focus when mounted.
 * While the chunk is loading, keeps a non-dialog scrim that blocks background clicks and preserves opener focus.
 */
export function deferredDialog<P extends object = Record<string, never>>(
  label: string,
  load: () => Promise<React.ComponentType<P>>,
  options: DeferredDialogOptions = {},
) {
  const { portal = false, layerClassName = 'z-50', backdropClassName = 'ao-frost-scrim' } = options;
  const create = () => React.lazy(async () => ({ default: await load() }));
  let Loaded = create();
  return class DeferredDialog extends React.Component<
    DeferredDialogShellProps<P>,
    { failed: boolean; prevOpen: boolean }
  > {
    state = { failed: false, prevOpen: false };
    private needsFreshChunk = false;
    static getDerivedStateFromError() { return { failed: true }; }
    static getDerivedStateFromProps(
      props: DeferredDialogShellProps<P>,
      state: { failed: boolean; prevOpen: boolean },
    ) {
      if (props.open && !state.prevOpen && state.failed) {
        return { failed: false, prevOpen: true };
      }
      if (props.open !== state.prevOpen) {
        return { prevOpen: props.open };
      }
      return null;
    }
    private handleRetry = () => {
      this.needsFreshChunk = false;
      Loaded = create();
      this.setState({ failed: false });
    };
    private handleCloseAfterError = () => {
      this.needsFreshChunk = true;
      this.props.onCancel?.();
    };
    render() {
      const { open, onCancel, dialogProps } = this.props;
      if (this.state.failed) {
        return (
          <DeferredDialogError
            label={label}
            open={open}
            onRetry={this.handleRetry}
            onClose={onCancel ? this.handleCloseAfterError : undefined}
            portal={portal}
            layerClassName={layerClassName}
            backdropClassName={backdropClassName}
          />
        );
      }
      if (this.needsFreshChunk && open) {
        this.needsFreshChunk = false;
        Loaded = create();
      }
      const Content = Loaded as unknown as React.ComponentType<P>;
      return (
        <Suspense
          fallback={
            <DeferredDialogFallback
              label={label}
              open={open}
              onCancel={onCancel}
              portal={portal}
              layerClassName={layerClassName}
              backdropClassName={backdropClassName}
            />
          }
        >
          <Content {...((dialogProps ?? {}) as P)} />
        </Suspense>
      );
    }
  };
}
