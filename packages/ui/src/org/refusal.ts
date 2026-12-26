// What a position keeps a member from, in words that say which limit it was and where it is changed (ruling Q9).
// Only with the restrictions in effect (OrgSnapshot.enforced): until then a position is a title and nothing here
// refuses, greys out or warns. The local service does the refusing; the pages only show why beforehand.
import type { OrgAssignmentRefusal, OrgDiagnostic, OrgGrantCode, OrgSnapshot } from '@agent-office/shared';
import { ORG_GRANT_INFO } from '@agent-office/shared/org';
import { GRANT_TEXT, orgText } from '../components/org/orgText.ts';
import { grantValue, memberOrgOf } from './memberOrg.ts';

/** Where every one of these limits is changed. */
export const WHERE_TO_CHANGE = '在“设置 → 团队 → 组织架构”里改';

const RULE_TEXT = { G1: '「主控只能把活派给自己的下属」', G2: '「复核人的职级要高过所有干活的人」' } as const;

/** Why a member cannot lead now; null when they can, which is always the case while the restrictions are not in effect. */
export function supervisorRefusal(org: Pick<OrgSnapshot, 'enforced' | 'positions' | 'members'> | null | undefined, agentId: string): string | null {
  if (!org?.enforced) return null;
  const position = memberOrgOf(org, agentId)?.position;
  return position && !position.grants.canSupervise ? `「${position.name}」这个职位不能当主控。要让他带队，${WHERE_TO_CHANGE}。` : null;
}

/**
 * One task a position refused (409 ORG_ASSIGNMENT_REFUSED), for the plan card: the local service's own sentence,
 * which says what was asked and what stopped it. The rest is for a refusal that came without one.
 */
export function assignmentRefusalText(refusal: Pick<OrgAssignmentRefusal, 'rule' | 'positionId' | 'message'>, org: Pick<OrgSnapshot, 'positions'> | null | undefined): string {
  if (refusal.message.trim()) return refusal.message.trim();
  const change = `要放开，${WHERE_TO_CHANGE}。`;
  if (refusal.rule === 'G1' || refusal.rule === 'G2') return `被组织规则${RULE_TEXT[refusal.rule]}拦下。${change}`;
  const key = ORG_GRANT_INFO.find((g) => g.code === (refusal.rule as OrgGrantCode))?.key;
  const position = org?.positions.find((p) => p.id === refusal.positionId);
  return key && position
    ? `「${position.name}」的职位限制不让这样派：“${GRANT_TEXT[key].label}”现在设的是${grantValue(key, position.grants)}。${change}`
    : `职位限制不让这样派。${change}`;
}

/** What the top bar's button says next to 「组织架构」: the problems first, otherwise whether positions limit anything. */
export function orgButtonState(org: Pick<OrgSnapshot, 'enforced' | 'diagnostics'>): string {
  const alerts = orgAlerts(org);
  return alerts.length ? `${alerts.length} 处要处理：${alerts[0].message}` : orgText(org.enforced).state;
}

/** Problems of the set-up that stop work now: none while the restrictions are not in effect. */
export function orgAlerts(org: Pick<OrgSnapshot, 'enforced' | 'diagnostics'> | null | undefined): readonly OrgDiagnostic[] {
  return org?.enforced ? org.diagnostics.filter((d) => d.severity === 'error') : [];
}
