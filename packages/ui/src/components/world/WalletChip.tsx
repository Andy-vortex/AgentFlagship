// Top bar wallet (block B14, design 6.4): the treasury balance, a popover with every wallet, and the
// way into the ledger drawer. Hidden on a kernel without world routes. Reads the world store only;
// the data sync is mounted elsewhere (useWorldSync, block B13).
import React, { useEffect, useId, useRef, useState } from 'react';
import { Coins, Loader2 } from 'lucide-react';
import { useOfficeStore } from '../../store/useOfficeStore';
import { useWorldStore } from '../../world/store.ts';
import { describeWorldFailure } from '../../world/api.ts';
import { useReducedMotion } from '../../office3d/hooks/useEnvironment';
import { COUNT_UP_MS, currencyName, formatCoinAmount, formatCoins, tweenCoins } from './walletFormat.ts';
import { PAY_RULE, walletMemberRows, walletVisible, type LedgerFilter } from './walletModel.ts';
import { memberLabel } from './ledgerText.ts';
import { Dialog } from '../Dialog';
import { deferredDialog } from '../DeferredPanel';
import { retryWorld } from './walletActions.ts';
import { goToShop } from './shopEntry.ts';
import { usePressGate } from './usePressGate.ts';

type LedgerDrawerProps = {
  initialFilter: LedgerFilter;
  returnTo: React.RefObject<HTMLElement | null>;
  onClose: () => void;
};

const LedgerDrawer = deferredDialog<LedgerDrawerProps>(
  '账本',
  () => import('./LedgerDrawer').then((m) => m.LedgerDrawer),
  { portal: true, layerClassName: 'top-10 z-50', backdropClassName: 'bg-ao-scrim' },
);

/** The treasury number rolls to a new value (design 6.6); with reduced motion it jumps. */
function useCountUp(value: number, reduced: boolean): number {
  const [shown, setShown] = useState(value);
  const shownRef = useRef(value);
  useEffect(() => {
    const from = shownRef.current;
    if (from === value) return;
    const start = performance.now();
    let frame = requestAnimationFrame(function step(now) {
      const elapsed = reduced ? COUNT_UP_MS : now - start;
      const next = tweenCoins(from, value, elapsed);
      shownRef.current = next;
      setShown(next);
      if (elapsed < COUNT_UP_MS) frame = requestAnimationFrame(step);
    });
    return () => cancelAnimationFrame(frame);
  }, [value, reduced]);
  return reduced ? value : shown;
}

export const WalletChip: React.FC = () => {
  const status = useWorldStore((s) => s.status);
  const error = useWorldStore((s) => s.error);
  const treasury = useWorldStore((s) => s.balances.treasury);
  const currency = useWorldStore((s) => currencyName(s.catalog));
  const reduced = useReducedMotion();
  const shown = useCountUp(treasury, reduced);
  const [open, setOpen] = useState(false);
  // Where the popover sits: under the button, right-aligned with it (measured on the click that opens it).
  const [place, setPlace] = useState({ top: 44, right: 8 });
  const [ledger, setLedger] = useState<LedgerFilter | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  // Closing the ledger by key brings the focus back here: the same press does not open the wallet again.
  usePressGate(triggerRef);

  if (!walletVisible(status, error)) return null;
  const ready = status === 'ready';
  const label = ready ? `公司金库余额 ${treasury} ${currency}，打开钱包` : '公司金库余额暂时读不到，打开钱包';

  return (
    <div className="ao-no-drag relative shrink-0" data-testid="wallet-chip-root">
      <button
        ref={triggerRef}
        type="button"
        data-testid="wallet-chip"
        aria-label={label}
        aria-haspopup="dialog"
        aria-expanded={open}
        title={ready ? '公司金库' : '账本暂时读不到'}
        onClick={(e) => {
          const r = e.currentTarget.getBoundingClientRect();
          setPlace({ top: r.bottom + 4, right: Math.max(8, window.innerWidth - r.right) });
          setOpen((v) => !v);
        }}
        className="h-7 px-2 rounded-md flex items-center gap-1 text-ao-body text-ao-secondary hover:text-ao-primary ao-btn-quiet cursor-pointer"
      >
        <Coins className="w-3.5 h-3.5" aria-hidden="true" />
        <span className="hidden md:inline">金库</span>
        <span className="font-mono-tabular text-ao-primary" aria-hidden="true">{ready ? formatCoins(shown) : '—'}</span>
      </button>
      {open && (
        <WalletPopover
          currency={currency}
          place={place}
          triggerRef={triggerRef}
          onClose={() => setOpen(false)}
          onOpenLedger={(filter) => { setOpen(false); setLedger(filter); }}
        />
      )}
      {ledger && (
        <LedgerDrawer
          open
          onCancel={() => setLedger(null)}
          dialogProps={{ initialFilter: ledger, returnTo: triggerRef, onClose: () => setLedger(null) }}
        />
      )}
    </div>
  );
};

const WalletPopover: React.FC<{
  currency: string;
  place: { top: number; right: number };
  triggerRef: React.RefObject<HTMLButtonElement | null>;
  onClose: () => void;
  onOpenLedger: (filter: LedgerFilter) => void;
}> = ({ currency, place, triggerRef, onClose, onOpenLedger }) => {
  const world = useWorldStore();
  const agents = useOfficeStore((s) => s.agents);
  const titleId = useId();

  const ready = world.status === 'ready';
  const rows = ready ? walletMemberRows(world.members, world.balances, agents) : [];
  const failure = !ready && world.error ? describeWorldFailure('loadWorld', world.error) : null;

  // On the shared Dialog: focus in, Tab kept inside, Esc or a click anywhere else closes it (the page is
  // not dimmed: a transparent backdrop takes that click), focus back to the wallet button.
  return (
    <Dialog
      open
      onClose={onClose}
      labelledBy={titleId}
      placement="anchored"
      portal
      reclaimFocus
      returnFocus={() => triggerRef.current}
      testId="wallet-popover"
      backdropClassName="bg-transparent"
      panelStyle={{ top: place.top, right: place.right }}
      className="w-[288px] max-w-[calc(100vw-16px)] rounded-lg border border-ao-hairline bg-ao-surface shadow-ao-card flex flex-col"
    >
      <div className="px-3 pt-3 pb-2 border-b border-ao-hairline">
        <h2 id={titleId} className="text-ao-caption font-medium text-ao-muted">公司金库</h2>
        <div className="mt-1 text-ao-heading font-medium text-ao-primary font-mono-tabular" data-testid="wallet-treasury">
          {ready ? formatCoinAmount(world.balances.treasury, currency) : '—'}
        </div>
        {ready && world.error && (
          <p className="mt-1 text-ao-caption text-ao-muted">最近一次刷新没成功，显示的是上次读到的数。</p>
        )}
      </div>

      {failure && (
        <div className="px-3 py-2 text-ao-body text-ao-secondary" role="alert">
          <p className="text-ao-primary">{failure.headline}</p>
          <p className="mt-1 text-ao-caption text-ao-muted">{failure.hint}</p>
          <button
            type="button"
            data-autofocus
            onClick={() => void retryWorld()}
            className="mt-2 h-7 px-2 rounded-md ao-btn text-ao-body text-ao-primary cursor-pointer"
          >
            重试
          </button>
        </div>
      )}

      {!failure && !ready && (
        <p className="px-3 py-3 text-ao-body text-ao-muted flex items-center gap-1">
          <Loader2 className="w-3.5 h-3.5 animate-spin motion-reduce:animate-none" aria-hidden="true" />
          正在读取钱包…
        </p>
      )}

      {ready && (
        <>
          <div className="px-3 pt-2 text-ao-caption font-medium text-ao-muted">成员钱包</div>
          {rows.length === 0 ? (
            <p className="px-3 py-2 text-ao-body text-ao-muted">还没有成员。装好命令行工具后，成员会出现在这里。</p>
          ) : (
            <ul className="px-1 py-1 max-h-[280px] overflow-y-auto" aria-label="成员钱包余额">
              {rows.map((row) => {
                const name = memberLabel(row.name, row.uninstalled);
                return (
                  <li key={row.agentId}>
                    <button
                      type="button"
                      data-testid="wallet-member"
                      aria-label={`${name}：余额 ${row.balance} ${currency}，查看流水`}
                      onClick={() => onOpenLedger({ kind: 'member', agentId: row.agentId })}
                      className="w-full h-7 px-2 rounded-md flex items-center gap-2 text-ao-body hover:bg-ao-hover cursor-pointer"
                    >
                      <span className={`min-w-0 flex-1 truncate text-left ${row.uninstalled ? 'text-ao-secondary' : 'text-ao-primary'}`}>{name}</span>
                      <span className="font-mono-tabular text-ao-secondary shrink-0">{formatCoinAmount(row.balance, currency)}</span>
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
          <p className="px-3 pb-2 text-ao-caption text-ao-muted" data-testid="wallet-pay-rule">{PAY_RULE}</p>
          <div className="px-3 py-2 border-t border-ao-hairline flex items-center gap-2">
            <button
              type="button"
              data-autofocus
              data-testid="wallet-open-ledger"
              onClick={() => onOpenLedger({ kind: 'all' })}
              className="h-7 px-2 rounded-md ao-btn text-ao-body text-ao-primary cursor-pointer"
            >
              全部流水
            </button>
            <button
              type="button"
              onClick={() => onOpenLedger({ kind: 'treasury' })}
              className="h-7 px-2 rounded-md ao-btn-quiet text-ao-body text-ao-secondary hover:text-ao-primary cursor-pointer"
            >
              金库收支
            </button>
            <button
              type="button"
              data-testid="wallet-open-shop"
              onClick={() => { onClose(); goToShop(); }}
              className="h-7 px-2 rounded-md ao-btn-quiet text-ao-body text-ao-secondary hover:text-ao-primary cursor-pointer"
            >
              去商店
            </button>
          </div>
        </>
      )}
    </Dialog>
  );
};
