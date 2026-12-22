// One line of what a member earned, on the 3D card: title, deliveries and the badge they wear. A button when the
// profile can be opened (it opens on 「成长」). Nothing for a member the world does not know.
import React from 'react';
import { useWorldStore } from '../../world/store.ts';
import { useMemberStats } from '../../world/hooks';
import { useStoredJson } from '../../utils/storedJson.ts';
import { BadgeMedal } from './BadgeMedal';
import { growthTitle, pinnedBadges, wornBadge } from './memberGrowth.ts';

export const MemberGrowthLine: React.FC<{ agentId: string; onOpen?: () => void }> = ({ agentId, onOpen }) => {
  const known = useWorldStore((s) => s.status === 'ready' && s.members[agentId] !== undefined);
  const stats = useMemberStats(agentId);
  const badge = wornBadge(useStoredJson(pinnedBadges), stats, agentId);
  if (!known) return null;
  const text = `${growthTitle(stats.deliveries).name} · 完成 ${stats.deliveries} 个任务`;
  const inside = (
    <>
      {badge && <BadgeMedal badge={badge} size={22} />}
      <span>{text}{badge ? ` · ${badge.name}` : ''}</span>
    </>
  );
  return onOpen
    ? <button type="button" className="o3d-card__growth" data-testid="office3d-card-growth" title="看成长和徽章" onClick={onOpen}>{inside}</button>
    : <div className="o3d-card__growth" data-testid="office3d-card-growth">{inside}</div>;
};
