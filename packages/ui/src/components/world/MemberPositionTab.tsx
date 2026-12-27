// 「职位」 in the member profile panel: what the user made this member (organization), to read. Changing it is
// done in one place, the organization page. While the restrictions are not in effect every permission says so.
import React from 'react';
import { AlertTriangle } from 'lucide-react';
import type { OrgGrants } from '@agent-office/shared';
import { ORG_GRANT_INFO } from '@agent-office/shared/org';
import { useMemberNames } from '../../world/hooks';
import { useOfficeStore } from '../../store/useOfficeStore';
import { useOrgStore } from '../../org/store.ts';
import { useMemberOrg } from '../../org/hooks';
import { grantValue, ownLimits, placeLost, superiorName } from '../../org/memberOrg.ts';
import { useSkillName } from '../org/skillNames.ts';
import { joinWithName } from '../uiNames.ts';
import { PositionMark } from '../org/BadgeMark';
import { GRANT_TEXT, ORG_TEXT, ROLE_TEXT, orgText } from '../org/orgText.ts';

export const MemberPositionTab: React.FC<{ agentId: string; onOpenOrg: () => void }> = ({ agentId, onOpenOrg }) => {
  const enforced = useOrgStore((s) => s.org?.enforced === true);
  const timeout = useOfficeStore((s) => s.routingPolicy?.workerTimeoutSeconds);
  const place = useMemberOrg(agentId);
  const words = orgText(enforced);
  const uid = React.useId();
  const nameOf = useMemberNames();
  const skillName = useSkillName();
  const position = place?.position ?? null;
  const lost = placeLost(place);
  const name = nameOf(agentId).name;
  const own = ownLimits(place);
  const edit = (
    <button type="button" data-testid="position-open-org" onClick={onOpenOrg} className="h-7 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer">
      {position || lost ? '去组织架构里改' : '去组织架构里安排'}
    </button>
  );
  const facts: [string, React.ReactNode][] = [
    ['职位', position ? <span className="inline-flex items-center gap-1.5"><PositionMark position={position} />{position.name}</span>
      : lost ? <span className="inline-flex items-center gap-1.5"><AlertTriangle className="w-3 h-3 text-red-600 dark:text-red-400 shrink-0" aria-hidden="true" />{ORG_TEXT.positionLost}</span> : '还没有'],
    ['部门', place?.member.departmentName ?? '没有分'],
    ['上级', superiorName(place, (id) => nameOf(id).name) ?? '没有设'],
  ];
  return (
    <div className="space-y-4" data-testid="member-position">
      <section aria-label="在公司里的位置" className="space-y-2">
        <dl className="rounded-lg border border-ao-hairline divide-y divide-ao-hairline text-ao-body">
          {facts.map(([label, value]) => (
            <div key={label} className="px-2 py-1.5 flex items-baseline justify-between gap-2">
              <dt className="shrink-0 text-ao-secondary">{label}</dt>
              <dd className="min-w-0 truncate text-ao-primary font-medium">{value}</dd>
            </div>
          ))}
        </dl>
        {!position && <p className="text-ao-body text-ao-secondary">{joinWithName([name, lost ? ORG_TEXT.positionLostMember : words.noPosition])}</p>}
        {edit}
      </section>
      {position && (
        <>
          <section aria-labelledby={`${uid}-duties`} data-testid="position-duties" className="space-y-1">
            <h3 id={`${uid}-duties`} className="text-ao-body font-medium text-ao-primary">{words.softTitle}</h3>
            {position.duties.summary && <p className="text-ao-body text-ao-primary [overflow-wrap:anywhere]">{position.duties.summary}</p>}
            {position.duties.items.length > 0 && (
              <ul className="pl-4 list-disc text-ao-body text-ao-secondary space-y-0.5">
                {position.duties.items.map((item, i) => <li key={i} className="[overflow-wrap:anywhere]">{item}</li>)}
              </ul>
            )}
            {(position.duties.focusRoles.length > 0 || position.duties.tags.length > 0) && (
              <p className="flex flex-wrap items-center gap-1 text-ao-caption text-ao-secondary">
                擅长
                {[...new Set([...position.duties.focusRoles.map((r) => ROLE_TEXT[r]), ...position.duties.tags])].map((t) => <span key={t} className="px-1.5 rounded-full border border-ao-hairline">{t}</span>)}
              </p>
            )}
            {place?.member.personalDuty && <p className="text-ao-body text-ao-secondary [overflow-wrap:anywhere]">{joinWithName(['只给', name, `的补充：${place.member.personalDuty}`])}</p>}
            <p className="text-ao-caption text-ao-muted">{words.softBody}</p>
          </section>
          <section aria-labelledby={`${uid}-grants`} data-testid="position-grants" className="space-y-1">
            <h3 className="flex items-center gap-1.5 text-ao-body font-medium text-ao-primary">
              <span id={`${uid}-grants`}>{words.hardTitle}</span>
              <span data-testid="position-enforcement" className="px-1.5 rounded border border-ao-hairline text-ao-caption text-ao-secondary font-normal">{enforced ? ORG_TEXT.active : ORG_TEXT.inactive}</span>
            </h3>
            <p className="text-ao-caption text-ao-muted">{words.body}</p>
            <dl className="divide-y divide-ao-hairline">
              {ORG_GRANT_INFO.map(({ key }) => (
                <div key={key} className="py-1 flex items-baseline gap-2 text-ao-body">
                  <dt className="min-w-0 flex-1 text-ao-secondary">{GRANT_TEXT[key].label}</dt>
                  <dd className="shrink-0 max-w-[45%] text-right text-ao-primary [overflow-wrap:anywhere]">{grantValue(key, position.grants as OrgGrants, timeout, skillName)}</dd>
                  {!enforced && <span className="shrink-0 text-ao-caption text-ao-muted">{ORG_TEXT.inactiveTag}</span>}
                </div>
              ))}
            </dl>
            {own.length > 0 && <p data-testid="position-own-limits" className="text-ao-caption text-ao-secondary [overflow-wrap:anywhere]">{joinWithName(['只给', name, `另外收紧的：${own.join('；')}${enforced ? '' : `（${ORG_TEXT.inactiveTag}）`}`])}</p>}
          </section>
        </>
      )}
      <section aria-label="职位管不到的事" className="rounded-lg bg-ao-subtle px-3 py-2 space-y-1 text-ao-caption text-ao-secondary">
        <p>{ORG_TEXT.onlyYou}</p>
        <p>{ORG_TEXT.yourSwitches}</p>
        <p>{ORG_TEXT.oneLeader}</p>
      </section>
    </div>
  );
};
