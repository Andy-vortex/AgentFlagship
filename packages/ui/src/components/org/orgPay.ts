// The salary multipliers in an import preview (POST /api/org/check `pay`): each is accepted on its own and none is by
// default. What a set of ticks comes to is worked out here only to say it; the kernel decides it again when it
// imports (crates/kernel/src/org/pay.rs). Pure, so node can test it.
import type { OrgPayChange, OrgPayRow } from '@agent-office/shared';

type Accepted = ReadonlySet<string>;

export const PAY_TEXT = {
  title: '工资系数',
  note: '默认不改工资系数，要改请逐行勾选。',
  rules: '没勾选的职位保持现在的系数；没勾选的成员，如果换职位会让系数变，就先留在现在的职位上。新的职位和成员不勾选就按默认的 100%。文件里的其他内容照常导入。',
  wider: '新职位能做的事更多，或职级更高',
  findings: '按工资系数全部勾选、成员都换到文件里的职位来算。',
  refused: '勾选的工资系数和核对的结果对不上',
} as const;

/** Beside the other changes in the sentence that sums the file up. */
export const payIntro = (count: number): string => (count ? `；另有 ${count} 处工资系数，默认不改` : '');
export const payCount = (count: number, accepted: number): string => `工资系数共 ${count} 处，勾选了 ${accepted} 处；没勾选的不改。`;

/** What every preview starts with. */
export const NOTHING_ACCEPTED: Accepted = new Set();

export const payKey = (row: OrgPayRow): string => `${row.subject}:${row.id}`;

export function withPay(accepted: Accepted, row: OrgPayRow, on: boolean): Accepted {
  const next = new Set(accepted);
  if (on) next.add(payKey(row));
  else next.delete(payKey(row));
  return next;
}

/** `acceptPay` of the import request. */
export const acceptedRows = (pay: readonly OrgPayChange[], accepted: Accepted): OrgPayRow[] =>
  pay.filter((row) => accepted.has(payKey(row))).map(({ subject, id }) => ({ subject, id }));

/** The multiplier a row has after the import, and whether a member then holds the position the file gives it. */
export function payOutcome(row: OrgPayChange, pay: readonly OrgPayChange[], accepted: Accepted): { pct: number; moves: boolean } {
  const yes = accepted.has(payKey(row));
  if (row.subject === 'position') return { pct: yes ? row.after : row.before, moves: false };
  const own = (id: string | undefined) => pay.find((other) => other.subject === 'position' && other.id === id);
  const [from, to] = [own(row.from?.id), own(row.to?.id)];
  const there = to && !accepted.has(payKey(to)) ? to.before : row.after;
  if (yes || there === row.before) return { pct: there, moves: true };
  return { pct: from && accepted.has(payKey(from)) ? from.after : row.before, moves: false };
}

/** Whether the ticks alone make the import change something. */
export const payDoes = (pay: readonly OrgPayChange[], accepted: Accepted): boolean =>
  pay.some((row) => (row.subject === 'position' ? accepted.has(payKey(row)) : payOutcome(row, pay, accepted).moves));

const place = (position: OrgPayChange['from']) => (position ? `「${position.name}」` : '没有职位');

/** 「从 100% 变成 150%」 */
export function payChangeText(row: OrgPayChange): string {
  // Only the new position's own row makes a difference here.
  if (row.after === row.before) return `现在 ${row.before}%，文件里也是 ${row.after}%；但${place(row.to)}现在不是这个数`;
  const said = `从 ${row.before}% 变成 ${row.after}%`;
  return row.change === 'added' ? `${said}（新${row.subject === 'position' ? '职位' : '安排'}，默认 ${row.before}%）` : said;
}

/** 「从「员工」换到「总监」」, for a member. */
export const payMoveText = (row: OrgPayChange): string | null =>
  (row.subject === 'position' ? null : `职位：${place(row.from)} → ${place(row.to)}`);

/** What happens to the row with the ticks as they are. */
export function payStatusText(row: OrgPayChange, pay: readonly OrgPayChange[], accepted: Accepted): string {
  const { pct, moves } = payOutcome(row, pay, accepted);
  const yes = accepted.has(payKey(row));
  if (row.subject === 'position') return yes ? `已勾选：改成 ${pct}%` : `没勾选：不改，${row.change === 'added' ? '用默认的' : '保持'} ${pct}%`;
  if (yes) return `已勾选：换职位，导入后 ${pct}%`;
  if (moves) return `没勾选：会换职位，系数不变，还是 ${pct}%`;
  const stays = row.from ? `留在${place(row.from)}` : '先不安排职位';
  return `没勾选：${stays}，${pct === row.before ? '还是' : '跟着这个职位变成'} ${pct}%`;
}

/** Why something listed as removed stays after all: a member keeps its multiplier by keeping its position. */
export function heldText(change: { subject: string; change: string; id?: string }, pay: readonly OrgPayChange[], accepted: Accepted): string | null {
  if (change.change !== 'removed') return null;
  const held = pay.filter((row) => row.subject === 'member' && !payOutcome(row, pay, accepted).moves);
  if (change.subject === 'position' && held.some((row) => row.from?.id === change.id)) return '先不删：还有成员没勾选工资系数，要留在这个职位上。';
  if (change.subject === 'member' && held.some((row) => row.id === change.id)) return '先不全删：工资系数没勾选，这位成员会留在现在的职位上。';
  return null;
}
