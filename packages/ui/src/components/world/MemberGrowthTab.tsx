// 「成长」 in the member profile panel (design 6.4, 4.4): title, days, deliveries, and the badge wall, where a
// reached badge can be put on the member's card in the 3D office.
import React from 'react';
import { History } from 'lucide-react';
import { describeWorldFailure } from '../../world/api.ts';
import { useWorldStore } from '../../world/store.ts';
import { useMemberProfile, useMemberStats } from '../../world/hooks';
import { BadgeWall } from './BadgeWall';
import { daysJoined, growthTitle, memberBadges, wornBadge } from './memberGrowth.ts';
import { openMilestoneRecord } from './milestoneRecord.ts';

/** Reads the clock when shown; days change once a day. */
const useNow = () => React.useState(() => Date.now())[0];

export const MemberGrowthTab: React.FC<{ agentId: string }> = ({ agentId }) => {
  const stats = useMemberStats(agentId);
  const milestones = useWorldStore((s) => s.milestones);
  const profile = useMemberProfile(agentId);
  const now = useNow();
  const title = growthTitle(stats.deliveries);
  const days = daysJoined(stats, now);
  const badges = memberBadges(stats, milestones, agentId, now);
  const got = badges.filter((b) => b.reached).length;
  const worn = wornBadge(profile, stats)?.id ?? null;
  const [failed, setFailed] = React.useState<string | null>(null);
  const sending = React.useRef(false);
  /** Puts it on, or takes the worn one off; a click while the last one is on its way does nothing. */
  const wear = async (id: string) => {
    if (sending.current) return;
    sending.current = true;
    setFailed(null);
    const saved = await useWorldStore.getState().updateMemberProfile(agentId, { pinnedBadge: worn === id ? null : id });
    sending.current = false;
    if (saved.ok) return;
    const { headline, hint } = describeWorldFailure('updateMemberProfile', saved.error);
    setFailed(`${headline} ${hint}`);
  };
  const facts: [string, string, string][] = [
    ['growth-deliveries', String(stats.deliveries), '完成的任务'],
    ['growth-clean', String(stats.cleanTier3), '难活一遍做成'],
    ['growth-days', days === null ? '—' : String(days), '入职天数'],
  ];
  return (
    <div className="space-y-4" data-testid="member-growth">
      <section aria-label="称号" className="rounded-xl border border-ao-hairline bg-ao-canvas p-3 space-y-2">
        <p className="flex items-baseline justify-between gap-2">
          <span className="text-ao-heading font-semibold text-ao-primary" data-testid="growth-title">{title.name}</span>
          <span className="text-ao-caption text-ao-secondary" data-testid="growth-next">
            {title.next ? `再完成 ${title.next.left} 个任务，就是「${title.next.name}」` : '最高的称号了'}
          </span>
        </p>
        <dl className="grid grid-cols-3 gap-1.5 text-center">
          {facts.map(([id, value, label]) => (
            <div key={id} data-testid={id} className="flex flex-col-reverse rounded-lg bg-ao-surface border border-ao-hairline py-1.5">
              <dt className="text-ao-caption text-ao-muted">{label}</dt>
              <dd className="text-ao-title font-semibold text-ao-primary font-mono-tabular">{value}</dd>
            </div>
          ))}
        </dl>
        <p className="text-ao-caption text-ao-muted">称号靠完成任务攒，和职位没有关系，也不影响分工。</p>
      </section>
      <section aria-label="徽章" className="space-y-2">
        <div className="flex items-baseline justify-between gap-2">
          <h3 className="text-ao-body font-medium text-ao-primary">徽章 <span className="text-ao-muted font-mono-tabular">{got} / {badges.length}</span></h3>
          <button
            type="button"
            data-testid="growth-open-record"
            onClick={(e) => openMilestoneRecord(milestones, e.currentTarget)}
            className="h-7 px-2 -mr-2 rounded-md flex items-center gap-1 text-ao-caption text-ao-secondary hover:text-ao-primary ao-btn-quiet cursor-pointer"
          >
            <History className="w-3 h-3" aria-hidden="true" />看全公司的
          </button>
        </div>
        <p className="text-ao-caption text-ao-muted">
          {got ? '点一枚得到的徽章，把它别在名片上，再点一下取下。' : '完成第一个任务，就能拿到第一枚徽章。'}
        </p>
        <BadgeWall badges={badges} now={now} label="徽章墙" worn={worn} onWear={(id) => void wear(id)} />
        {failed && (
          <p role="alert" data-testid="growth-wear-failed" className="text-ao-caption text-red-700 dark:text-red-300">{failed}</p>
        )}
      </section>
    </div>
  );
};
