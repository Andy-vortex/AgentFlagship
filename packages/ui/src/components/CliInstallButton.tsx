import React, { useCallback, useEffect, useRef, useState } from 'react';
import { Check, Copy, Download, Terminal } from 'lucide-react';
import type { CliStoreItem } from '@agent-office/shared';
import { GUARD_COOLING_CLASS, GuardLabel } from './GuardLabel';
import { oneClickPerBurst } from './oneClick.ts';
import { agreesTo, useGuardCooling, whyNot } from './pressOrigin.ts';
import { useSecondPress } from './secondPress.ts';

const FOCUSABLE = 'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

/**
 * Where Tab should go inside the dialog, or null to let the browser move focus normally.
 * Wraps from the last control to the first (and back with Shift+Tab), and pulls focus back in when
 * it is somewhere outside the dialog (index -1).
 */
export function trapTabTarget(count: number, current: number, shift: boolean): number | null {
  if (count <= 0) return null;
  if (current < 0) return shift ? count - 1 : 0;
  if (shift && current === 0) return count - 1;
  if (!shift && current === count - 1) return 0;
  return null;
}

/** A pointer press outside both the dialog and its trigger closes the dialog. */
export function isOutsidePress(target: unknown, inside: ReadonlyArray<{ contains(node: Node | null): boolean } | null>): boolean {
  return !inside.some((el) => el?.contains(target as Node | null));
}

/**
 * Install entry for one CLI card. Package-manager installs run only after the user confirms the exact
 * command; anything else (remote scripts, sudo) is shown for the user to run in their own terminal.
 * The kernel enforces the same rule.
 */
export const CliInstallButton: React.FC<{
  item: CliStoreItem;
  onInstall: (cliId: string) => void;
}> = ({ item, onInstall }) => {
  const [panelState, setPanelState] = useState<'closed' | 'open' | 'restoring'>('closed');
  const open = panelState === 'open';
  const [copied, setCopied] = useState(false);
  const [notTaken, setNotTaken] = useState('');
  const manual = item.installMode !== 'in-app';
  const progress = item.installProgress ?? 0;
  const shown = open && !item.installing;
  const triggerRef = useRef<HTMLButtonElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const guardName = shown && !manual ? `cli-install ${item.id} ${item.installCommand}` : '';
  const cooling = useGuardCooling(guardName);
  const showing = JSON.stringify([item.id, item.installCommand]);
  const onChanged = useCallback(() => setNotTaken(whyNot('changed', '没有安装', '安装命令', '确认安装')), []);
  const second = useSecondPress<string>(shown && !manual ? [showing] : [], onChanged);

  /** Closes the dialog; focus goes back to the button that opened it unless the user clicked elsewhere. */
  const close = (restoreFocus: boolean) => {
    setPanelState(restoreFocus ? 'restoring' : 'closed');
    setNotTaken('');
  };

  useEffect(() => {
    if (panelState === 'restoring') triggerRef.current?.focus();
  }, [panelState]);

  useEffect(() => {
    if (!shown) return;
    const panel = panelRef.current;
    panel?.querySelector<HTMLElement>(FOCUSABLE)?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        setPanelState('restoring');
      }
    };
    const onPointer = (e: PointerEvent) => {
      if (isOutsidePress(e.target, [panelRef.current, triggerRef.current])) setPanelState('closed');
    };
    document.addEventListener('keydown', onKey);
    document.addEventListener('pointerdown', onPointer);
    return () => {
      document.removeEventListener('keydown', onKey);
      document.removeEventListener('pointerdown', onPointer);
    };
  }, [shown]);

  const handleTrap = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.key !== 'Tab' || !panelRef.current) return;
    const items = Array.from(panelRef.current.querySelectorAll<HTMLElement>(FOCUSABLE));
    const next = trapTabTarget(items.length, items.indexOf(document.activeElement as HTMLElement), e.shiftKey);
    if (next === null) return;
    e.preventDefault();
    items[next].focus();
  };

  const handleCopy = () => {
    void navigator.clipboard?.writeText(item.installCommand).then(() => {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1600);
    });
  };

  return (
    <div className="relative">
      <button
        ref={triggerRef}
        type="button"
        data-testid={`cli-install-${item.id}`}
        aria-expanded={shown}
        aria-haspopup="dialog"
        disabled={Boolean(item.installing)}
        onClick={() => (open ? close(true) : setPanelState('open'))}
        className="h-6 px-2 rounded-md text-ao-body font-medium inline-flex items-center gap-1 disabled:opacity-50 cursor-pointer ao-btn"
      >
        {manual ? <Terminal className="w-2.5 h-2.5" /> : <Download className="w-2.5 h-2.5" />}
        <span>{item.installing ? `${progress}%` : manual ? '手动安装' : '安装'}</span>
      </button>

      {shown && (
        <div
          ref={panelRef}
          data-testid="cli-install-panel"
          data-focus-place
          role="dialog"
          aria-modal="true"
          aria-label={`安装 ${item.displayName}`}
          onKeyDown={handleTrap}
          {...oneClickPerBurst}
          className="absolute right-0 top-full mt-1 z-20 w-[300px] p-3 rounded-xl bg-ao-surface border border-ao-hairline shadow-ao-card space-y-2 text-ao-body text-ao-secondary"
        >
          <p className="leading-relaxed">
            {manual
              ? `${item.installNote ?? '这个工具需要手动安装'}，应用不会替你运行。请复制下面的命令，到你自己的终端里运行，装好后点「重新检测本机」。`
              : '确认后，应用会在本机运行下面这条命令来安装（最长等待 10 分钟）：'}
          </p>
          <div className="flex items-start gap-1 p-2 rounded-lg bg-ao-canvas border border-ao-hairline">
            <code className="flex-1 min-w-0 break-all text-ao-body font-mono-tabular text-ao-primary select-all">
              {item.installCommand}
            </code>
            <button
              type="button"
              data-testid="cli-install-copy"
              onClick={handleCopy}
              className="shrink-0 inline-flex items-center gap-1 text-ao-caption text-ao-secondary hover:text-ao-primary cursor-pointer"
            >
              {copied ? <Check className="w-2.5 h-2.5 text-emerald-500" /> : <Copy className="w-2.5 h-2.5" />}
              <span>{copied ? '已复制' : '复制'}</span>
            </button>
          </div>
          <div className="flex justify-end gap-1">
            <button
              type="button"
              data-testid="cli-install-cancel"
              onClick={() => close(true)}
              className="h-6 px-2 rounded-md text-ao-body text-ao-secondary hover:text-ao-primary cursor-pointer ao-btn-quiet"
            >
              {manual ? '知道了' : '取消'}
            </button>
            {!manual && (
              <button
                type="button"
                data-testid="cli-install-confirm"
                aria-disabled={cooling || undefined}
                {...agreesTo(
                  guardName,
                  (waited) => {
                    if (!waited || second.press(showing, item.id, false, waited) !== 'agree') {
                      setNotTaken(whyNot('just-changed', '没有安装', '安装命令', '确认安装'));
                      return false;
                    }
                    close(true);
                    onInstall(item.id);
                    return true;
                  },
                  (why) => setNotTaken(whyNot(why, '没有安装', '安装命令', '确认安装')),
                )}
                className={`h-6 px-2 rounded-md text-ao-body font-medium cursor-pointer ao-btn-primary border border-transparent ${cooling ? GUARD_COOLING_CLASS : ''}`}
              >
                <GuardLabel label="确认安装" cooling={cooling} />
              </button>
            )}
          </div>
          {notTaken && <p role="alert" className="text-ao-caption text-red-600 dark:text-red-400">{notTaken}</p>}
        </div>
      )}
    </div>
  );
};
