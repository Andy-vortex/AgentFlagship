// Payday feedback outside the 3D office (block B16, design 6.6): a toast when salaries come in live,
// salaries within 3 seconds merged into one, and a one-off banner for the office's first expansion.
// Mounted once in the app. Reads only the world store's live announcements (subscribeLedgerAppended):
// entries fetched again after a reconnect are never announced there, so they never toast.
// Same look as the app's other toast (UndoDeleteToast); no movement, so nothing changes with reduced motion.
// Both sit in one stack, bottom right by default, moved off open panels, dialogs and the message box
// (useToastPlace). The banner goes by itself after MILESTONE_SHOW_MS (not while hovered or focused); its
// sentence stays in the screen readers' status region.
import React, { useCallback, useEffect, useRef, useState } from 'react';
import { useToastPlace } from './useToastPlace.ts';
import { Coins, PartyPopper, X } from 'lucide-react';
import { useOfficeStore } from '../../store/useOfficeStore';
import { useWorldStore, type LedgerAnnouncement, type WorldStoreState } from '../../world/store.ts';
import { useLedgerAnnouncements, useWorldAvailable } from '../../world/hooks.ts';
import { memberNameText, selectMemberName } from '../../world/model.ts';
import type { OwnedItem } from '@agent-office/shared';
import { currencyName } from './walletFormat.ts';
import { itemName } from './ledgerText.ts';
import {
  addPay,
  batchSentence,
  batchesToSpeak,
  createMilestoneTracker,
  inventoryBefore,
  nextPayrollTick,
  payItems,
  visibleBatches,
  liveText,
  MILESTONE_SHOW_MS,
  type PayrollBatch,
} from './payrollFeedback.ts';

const settled = (s: WorldStoreState) => s.status === 'ready' && !s.syncing;

/** Resolves true once the world is loaded and no snapshot is on its way; false if it goes away instead. */
function whenSettled(): Promise<boolean> {
  if (settled(useWorldStore.getState())) return Promise.resolve(true);
  return new Promise((resolve) => {
    const stop = useWorldStore.subscribe((s) => {
      if (settled(s)) { stop(); resolve(true); } else if (s.status === 'unavailable' || s.status === 'idle') { stop(); resolve(false); }
    });
  });
}

/** One banner per run of the app (the tracker lives as long as the page). */
const milestones = createMilestoneTracker();

/**
 * Whether a live purchase made the office's first expansion; the banner text if so. Waits for a settled
 * world (inventory known) and the catalog (to know which items are expansions).
 */
async function expansionBanner(acquired: readonly OwnedItem[]): Promise<string | null> {
  if (milestones.shown || !(await whenSettled())) return null;
  if (!useWorldStore.getState().catalog) await useWorldStore.getState().loadCatalog();
  const s = useWorldStore.getState();
  const catalog = s.catalog;
  if (!catalog || !settled(s)) return null;
  const byId = new Map(catalog.items.map((i) => [i.id, i]));
  return milestones.check(
    acquired,
    inventoryBefore(s.inventory, acquired),
    (id) => byId.get(id)?.category ?? null,
    (id) => itemName(byId.get(id) ?? null, true),
  );
}

export const PayrollToasts: React.FC = () => {
  const available = useWorldAvailable();
  const agents = useOfficeStore((s) => s.agents);
  const members = useWorldStore((s) => s.members);
  const currency = useWorldStore((s) => currencyName(s.catalog));
  const [batches, setBatches] = useState<PayrollBatch[]>([]);
  const [spokenText, setSpokenText] = useState('');
  const [banner, setBanner] = useState<string | null>(null);
  const [bannerSaid, setBannerSaid] = useState('');
  const [bannerHeld, setBannerHeld] = useState(false);
  const stackRef = useRef<HTMLDivElement | null>(null);
  const bannerRef = useRef<HTMLDivElement | null>(null);
  const spoken = useRef(new Set<number>());
  const [tick, setTick] = useState(0);
  const alive = useRef(true);
  useEffect(() => {
    alive.current = true;
    return () => { alive.current = false; };
  }, []);

  const nameOf = useCallback((agentId: string) => memberNameText(selectMemberName({ members }, agentId, agents)), [members, agents]);
  const nameRef = useRef(nameOf);
  const currencyRef = useRef(currency);
  useEffect(() => { nameRef.current = nameOf; currencyRef.current = currency; }, [nameOf, currency]);

  const onNews = useCallback((news: LedgerAnnouncement) => {
    const items = payItems(news.entries);
    if (items.length) {
      const now = Date.now();
      setBatches((b) => addPay(visibleBatches(b, now), items, now));
    }
    if (news.acquired.length) {
      void expansionBanner(news.acquired).then((text) => {
        if (text && alive.current) {
          setBanner(text);
          setBannerSaid(text);
        }
      });
    }
  }, []);
  useLedgerAnnouncements(onNews);

  // One timer for the next change: a merge window closing (read the toast out, once) or a toast going.
  useEffect(() => {
    const now = Date.now();
    const at = nextPayrollTick(batches, spoken.current, now);
    if (at === null) return;
    const id = window.setTimeout(() => {
      const t = Date.now();
      const due = batchesToSpeak(batches, spoken.current, t);
      if (due.length) {
        for (const b of due) spoken.current.add(b.id);
        // liveText: the same sentence as last time still changes the region, so it is read again (N8).
        const sentence = due.map((b) => batchSentence(b.items, nameRef.current, currencyRef.current)).join('；');
        setSpokenText((previous) => liveText(previous, sentence));
      }
      setBatches((b) => {
        const left = visibleBatches(b, t);
        for (const id of [...spoken.current]) if (!left.some((x) => x.id === id)) spoken.current.delete(id);
        return left.length === b.length ? b : left;
      });
      setTick((n) => n + 1);
    }, Math.max(0, at - now));
    return () => window.clearTimeout(id);
  }, [batches, tick]);

  // The banner goes by itself; never while the pointer or the keyboard is on it.
  useEffect(() => {
    const el = bannerRef.current;
    if (!banner || !el) return;
    const hold = () => setBannerHeld(true);
    const release = () => setBannerHeld(el.matches(':hover') || el.contains(document.activeElement));
    const events: [string, () => void][] = [['pointerenter', hold], ['focusin', hold], ['pointerleave', release], ['focusout', () => requestAnimationFrame(release)]];
    for (const [name, fn] of events) el.addEventListener(name, fn);
    return () => { for (const [name, fn] of events) el.removeEventListener(name, fn); };
  }, [banner]);
  useEffect(() => {
    if (!banner || bannerHeld) return;
    const id = window.setTimeout(() => setBanner(null), MILESTONE_SHOW_MS);
    return () => window.clearTimeout(id);
  }, [banner, bannerHeld]);

  const showing = available && (batches.length > 0 || !!banner);
  const place = useToastPlace(showing, stackRef);

  if (!available) return null;
  return (
    <>
      {/* Read out once per toast, when its 3-second window closes (not on every merge). */}
      <div className="sr-only" role="status" aria-live="polite" data-testid="payroll-live">{spokenText}</div>
      {/* The banner's sentence, read out once when it appears; it stays here after the banner goes. */}
      <div className="sr-only" role="status" aria-live="polite" data-testid="milestone-live">{bannerSaid}</div>
      {showing && (
        // Bottom right by default, above the message box and below every header strip; moved off open
        // panels, dialogs and the message box (useToastPlace). The layer lets clicks through, only a toast
        // takes them (review round 3, N7).
        <div
          ref={stackRef}
          data-testid="payroll-toasts"
          style={{ right: place.right, bottom: place.bottom, ...(place.width ? { width: place.width } : {}) }}
          className="fixed z-[60] w-[min(400px,calc(100vw-32px))] flex flex-col-reverse gap-2 pointer-events-none"
        >
          {batches.map((b) => (
            <div
              key={b.id}
              data-testid="payroll-toast"
              data-count={b.items.length}
              className="pointer-events-auto rounded-xl bg-ao-surface border border-ao-hairline shadow-ao-drawer px-3 py-2 flex items-center gap-2 text-ao-body text-ao-primary"
            >
              <Coins className="w-3.5 h-3.5 shrink-0 text-amber-600 dark:text-amber-300" aria-hidden="true" />
              <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">{batchSentence(b.items, nameOf, currency)}</span>
              <button
                type="button"
                aria-label="关闭这条发薪提示"
                title="关闭"
                onClick={() => setBatches((list) => list.filter((x) => x.id !== b.id))}
                className="shrink-0 h-7 w-7 rounded-md flex items-center justify-center text-ao-muted hover:text-ao-primary hover:bg-ao-hover cursor-pointer"
              >
                <X className="w-3.5 h-3.5" aria-hidden="true" />
              </button>
            </div>
          ))}
          {banner && (
            <div
              data-testid="milestone-banner"
              ref={bannerRef}
              className="pointer-events-auto rounded-xl border border-ao-hairline bg-ao-surface shadow-ao-drawer px-3 py-2 flex items-center gap-3 text-ao-body text-ao-primary"
            >
              <PartyPopper className="w-4 h-4 shrink-0 text-amber-600 dark:text-amber-300" aria-hidden="true" />
              <p className="flex-1 m-0 [overflow-wrap:anywhere]">{banner}</p>
              <button
                type="button"
                onClick={() => { setBanner(null); setBannerHeld(false); }}
                className="rounded-md border border-ao-hairline bg-ao-surface hover:bg-ao-hover text-ao-primary px-2.5 py-1 min-h-7 shrink-0 cursor-pointer whitespace-nowrap"
              >
                知道了
              </button>
            </div>
          )}
        </div>
      )}
    </>
  );
};
