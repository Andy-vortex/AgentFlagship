// One member's place in the organization, for every page that names members: title, duties, superior. Pure.
// Shown only: while the restrictions are not in effect (OrgSnapshot.enforced, false until the local service
// really applies them) nothing here may keep the user from choosing somebody (org/refusal.ts).
import type { OrgGrantKey, OrgGrants, OrgMember, OrgPosition, OrgSnapshot } from '@agent-office/shared';
import { ORG_LIMITS, ORG_UNRESTRICTED_GRANTS, ORG_USER_NODE } from '@agent-office/shared/org';
import { ALLOW_TEXT, GRANT_TEXT, ROLE_TEXT, mcpToolName } from '../components/org/orgText.ts';

export interface MemberOrg {
  member: OrgMember;
  /** null: a row without a position (only a department or a superior). */
  position: OrgPosition | null;
}

export type OrgLike = Pick<OrgSnapshot, 'positions' | 'members'>;

export function memberOrgOf(org: OrgLike | null | undefined, agentId: string | null | undefined): MemberOrg | null {
  const member = agentId ? org?.members.find((m) => m.agentId === agentId) : undefined;
  return member ? { member, position: org!.positions.find((p) => p.id === member.positionId) ?? null } : null;
}

/** Somebody holds a position that is not there any more, which is not the same as none. */
export const placeLost = (of: MemberOrg | null): boolean => of !== null && of.position === null && of.member.positionId !== null;

/** 「总经理 · 研发部」, just the position without a department; null without a position. */
export function positionTitle(of: MemberOrg | null): string | null {
  if (!of?.position) return null;
  return of.member.departmentName ? `${of.position.name} · ${of.member.departmentName}` : of.position.name;
}

/**
 * How a member is named where the plan or a record has the bare id: the id, then in brackets the name the user gave
 * (when it is another one) and the position. 「codex（小柯，部门经理 · 前端部）」
 */
export function memberRefText(agentId: string, name: string, of: MemberOrg | null): string {
  const more = [name.toLowerCase() === agentId.toLowerCase() ? null : name, positionTitle(of)].filter(Boolean);
  return more.length ? `${agentId}（${more.join('，')}）` : agentId;
}

/** Who the member reports to, in words; null when nobody is set. */
export function superiorName(of: MemberOrg | null, nameOf: (agentId: string) => string): string | null {
  const to = of?.member.reportsTo ?? null;
  return to === null ? null : to === ORG_USER_NODE ? '你' : nameOf(to);
}

const seconds = (n: number) => `${n} 秒`;

/**
 * What a permission of a position comes to, in words; a field left empty shows what really holds then.
 * `workerTimeout`: the general limit of a task (设置 → 模型调度), 0 for none, undefined while it is not known.
 * `skillName`: a skill by its key (components/org/skillNames.ts).
 */
export function grantValue(key: OrgGrantKey, grants: OrgGrants, workerTimeout?: number, skillName: (key: string) => string = String): string {
  const value = grants[key];
  if (typeof value === 'boolean') return value ? '可以' : '不可以';
  if (key === 'roles') return grants.roles.length ? grants.roles.map((r) => ROLE_TEXT[r]).join('、') : '都不接';
  if (key === 'writeScope') return grants.writeScope.length ? grants.writeScope.join('、') : '不限';
  if (key === 'skills' || key === 'mcpTools') {
    const list = grants[key];
    if (!list) return ALLOW_TEXT.any;
    return list.length ? `只能用：${list.map(key === 'skills' ? skillName : mcpToolName).join('、')}` : ALLOW_TEXT.none;
  }
  if (key === 'timeLimitSecs') {
    if (value === null) return `跟随通用设置${workerTimeout === undefined ? '' : `：${workerTimeout ? seconds(workerTimeout) : '没有设上限'}`}`;
    return workerTimeout && workerTimeout < Number(value) ? `${seconds(Number(value))}；通用设置更短，按 ${seconds(workerTimeout)}` : seconds(Number(value));
  }
  if (key === 'maxAttempts' && value === null) return `${ORG_LIMITS.maxAttempts.max} 次（默认）`;
  if (typeof value !== 'number') return '不限';
  return key === 'maxAttempts' ? `${value} 次` : `${value} 个`;
}

/** The limits set for this member alone (they can only be stricter than the position's), in words. */
export function ownLimits(of: MemberOrg | null): string[] {
  const limits = of?.member.limits ?? {};
  return (['writeScope', 'timeLimitSecs', 'maxTasksPerRun'] as const).filter((key) => limits[key] !== undefined).map((key) => (
    `${GRANT_TEXT[key].label.replace('（秒）', '')} ${grantValue(key, { ...ORG_UNRESTRICTED_GRANTS, ...limits })}`));
}
