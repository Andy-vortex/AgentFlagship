// What a position keeps a member from, in words that say which limit it was and where it is changed (ruling Q9).
// Only with the restrictions in effect (OrgSnapshot.enforced): until then a position is a title and nothing here
// refuses, greys out or warns. The local service does the refusing; the pages only show why beforehand.
import type { OrgAssignmentRefusal, OrgDiagnostic, OrgGrantCode, OrgGrantKey, OrgGrants, OrgSnapshot } from '@agent-office/shared';
import { ORG_GRANT_INFO } from '@agent-office/shared/org';
import { GRANT_TEXT } from '../components/org/orgText.ts';
import { grantValue, memberOrgOf } from './memberOrg.ts';

/** Where every one of these limits is changed. */
export const WHERE_TO_CHANGE = '在「设置 → 组织架构」里改';

const RULE_TEXT = { G1: '「主控只能把活派给自己的下属」', G2: '「复核人的职级要高过所有干活的人」' } as const;

/** 「被「员工」的职位限制拦下：可以当主控（现在：不可以）。要放开，在「设置 → 组织架构」里改。」 */
function limitText(positionName: string, key: OrgGrantKey, grants: OrgGrants): string {
  return `被「${positionName}」的职位限制拦下：${GRANT_TEXT[key].label}（现在：${grantValue(key, grants)}）。要放开，${WHERE_TO_CHANGE}。`;
}

/** Why a member cannot lead now; null when they can, which is always the case while the restrictions are not in effect. */
export function supervisorRefusal(org: Pick<OrgSnapshot, 'enforced' | 'positions' | 'members'> | null | undefined, agentId: string): string | null {
  if (!org?.enforced) return null;
  const position = memberOrgOf(org, agentId)?.position;
  return position && !position.grants.canSupervise ? limitText(position.name, 'canSupervise', position.grants) : null;
}

/** One task a position refused (409 ORG_ASSIGNMENT_REFUSED), for the plan card. */
export function assignmentRefusalText(refusal: Pick<OrgAssignmentRefusal, 'rule' | 'positionId' | 'message'>, org: Pick<OrgSnapshot, 'positions'> | null | undefined): string {
  if (refusal.rule === 'G1' || refusal.rule === 'G2') return `被组织规则${RULE_TEXT[refusal.rule]}拦下。要放开，${WHERE_TO_CHANGE}。`;
  const key = ORG_GRANT_INFO.find((g) => g.code === (refusal.rule as OrgGrantCode))?.key;
  const position = org?.positions.find((p) => p.id === refusal.positionId);
  return key && position ? limitText(position.name, key, position.grants) : `${refusal.message.replace(/。$/, '')}。要放开，${WHERE_TO_CHANGE}。`;
}

/** Problems of the set-up that stop work now: none while the restrictions are not in effect. */
export function orgAlerts(org: Pick<OrgSnapshot, 'enforced' | 'diagnostics'> | null | undefined): readonly OrgDiagnostic[] {
  return org?.enforced ? org.diagnostics.filter((d) => d.severity === 'error') : [];
}
