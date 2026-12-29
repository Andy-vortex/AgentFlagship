// The top of the member profile panel: who this is at a glance. The position is the user's choice (organization),
// the title after it is what the member earned. Wherever a position shows, so does whether its limits are in effect.
import React from 'react';
import { AlertTriangle, Settings2 } from 'lucide-react';
import { useOfficeStore } from '../../store/useOfficeStore';
import { useMemberNames, useMemberProfile, useMemberStats } from '../../world/hooks';
import { useOrgStore } from '../../org/store.ts';
import { useMemberOrg } from '../../org/hooks';
import { placeLost, positionTitle, superiorName } from '../../org/memberOrg.ts';
import { MemberAvatar } from '../MemberAvatar';
import { PositionMark } from '../org/BadgeMark';
import { ORG_TEXT } from '../org/orgText.ts';
import { joinWithName } from '../uiNames.ts';
import { BadgeMedal } from './BadgeMedal';
import { daysJoined, growthTitle, wornBadge } from './memberGrowth.ts';

export const MemberProfileHead: React.FC<{ agentId: string; onOpenOrg: () => void }> = ({ agentId, onOpenOrg }) => {
  const agent = useOfficeStore((s) => s.agents.find((a) => a.id === agentId));
  const stats = useMemberStats(agentId);
  const profile = useMemberProfile(agentId);
  const org = useOrgStore((s) => s.org);
  const place = useMemberOrg(agentId);
  const nameOf = useMemberNames();
  const [now] = React.useState(() => Date.now());
  const title = positionTitle(place);
  const lost = placeLost(place);
  const superior = superiorName(place, (id) => nameOf(id).name);
  const badge = wornBadge(profile, stats);
  const days = daysJoined(stats, now);
  return (
    <div className="shrink-0 px-4 py-3 border-b border-ao-hairline flex items-start gap-3" data-testid="member-profile-head">
      <span className="relative shrink-0">
        <MemberAvatar agent={agent} fallbackName={agentId} size="lg" className="scale-125 origin-top-left mr-2 mb-2" />
        {badge && <span className="absolute -right-1.5 -bottom-1.5" title={`别着徽章「${badge.name}」`}><BadgeMedal badge={badge} size={22} /></span>}
      </span>
      <div className="min-w-0 flex-1 space-y-0.5">
        {org && (
          <p className="flex items-center gap-1.5 text-ao-body text-ao-primary" data-testid="member-profile-position">
            {lost && <AlertTriangle className="w-3 h-3 text-red-600 dark:text-red-400 shrink-0" aria-hidden="true" />}
            {place?.position && <PositionMark position={place.position} />}
            <span className="min-w-0 truncate font-medium">{title ?? (lost ? ORG_TEXT.positionLost : '还没有职位')}</span>
            <button
              type="button" onClick={onOpenOrg} data-testid="member-profile-open-org" aria-label="去组织架构里改职位" title="去组织架构里改职位"
              className="shrink-0 w-6 h-6 rounded-md flex items-center justify-center text-ao-muted hover:text-ao-primary ao-btn-quiet cursor-pointer"
            ><Settings2 className="w-3 h-3" aria-hidden="true" /></button>
          </p>
        )}
        {superior && <p className="text-ao-caption text-ao-secondary truncate" data-testid="member-profile-superior">{joinWithName(['上级：', superior])}</p>}
        <p className="text-ao-caption text-ao-secondary" data-testid="member-profile-growth">
          {growthTitle(stats.deliveries).name} · 完成 {stats.deliveries} 个任务{days === null ? '' : ` · 入职 ${days} 天`}
        </p>
        {org && <p className="text-ao-caption text-ao-muted" data-testid="member-profile-enforcement" data-enforced={org.enforced}>{org.enforced ? ORG_TEXT.active : ORG_TEXT.inactive}</p>}
      </div>
    </div>
  );
};
