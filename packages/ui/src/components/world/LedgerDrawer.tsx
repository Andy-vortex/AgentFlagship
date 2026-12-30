// The ledger drawer (block B14, design 6.5): every entry, the treasury's, or one member's, newest
// first, paged with B11's loadLedger / loadMoreLedger. A modal dialog on the right, on the shared
// components/Dialog.tsx (focus in, Tab kept inside, Esc closes only the top layer, focus back to the wallet).
import React, { useCallback, useEffect, useId, useRef, useState } from 'react';
import { Loader2, X } from 'lucide-react';
import { useOfficeStore } from '../../store/useOfficeStore';
import { useWorldStore } from '../../world/store.ts';
import { useLedgerFeed } from '../../world/hooks.ts';
import { describeWorldFailure } from '../../world/api.ts';
import { ledgerFeedKey, selectCatalogItem } from '../../world/model.ts';
import { Dialog } from '../Dialog';
import { joinWithName } from '../uiNames.ts';
import { currencyName, formatCoinAmount } from './walletFormat.ts';
import { memberLabel, type LedgerTextContext } from './ledgerText.ts';
import {
  PAY_RULE,
  emptyLedgerText,
  filterQuery,
  filterView,
  memberUninstalled,
  walletMemberRows,
  type LedgerFilter,
} from './walletModel.ts';
import { retryLedger } from './walletActions.ts';
import { LedgerList } from './LedgerList';

function filterValue(filter: LedgerFilter): string {
  return filter.kind === 'member' ? 'member:' + filter.agentId : filter.kind;
}

function parseFilter(value: string): LedgerFilter {
  if (value.startsWith('member:')) return { kind: 'member', agentId: value.slice('member:'.length) };
  return value === 'treasury' ? { kind: 'treasury' } : { kind: 'all' };
}

export const LedgerDrawer: React.FC<{
  initialFilter: LedgerFilter;
  returnTo: React.RefObject<HTMLElement | null>;
  onClose: () => void;
}> = ({ initialFilter, returnTo, onClose }) => {
  const [filter, setFilter] = useState<LedgerFilter>(initialFilter);
  const [announcement, setAnnouncement] = useState('');
  const world = useWorldStore();
  const agents = useOfficeStore((s) => s.agents);
  const query = filterQuery(filter);
  const key = ledgerFeedKey(query);
  const feed = useLedgerFeed(query);
  const titleId = useId();
  const titleRef = useRef<HTMLHeadingElement | null>(null);
  const selectId = useId();

  const closeRef = useRef(onClose);
  useEffect(() => { closeRef.current = onClose; }, [onClose]);
  const close = useCallback(() => closeRef.current(), []);

  // A click outside the drawer closes it: on the dimmed page (the Dialog's backdrop) and on the top bar,
  // which the drawer leaves uncovered. Not a click in a dialog opened on top of it (Ctrl+K).
  useEffect(() => {
    const onDown = (e: MouseEvent) => {
      const target = e.target instanceof Element ? e.target : null;
      if (target?.closest('[data-dialog-panel]')) return;
      close();
    };
    window.addEventListener('mousedown', onDown);
    return () => window.removeEventListener('mousedown', onDown);
  }, [close]);

  // First page of a view the first time it is shown; a failed view waits for 重试.
  useEffect(() => {
    if (world.status !== 'ready') return;
    if (!feed || feed.status === 'idle') void useWorldStore.getState().loadLedger(query);
    // The key is the query; `query` itself is a new object every render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key, world.status, feed?.status]);

  // Item names come from the catalog; ask for it once if nobody has yet.
  useEffect(() => {
    if (world.status === 'ready' && world.catalogStatus === 'idle') void useWorldStore.getState().loadCatalog();
  }, [world.status, world.catalogStatus]);

  const currency = currencyName(world.catalog);
  const members = walletMemberRows(world.members, world.balances, agents);
  const nameOf = (agentId: string) => members.find((m) => m.agentId === agentId)?.name
    ?? agents.find((a) => a.id === agentId)?.displayName ?? agentId;
  const text: LedgerTextContext = {
    nameOf,
    isUninstalled: (agentId) => memberUninstalled(agentId, world.members, agents),
    itemOf: (itemId) => selectCatalogItem(world, itemId),
    catalogLoaded: world.catalog !== null,
    currency,
    view: filterView(filter),
  };
  const filterName = filter.kind === 'member'
    ? memberLabel(nameOf(filter.agentId), memberUninstalled(filter.agentId, world.members, agents))
    : filter.kind === 'treasury' ? '金库' : '全部';
  const balanceLine = filter.kind === 'member'
    ? `${joinWithName([filterName, '的钱包'])}：${formatCoinAmount(world.balances.members[filter.agentId] ?? 0, currency)}`
    : `公司金库：${formatCoinAmount(world.balances.treasury, currency)}`;

  // A member picked from the popover stays in the list even if it has nothing yet.
  const options = (() => {
    const list = members.map((m) => ({ agentId: m.agentId, label: memberLabel(m.name, m.uninstalled) }));
    if (filter.kind === 'member' && !list.some((m) => m.agentId === filter.agentId)) list.push({ agentId: filter.agentId, label: filterName });
    return list;
  })();

  const loadMore = useCallback(() => { void useWorldStore.getState().loadMoreLedger(query); },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [key]);
  // Whichever page failed is asked for again (the first page after a failed refresh).
  const retry = useCallback(() => { void retryLedger(query); },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [key]);
  // The first-load 重试 turns into a spinner: focus goes to the drawer title, not the page body.
  const retryFirstLoad = () => {
    retry();
    titleRef.current?.focus({ preventScroll: true });
  };

  const entries = feed?.entries ?? [];
  const failure = feed?.error ? describeWorldFailure('loadLedger', feed.error) : null;
  // Nothing to list: the words that stand there instead say what is paid for.
  const empty = world.status === 'ready' && feed?.status === 'ready' && entries.length === 0;
  const firstLoad = !feed || ((feed.status === 'loading' || feed.status === 'idle') && entries.length === 0);

  let body: React.ReactNode;
  if (world.status !== 'ready') {
    body = <p className="px-3 py-4 text-ao-body text-ao-muted">账本暂时读不到。小世界的数据加载好之后再来看。</p>;
  } else if (entries.length === 0 && feed?.status === 'error' && failure) {
    body = (
      <div role="alert" className="px-3 py-4 text-ao-body" data-testid="ledger-error">
        <p className="text-ao-primary">{failure.headline}</p>
        <p className="mt-1 text-ao-caption text-ao-muted">{failure.hint}</p>
        <button type="button" onClick={retryFirstLoad} className="mt-2 h-7 px-2 rounded-md ao-btn text-ao-body text-ao-primary cursor-pointer">
          重试
        </button>
      </div>
    );
  } else if (firstLoad) {
    body = (
      <p className="px-3 py-4 text-ao-body text-ao-muted flex items-center gap-1" data-testid="ledger-loading">
        <Loader2 className="w-3.5 h-3.5 animate-spin motion-reduce:animate-none" aria-hidden="true" />
        正在读取账本…
      </p>
    );
  } else if (entries.length === 0) {
    body = <p className="px-3 py-4 text-ao-body text-ao-muted" data-testid="ledger-empty">{emptyLedgerText(filter, filterName)}</p>;
  } else {
    body = (
      <LedgerList
        feedKey={key}
        entries={entries}
        hasMore={feed?.nextBefore !== null && feed?.nextBefore !== undefined}
        loadingMore={feed?.status === 'loading'}
        failure={failure}
        failureAt={feed?.errorAt ?? 'older'}
        text={text}
        label={`账本流水（${filterName}），新的在上`}
        onLoadMore={loadMore}
        onRetry={retry}
        onAnnounce={setAnnouncement}
      />
    );
  }

  // Portalled to the body: the top bar is a stacking context and does not select text.
  return (
    <Dialog
      open
      onClose={close}
      labelledBy={titleId}
      placement="right"
      as="aside"
      portal
      reclaimFocus
      returnFocus={() => returnTo.current}
      testId="ledger-drawer"
      layerClassName="top-10 z-50"
      backdropClassName="bg-ao-scrim"
      className="h-full w-[400px] max-w-full bg-ao-surface border-l border-ao-hairline shadow-ao-drawer flex flex-col"
    >
        <div className="px-3 py-2 border-b border-ao-hairline flex items-center gap-2">
          <h2 id={titleId} ref={titleRef} tabIndex={-1} className="outline-none flex-1 text-ao-title font-medium text-ao-primary">账本</h2>
          <button
            type="button"
            aria-label="关闭账本"
            onClick={close}
            className="p-1 text-ao-muted hover:text-ao-primary rounded-md cursor-pointer"
          >
            <X className="w-3.5 h-3.5" aria-hidden="true" />
          </button>
        </div>
        <div className="px-3 py-2 border-b border-ao-hairline flex items-center gap-2">
          <label htmlFor={selectId} className="text-ao-caption text-ao-muted shrink-0">看谁的流水</label>
          <select
            id={selectId}
            data-autofocus
            data-testid="ledger-filter"
            value={filterValue(filter)}
            onChange={(e) => setFilter(parseFilter(e.target.value))}
            className="min-w-0 flex-1 h-7 px-2 rounded-md bg-ao-canvas border border-ao-hairline text-ao-body text-ao-primary cursor-pointer"
          >
            <option value="all">全部流水</option>
            <option value="treasury">金库</option>
            {options.map((m) => (
              <option key={m.agentId} value={'member:' + m.agentId}>{m.label}</option>
            ))}
          </select>
        </div>
        {world.status === 'ready' && (
          <p className="px-3 py-1 text-ao-caption text-ao-secondary font-mono-tabular" data-testid="ledger-balance">{balanceLine}</p>
        )}
        {world.status === 'ready' && !empty && (
          <p className="px-3 pb-2 text-ao-caption text-ao-muted" data-testid="ledger-pay-rule">{PAY_RULE}</p>
        )}
        {body}
        <div aria-live="polite" className="sr-only">{announcement}</div>
    </Dialog>
  );
};
