// What the page says when the limits are switched, or when a change is saved while they hold. It has to be what the kernel
// does (crates/kernel/src/org/effective.rs), and test/org-confirm-findings.test.ts reads it here:
// - A run is asked about at its next step, so switching on and tightening reach the ones under way.
// - A run that began while the limits held is also held to how they were then: loosening, and deleting a position, do not
//   widen it. Switching off frees every run at once.
// - Without a position nobody is limited by one. A member's own limits and the two rules of the company hold all the same.

import { describeFailure } from '../../api/errors.ts';
import type { OrgReadable } from '@agent-office/shared';
import type { OrgSwitchProblem } from '../../org/store.ts';

export type EnforceMode = 'on' | 'off' | 'save' | 'repair' | 'apart';

const NO_POSITION = '没有职位的成员不受职位权限限制';
const NOTHING_HOLDS = '关掉以后，职位权限、单独给成员设的上限和全公司规则都不再拦，正在做的任务也立刻不受限制。';
const STILL_HELD = '单独给他们设的上限和全公司规则照样有效';

/** Who has no position, by name, when the limits are switched on. */
export function withoutPosition(names: readonly string[]): string {
  return `${NO_POSITION}${names.length ? `，现在是：${names.join('、')}` : ''}。${STILL_HELD}。`;
}

/** After 「某某 正担任这个职位，删掉后会变成没有职位，也就不受职位权限限制。」, while the limits hold. */
export const REMOVED_WHILE_HELD = `${STILL_HELD}。限制生效后才开始、还没做完的任务，仍要守开始时的规定。`;

export const ENFORCE_WORDS: Readonly<Record<EnforceMode, { title: string; body: string; findings: (count: number) => string; yes: string; no: string; confirm: string }>> = {
  on: {
    title: '让职位限制生效？',
    body: '之后派工和复核会按职位权限执行，做不到就拒绝。正在做的任务从下一步起也受限制。随时可以关掉。',
    findings: (count) => `体检发现 ${count} 个会让活卡住的问题，逐条确认知道了才能继续：`,
    yes: '我知道，仍然要生效', no: '先不改', confirm: '让限制生效',
  },
  off: {
    title: '关掉职位限制？',
    body: '职位权限、单独给成员设的上限和全公司规则都不再拦，正在做的任务也立刻不受限制。小世界里的工资仍按职位的工资系数算。设好的权限会留着。',
    findings: () => '', yes: '', no: '先不改', confirm: '关掉限制',
  },
  repair: {
    title: '修好开关并关掉限制？',
    body: `刚才没能写进存总开关的那张表。确认后先再写一次，写得进就只把开关记成关着。还是写不进，才把那张表改个名字留着，另外新建一张，开关记成关着；全公司的两条规则读得出来就照抄，读不出来就先关着。职位、部门、成员和设好的权限都不动。${NOTHING_HOLDS}`,
    findings: () => '', yes: '', no: '先不修', confirm: '修好并关掉',
  },
  apart: {
    title: '单独关掉职位限制？',
    body: `挡住的不是总开关。确认后只去写总开关：写得进就只把它记成关着，别的都不动。写不进，才把存总开关的那张表改个名字留着，另外新建一张，开关记成关着；全公司的两条规则读得出来就照抄，读不出来就先关着。读不出来或存不进的那些数据，不会因此修好。${NOTHING_HOLDS}`,
    findings: () => '', yes: '', no: '先不关', confirm: '单独关掉',
  },
  save: {
    title: '保存后会有活卡住，仍然保存？',
    body: '现在还没有保存。职位限制正在生效，这些改动一保存就起作用：收紧的，正在做的任务从下一步起就要守；放宽的，限制生效后才开始、还没做完的任务仍要守开始时的规定。',
    findings: (count) => `体检发现保存后有 ${count} 个会让活卡住的问题（原来就有的也算在内），逐条确认知道了才能保存：`,
    yes: '我知道，仍然要保存', no: '先不保存', confirm: '仍然保存',
  },
};

/** In the order of the page: how a part is called where it can or cannot be read. */
const PARTS: Readonly<Record<keyof OrgReadable, string>> = { switch: '总开关', rules: '全公司规则', positions: '职位和它们的权限', departments: '部门', members: '谁担任什么和个人上限' };

/** Before the limits of data that cannot be read go off: what can be read and what cannot, and what of it is known to stay. */
export function offUnreadBody(readable: OrgReadable | null): string {
  const parts = Object.keys(PARTS) as (keyof OrgReadable)[];
  const named = (can: boolean) => parts.filter((part) => readable?.[part] === can).map((part) => PARTS[part]).join('、');
  const [can, cannot] = [named(true), named(false)];
  const state = !can && !cannot ? '组织架构的数据读不出来，哪些还读得出也不知道。'
    : `组织架构的数据读不出来。${can ? `读得出的：${can}。` : ''}${cannot ? `读不出的：${cannot}。` : '没有查出读不出的是哪一部分。'}`;
  const rules = readable?.rules ? '全公司的两条规则照原样留着。'
    : '全公司的两条规则读不出来，原来是开是关不知道；存它们的那一行要是已经不见了，会重新写一行，两条都记成关着，以后要你重新核对。';
  const kept = readable?.positions && readable.members ? '设好的权限读得出来，会留着。' : '设好的权限还在不在、全不全，现在不知道；读不出的数据这一步不去动它，也不会因此修好。';
  return `${state}确认后只改总开关，把它记成关着。${rules}${kept}${NOTHING_HOLDS}`;
}

/**
 * Pressing the same again never helps, asking for the switch alone does. repair: it is on and takes no writing. apart:
 * something else is in the way, perhaps also of reading what holds now.
 */
export function needsRepair(problem: OrgSwitchProblem | null): 'repair' | 'apart' | null {
  if (problem?.wanted !== 'off' || problem.now === 'off') return null;
  if (problem.error.code === 'ORG_SWITCH_NOT_REACHED') return 'apart';
  return problem.now === 'on' && problem.error.code === 'ORG_SWITCH_DAMAGED' ? 'repair' : null;
}
export const REPAIR_BUTTON = { repair: '修好开关并关掉限制…', apart: '单独关掉限制…' } as const;

const SWITCH_NOW: Readonly<Record<'on' | 'off', Readonly<Record<OrgSwitchProblem['now'], string>>>> = {
  off: {
    on: '没有关掉：刚刚重新读过，职位限制现在仍然开着。',
    unknown: '没有确认关掉：现在不知道职位限制是开着还是关着。',
    off: '刚才关限制的结果没有当场确认；刚刚重新读过，职位限制现在是关着的。',
  },
  on: {
    off: '没有生效：刚刚重新读过，职位限制现在仍然关着。',
    unknown: '没有确认生效：现在不知道职位限制是开着还是关着。',
    on: '刚才让限制生效的结果没有当场确认；刚刚重新读过，职位限制现在是开着的。',
  },
};

/** After a try to switch the limits that is not known to have worked: what they are now, why, and what to do. */
export function switchText({ wanted, now, error }: OrgSwitchProblem): string {
  const { cause, hint, known } = describeFailure('saveOrg', error);
  const next = now === wanted ? '' : now === 'unknown' ? '先点“重新读一次”，看清现在的状态再决定。' : known ? hint : '可以再试一次。';
  return `${SWITCH_NOW[wanted][now]}原因：${(cause ?? '').replace(/。$/, '')}。${next}`;
}

export const ENFORCE_REFUSED = {
  /** The first refusal of a save, and what is said once the question was closed without a yes. */
  save: '没有保存：这样改会带来还没确认的严重问题。',
  saveHint: '你的改动还在；再按一次保存，逐条确认后才会存下。',
  saveAgain: '没有保存：体检的结果又变了，没打勾的请再看一遍。',
  /** Every finding was accepted, or there is none: then the kernel refuses because it applies no positions. */
  notYet: '没有保存：这一版的本地服务还不能让职位限制生效。',
} as const;
