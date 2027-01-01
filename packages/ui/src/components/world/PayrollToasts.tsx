// Payday feedback outside the 3D office (block B16, design 6.6): a toast when salaries come in live,
// salaries within 3 seconds merged into one; a banner when the office reaches a milestone and a lighter toast for
// a member's new badge (block U17). Milestones the kernel found on an upgrade or that a snapshot brings are never
// told (world/store.ts subscribeMilestones), and none of this moves money: the ledger's entries alone do.
// Mounted once in the app. Reads only the world store's live announcements (subscribeLedgerAppended):
// entries fetched again after a reconnect are never announced there, so they never toast.
// Same look as the app's other toast (UndoDeleteToast); no movement, so nothing changes with reduced motion.
// Both sit in one stack, bottom right by default, moved off open panels, dialogs and the message box
// (useToastPlace). The banner goes by itself after MILESTONE_SHOW_MS on a visible page (not while hovered or focused); its
// sentence stays in the screen readers' status region.
import React, { useCallback, useEffect, useRef, useState } from 'react';
import { useToastPlace } from './useToastPlace.ts';
import { Award, Coins, PartyPopper, X } from 'lucide-react';
import { useOfficeStore } from '../../store/useOfficeStore';
import { subscribeMilestones, useWorldStore, type LedgerAnnouncement } from '../../world/store.ts';
import { useLedgerAnnouncements, useWorldAvailable } from '../../world/hooks.ts';
import { memberNameText, selectMemberName } from '../../world/model.ts';
import type { WorldMilestone } from '@agent-office/shared';
import { currencyName } from './walletFormat.ts';
import { itemName } from './ledgerText.ts';
import {
  addPay,
  badgeSentence,
  batchSentence,
  batchesToSpeak,
  milestoneNews,
  milestoneRewards,
  milestoneSentence,
  nextPayrollTick,
  payItems,
  restTogether,
  visibleBatches,
  whileVisible,
  liveText,
  MILESTONE_SAY_MS,
  MILESTONE_SHOW_MS,
  TOAST_SHOW_MS,
  type MilestoneReward,
  type PayrollBatch,
} from './payrollFeedback.ts';

/** Reward entries kept to name the items on a banner: the ledger's news comes just before the milestone's. */
const REWARDS_KEPT = 20;

export const PayrollToasts: React.FC = () => {
  const available = useWorldAvailable();
  const agents = useOfficeStore((s) => s.agents);
  const members = useWorldStore((s) => s.members);
  const currency = useWorldStore((s) => currencyName(s.catalog));
  const [batches, setBatches] = useState<PayrollBatch[]>([]);
  const [spokenText, setSpokenText] = useState('');
  const catalog = useWorldStore((s) => s.catalog);
  /** What the banner tells now: milestones that come while it shows join it. */
  const [company, setCompany] = useState<readonly WorldMilestone[]>([]);
  const [badges, setBadges] = useState<readonly WorldMilestone[]>([]);
  const [rewards, setRewards] = useState<readonly MilestoneReward[]>([]);
  const [bannerSaid, setBannerSaid] = useState('');
  const [bannerHeld, setBannerHeld] = useState(false);
  const stackRef = useRef<HTMLDivElement | null>(null);
  const bannerRef = useRef<HTMLDivElement | null>(null);
  const spoken = useRef(new Set<number>());
  const [tick, setTick] = useState(0);

  const nameOf = useCallback((agentId: string) => memberNameText(selectMemberName({ members }, agentId, agents)), [members, agents]);
  const tellCompany = useCallback((list: readonly WorldMilestone[], gifts: readonly MilestoneReward[]) => milestoneSentence(
    list, gifts, (id) => itemName(catalog?.items.find((i) => i.id === id) ?? null, true), currency,
  ), [catalog, currency]);
  const nameRef = useRef(nameOf);
  const currencyRef = useRef(currency);
  const tellRef = useRef(tellCompany);
  const rewardsRef = useRef<readonly MilestoneReward[]>([]);
  useEffect(() => { nameRef.current = nameOf; currencyRef.current = currency; tellRef.current = tellCompany; }, [nameOf, currency, tellCompany]);

  const onNews = useCallback((news: LedgerAnnouncement) => {
    const items = payItems(news.entries);
    if (items.length) {
      const now = Date.now();
      setBatches((b) => addPay(visibleBatches(b, now), items, now));
    }
    const gifts = milestoneRewards(news.entries);
    if (gifts.length) {
      rewardsRef.current = [...rewardsRef.current, ...gifts].slice(-REWARDS_KEPT);
      setRewards(rewardsRef.current);
    }
  }, []);
  useLedgerAnnouncements(onNews);

  // Each milestone comes here once. What is read out is only the new ones, once, also when they join a banner; those
  // that come right after each other are one sentence, or the last would replace the others before they are read.
  useEffect(() => {
    let unsaid: WorldMilestone[] = [];
    let timer: number | undefined;
    const say = () => {
      const news = milestoneNews(unsaid);
      unsaid = [];
      timer = undefined;
      const said = [tellRef.current(news.company, rewardsRef.current), badgeSentence(news.badges, nameRef.current)].filter(Boolean).join('');
      if (said) setBannerSaid((previous) => liveText(previous, said));
    };
    const stop = subscribeMilestones((reached) => {
      const news = milestoneNews(reached);
      if (news.company.length) setCompany((shown) => [...shown, ...news.company]);
      if (news.badges.length) setBadges((shown) => [...shown, ...news.badges]);
      unsaid.push(...reached);
      timer ??= window.setTimeout(say, MILESTONE_SAY_MS);
    });
    return () => {
      stop();
      window.clearTimeout(timer);
    };
  }, []);
  useEffect(() => {
    if (!badges.length) return;
    const id = window.setTimeout(() => setBadges([]), TOAST_SHOW_MS);
    return () => window.clearTimeout(id);
  }, [badges]);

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

  const banner = tellCompany(company, rewards);
  const [bannerBefore, bannerRest, bannerAfter] = restTogether(banner);

  // The banner goes by itself, counting only the time the page can be seen; never while the pointer or the keyboard is on it.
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
    return whileVisible(MILESTONE_SHOW_MS, () => setCompany([]), document);
  }, [banner, bannerHeld]);

  const showing = available && (batches.length > 0 || badges.length > 0 || !!banner);
  const place = useToastPlace(showing, stackRef);

  if (!available) return null;
  return (
    <>
      {/* Read out once per toast, when its 3-second window closes (not on every merge). */}
      <div className="sr-only" role="status" aria-live="polite" data-testid="payroll-live">{spokenText}</div>
      {/* Milestones and badges, read out once when they come; the sentence stays here after the banner goes. */}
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
          {badges.length > 0 && (
            <div
              data-testid="badge-toast"
              className="pointer-events-auto rounded-xl bg-ao-surface border border-ao-hairline shadow-ao-drawer px-3 py-2 flex items-center gap-2 text-ao-body text-ao-primary"
            >
              <Award className="w-3.5 h-3.5 shrink-0 text-amber-600 dark:text-amber-300" aria-hidden="true" />
              <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">{badgeSentence(badges, nameOf)}</span>
              <button
                type="button"
                aria-label="关闭这条徽章提示"
                title="关闭"
                onClick={() => setBadges([])}
                className="shrink-0 h-7 w-7 rounded-md flex items-center justify-center text-ao-muted hover:text-ao-primary hover:bg-ao-hover cursor-pointer"
              >
                <X className="w-3.5 h-3.5" aria-hidden="true" />
              </button>
            </div>
          )}
          {banner && (
            <div
              data-testid="milestone-banner"
              ref={bannerRef}
              className="pointer-events-auto rounded-xl border border-ao-hairline bg-ao-surface shadow-ao-drawer px-3 py-2 flex items-center gap-3 text-ao-body text-ao-primary"
            >
              <PartyPopper className="w-4 h-4 shrink-0 text-amber-600 dark:text-amber-300" aria-hidden="true" />
              <p className="flex-1 m-0 [overflow-wrap:anywhere] [text-wrap:balance]">{bannerBefore}{bannerRest && <span className="whitespace-nowrap">{bannerRest}</span>}{bannerAfter}</p>
              <button
                type="button"
                onClick={() => { setCompany([]); setBannerHeld(false); }}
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
