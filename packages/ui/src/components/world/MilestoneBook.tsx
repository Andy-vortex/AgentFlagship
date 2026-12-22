// 「里程碑」 in the top bar: the record of what the office and its members reached. What was reached while the app
// was closed comes first, since its banner was never shown; a count on the button says there is something. The
// live banner and its confetti are PayrollToasts.tsx and the 3D office; nothing here celebrates or pays.
import React, { useEffect, useId, useMemo, useRef, useState } from 'react';
import { Trophy, X } from 'lucide-react';
import type { WorldMilestone } from '@agent-office/shared';
import { useOfficeStore } from '../../store/useOfficeStore';
import { useMemberNames } from '../../world/hooks';
import { milestoneKey } from '../../world/model.ts';
import { subscribeMilestones, useWorldStore } from '../../world/store.ts';
import { useStoredJson } from '../../utils/storedJson.ts';
import { Dialog } from '../Dialog';
import { BadgeMedal } from './BadgeMedal';
import { BadgeWall } from './BadgeWall';
import { badgeById } from './memberGrowth.ts';
import {
  closeMilestoneRecord, companyBadges, dayText, knownMilestones, missedMilestones, openMilestoneRecord, seenMilestones, useMilestoneRecord, withSeen,
} from './milestoneRecord.ts';
import { currencyName, formatCoinDelta } from './walletFormat.ts';

/** Keeps the list of what the user was told: everything there is on the first look, and each banner on a visible page. */
function useSeenMilestones(): void {
  const ready = useWorldStore((s) => s.status === 'ready');
  useEffect(() => {
    if (ready && seenMilestones.get() === null) seenMilestones.set(withSeen(null, useWorldStore.getState().milestones));
  }, [ready]);
  useEffect(() => {
    // A hidden page keeps its banner until somebody can see it (payrollFeedback.ts whileVisible); so does this.
    let waiting: WorldMilestone[] = [];
    const told = () => {
      if (document.hidden || !waiting.length) return;
      seenMilestones.set(withSeen(seenMilestones.get(), waiting));
      waiting = [];
    };
    const stop = subscribeMilestones((reached) => { waiting.push(...reached); told(); });
    document.addEventListener('visibilitychange', told);
    return () => { stop(); document.removeEventListener('visibilitychange', told); };
  }, []);
}

/** Mounted once, in the top bar; hidden without a world. */
export const MilestoneButton: React.FC = () => {
  useSeenMilestones();
  const ready = useWorldStore((s) => s.status === 'ready');
  const milestones = useWorldStore((s) => s.milestones);
  const seen = useStoredJson(seenMilestones);
  const open = useMilestoneRecord((s) => s.open);
  const missed = useMemo(() => missedMilestones(milestones, seen).length, [milestones, seen]);
  if (!ready) return null;
  return (
    <>
      <button
        type="button"
        data-testid="topbar-milestones"
        aria-label={missed ? `里程碑，你不在的时候达成了 ${missed} 个` : '里程碑'}
        title={missed ? `你不在的时候达成了 ${missed} 个里程碑` : '里程碑'}
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={(e) => openMilestoneRecord(milestones, e.currentTarget)}
        className="ao-no-drag h-7 px-2 rounded-md flex items-center gap-1 text-ao-body text-ao-secondary hover:text-ao-primary ao-btn-quiet cursor-pointer shrink-0"
      >
        <Trophy className="w-3.5 h-3.5" aria-hidden="true" />
        {missed > 0 && (
          <span aria-hidden="true" data-testid="topbar-milestones-count" className="min-w-4 h-4 px-1 rounded-full bg-amber-700 text-white text-ao-caption leading-4 font-semibold text-center font-mono-tabular">
            {missed > 99 ? '99+' : missed}
          </span>
        )}
      </button>
      {open && <MilestoneRecord />}
    </>
  );
};

/** One line of the lists: the medal, who and what, and when. */
const RecordRow: React.FC<{ milestone: WorldMilestone; who: string | null; now: number; currency: string }> = ({ milestone, who, now, currency }) => {
  const d = badgeById(milestone.id);
  if (!d) return null;
  return (
    <li data-testid="milestone-row" data-milestone={milestone.id} className="flex items-center gap-2.5 py-1.5">
      <BadgeMedal badge={d} size={34} />
      <span className="min-w-0 flex-1">
        <span className="block text-ao-body text-ao-primary font-medium truncate">{who ? `${who} · ${d.name}` : d.name}</span>
        <span className="block text-ao-caption text-ao-secondary [overflow-wrap:anywhere]">
          {d.description}{milestone.bonus > 0 ? `，奖金 ${formatCoinDelta(milestone.bonus)} ${currency}` : ''}
        </span>
      </span>
      <span className="shrink-0 text-ao-caption text-ao-muted">{dayText(milestone.achievedAt, now)}</span>
    </li>
  );
};

/** Members' badges shown before 「再看」. */
const PAGE = 12;

const MilestoneRecord: React.FC = () => {
  const { missed, opener } = useMilestoneRecord();
  const milestones = useWorldStore((s) => s.milestones);
  const stats = useWorldStore((s) => s.memberStats);
  const level = useWorldStore((s) => s.layout?.level ?? 0);
  const currency = useWorldStore((s) => currencyName(s.catalog));
  const team = useOfficeStore((s) => s.agents.filter((a) => a.installed).length);
  const nameOf = useMemberNames();
  const titleId = useId();
  const closeRef = useRef<HTMLButtonElement>(null);
  const [now] = useState(() => Date.now());
  const [shown, setShown] = useState(PAGE);
  const company = companyBadges(milestones, stats, { level, team });
  const members = knownMilestones(milestones).filter((m) => m.agentId !== null).reverse();
  const row = (m: WorldMilestone) => (
    <RecordRow key={milestoneKey(m)} milestone={m} who={m.agentId === null ? null : nameOf(m.agentId).name} now={now} currency={currency} />
  );
  const heading = 'text-ao-body font-medium text-ao-primary';

  return (
    <Dialog
      open
      onClose={closeMilestoneRecord}
      labelledBy={titleId}
      placement="right"
      as="aside"
      portal
      reclaimFocus
      initialFocus={closeRef}
      returnFocus={opener}
      testId="milestone-record"
      layerClassName="top-10 z-50"
      backdropClassName="bg-ao-scrim"
      className="h-full w-[400px] max-w-full bg-ao-surface border-l border-ao-hairline shadow-ao-drawer flex flex-col"
    >
      <div className="shrink-0 px-4 py-3 border-b border-ao-hairline flex items-center gap-2">
        <h2 id={titleId} className="flex-1 text-ao-title font-semibold text-ao-primary">里程碑</h2>
        <button ref={closeRef} type="button" aria-label="关闭里程碑" onClick={closeMilestoneRecord} className="h-7 w-7 rounded-md flex items-center justify-center text-ao-muted hover:text-ao-primary ao-btn-quiet cursor-pointer">
          <X className="w-4 h-4" aria-hidden="true" />
        </button>
      </div>
      {/* Scrolls by itself, also from the keyboard: most of what is in it is not a control. */}
      <div
        // eslint-disable-next-line jsx-a11y/no-noninteractive-tabindex
        tabIndex={0}
        role="region"
        aria-labelledby={titleId}
        className="flex-1 min-h-0 overflow-y-auto px-4 py-3 space-y-5 ao-panel-scroll"
      >
        {missed.length > 0 && (
          <section data-testid="milestone-missed" className="rounded-xl border border-amber-500/50 bg-amber-500/10 px-3 py-2">
            <h3 className={heading}>你不在的时候</h3>
            <ul>{missed.map(row)}</ul>
          </section>
        )}
        <section data-testid="milestone-company" className="space-y-2">
          <h3 className={heading}>全公司 <span className="text-ao-muted font-mono-tabular">{company.filter((b) => b.reached).length} / {company.length}</span></h3>
          <BadgeWall badges={company} now={now} label="全公司的里程碑" />
        </section>
        <section data-testid="milestone-members" className="space-y-1">
          <h3 className={heading}>成员的徽章</h3>
          {members.length ? <ul>{members.slice(0, shown).map(row)}</ul> : <p className="text-ao-body text-ao-muted">还没有。有人完成第一个任务，这里就有了。</p>}
          {members.length > shown && (
            <button type="button" data-testid="milestone-more" onClick={() => setShown((n) => n + PAGE)} className="h-7 px-2 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer">
              再看 {Math.min(PAGE, members.length - shown)} 个（还有 {members.length - shown} 个）
            </button>
          )}
        </section>
      </div>
    </Dialog>
  );
};
