// The salary multipliers an import (POST /api/org/check `pay`) or a template would change: each is accepted on its own
// and none is by default. For an import, what a set of ticks comes to is worked out here only to say it; the kernel
// decides it again (crates/kernel/src/org/pay.rs). A template changes the page's draft, which the kernel does not know:
// payRows and settlePay do there what `rows` and `settle` do in the kernel, and are tested against them. storedPay is the one
// answer to "which saved positions would pay something else": for a template, for saving and after a conflict. Pure, so node can test it.
import type { OrgPayChange, OrgPayDifference, OrgPayRow } from '@agent-office/shared';
import { ORG_LIMITS } from '@agent-office/shared/org';

type Accepted = ReadonlySet<string>;

export const PAY_TEXT = {
  title: '工资系数',
  note: '默认不改工资系数，要改请逐行勾选。',
  rules: '没勾选的职位保持现在的系数；没勾选的成员，如果换职位会让系数变，就先留在现在的职位上。勾选一个职位，留在上面的成员都跟着变。新的职位和成员不勾选就按默认的 100%。文件里的其他内容照常导入。',
  wider: '新职位能做的事更多，或职级更高',
  unbound: '不再担任职位，也就没有职位的限制了',
  findings: '按工资系数全部勾选、成员都换到文件里的职位来算；有没勾选的，结果可能不同。',
  refused: '勾选的工资系数和核对的结果对不上',
  effect: '小世界里发工资时，按他当时职位的系数算；没发成、后来补发的，按补发那一刻的系数算。100% 就是不加不减。保存后从下一次发薪起生效，已发的不改。',
  presetInvalid: '有职位的工资系数没填对，先改好，再换模板。',
  form: `填 ${ORG_LIMITS.payMultiplierPct.min} 到 ${ORG_LIMITS.payMultiplierPct.max} 的整数，只用 0-9，不要小数点、正负号、空格或百分号`,
  notConfirmed: '没有保存：有职位的工资系数会变，但没有经过你逐行确认。',
  sameName: '和删掉的那个职位同名，算同一个职位，系数沿用它的；要改就在这里填。',
  conflict: '下面这些职位的工资系数，现在存着的数和你这边的不一样。不勾选就保留现在存着的，勾选才改成你的。',
  clash: '有冲突没处理，现在不能保存：先在页面上方选「用我的改动盖掉它」或「看最新的，放弃我的改动」。',
  clashRows: '有冲突没处理，现在不能保存：先在页面上方逐行选好工资系数，再选「用我的改动盖掉它」或「看最新的，放弃我的改动」。',
} as const;

/** What the rows are called after: the file of an import, or a template. */
export interface PayWords { source: string; after: string; rules: string; sides: boolean }
export const IMPORT_WORDS: PayWords = { source: '文件里', after: '导入后', rules: PAY_TEXT.rules, sides: false };
export const PRESET_WORDS: PayWords = {
  source: '模板里', after: '换成模板后', sides: true,
  rules: '没勾选的职位保持现在的系数；没勾选的成员，如果没了职位会让系数变，就先留在现在的职位上，那个职位也先留着。勾选一个职位，留在上面的成员都跟着变。模板里新的职位不勾选就按默认的 100%。模板里的其他内容照常换上。',
};

/** Beside the other changes in the sentence that sums the file up. */
export const payIntro = (count: number): string => (count ? `；另有 ${count} 处工资系数，默认不改` : '');

/** What payRows and settlePay read of an organization. */
export interface PayOrg {
  positions: readonly { id: string; name: string; payMultiplierPct: number }[];
  members: readonly { agentId: string; positionId: string | null }[];
}

/** A name as the kernel stores it (crates/kernel/src/org/model.rs): no spaces around it and composed (NFC), so two that look the same are the same name. */
export const cleanName = (name: string): string => name.normalize('NFC').trim();

/**
 * `now` with the ids `next` uses: a position that is gone by its id but came back as a new one of the same name is the same
 * position, and has the new id here. `rekeyed` of pay.rs; whatever compares two organizations by id does so after this.
 */
export function rekeyed(now: PayOrg, next: Pick<PayOrg, 'positions'>): PayOrg {
  const has = (org: Pick<PayOrg, 'positions'>, id: string) => org.positions.some((p) => p.id === id);
  const added = next.positions.filter((p) => !has(now, p.id));
  const again = new Map(now.positions.filter((p) => !has(next, p.id))
    .flatMap((p) => { const n = added.find((x) => cleanName(x.name) === cleanName(p.name)); return n ? [[p.id, n.id] as const] : []; }));
  if (!again.size) return now;
  return {
    positions: now.positions.map((p) => ({ ...p, id: again.get(p.id) ?? p.id })),
    members: now.members.map((m) => ({ ...m, positionId: again.get(m.positionId ?? '') ?? m.positionId })),
  };
}

/** The saved position that position `id` of `next` is; null when it is a new one. */
export function storedRow(saved: PayOrg['positions'], next: Pick<PayOrg, 'positions'>, id: string): PayOrg['positions'][number] | null {
  return saved[rekeyed({ positions: saved, members: [] }, next).positions.findIndex((p) => p.id === id)] ?? null;
}

/** Which saved positions would pay something else if `next` were saved over `saved`. */
export const storedPay = (saved: PayOrg, next: PayOrg): OrgPayChange[] =>
  payRows(saved, next).filter((row) => row.subject === 'position' && row.change === 'changed');

/** The members whom another position gives another multiplier than they have as saved: said beside the choice, asked of nobody. */
export const payMoved = (saved: PayOrg, next: PayOrg): OrgPayChange[] =>
  payRows(saved, next).filter((row) => row.subject === 'member' && row.after !== row.before && !Number.isNaN(row.after));

/** What is typed as a multiplier: digits and nothing else, spaces around them aside. Never made into another number: anything else is NaN. */
export const readPct = (text: string): number => (/^[1-9][0-9]*$/.test(text.trim()) ? Number(text.trim()) : NaN);

/** The rows whose multiplier changes when `next` takes the place of `was`; both have the same members. `rows` of pay.rs. */
export function payRows(was: PayOrg, next: PayOrg): OrgPayChange[] {
  const now = rekeyed(was, next);
  const find = (org: PayOrg, id: string | null) => org.positions.find((p) => p.id === id);
  const pct = (org: PayOrg, id: string | null) => find(org, id)?.payMultiplierPct ?? ORG_LIMITS.payMultiplierPct.default;
  const place = (org: PayOrg, id: string | null) => { const p = find(org, id); return p ? { id: p.id, name: p.name } : null; };
  const goesTo = new Map(next.members.map((m) => [m.agentId, m.positionId]));
  const positions = next.positions.filter((p) => pct(now, p.id) !== p.payMultiplierPct).map((p): OrgPayChange => {
    const before = find(now, p.id);
    const holders = now.members.filter((m) => m.positionId === p.id).map((m) => m.agentId);
    return {
      subject: 'position', change: before ? 'changed' : 'added', id: p.id, name: p.name, before: pct(now, p.id), after: p.payMultiplierPct, nowName: before?.name ?? null,
      stay: holders.filter((id) => goesTo.get(id) === p.id), leave: holders.filter((id) => goesTo.get(id) !== p.id),
    };
  });
  const members = next.members.flatMap((m): OrgPayChange[] => {
    const from = now.members.find((x) => x.agentId === m.agentId)?.positionId ?? null;
    const [before, after] = [pct(now, from), pct(next, m.positionId)];
    // The other one is what the new position pays unless its own row is accepted.
    if (from === m.positionId || (after === before && pct(now, m.positionId) === before)) return [];
    return [{ subject: 'member', change: 'changed', id: m.agentId, before, after, from: place(now, from), to: place(next, m.positionId) }];
  });
  return [...positions, ...members];
}

/** `next` with only the accepted multipliers changed: every other row keeps its own, a member by keeping its position. `settle` of pay.rs. */
export function settlePay<P extends PayOrg['positions'][number], M extends PayOrg['members'][number]>(
  now: { positions: P[]; members: M[] }, next: { positions: P[]; members: M[] }, accepted: Accepted,
): { positions: P[]; members: M[] } {
  const pay = payRows(now, next);
  const row = (subject: OrgPayRow['subject'], id: string) => pay.find((r) => r.subject === subject && r.id === id);
  const positions = next.positions.map((p) => { const r = row('position', p.id); return r ? { ...p, payMultiplierPct: payOutcome(r, pay, accepted).pct } : p; });
  const members = next.members.map((m) => { const r = row('member', m.agentId); return r && !payOutcome(r, pay, accepted).moves ? { ...m, positionId: r.from?.id ?? null } : m; });
  const kept = now.positions.filter((p) => members.some((m) => m.positionId === p.id) && !positions.some((x) => x.id === p.id));
  return { positions: [...positions, ...kept], members };
}

/** After a change elsewhere: what is saved now, and what the user's draft has. */
export const CLASH_WORDS: PayWords = { source: '我的', after: '保存后', sides: true, rules: PAY_TEXT.conflict };

/** What a template takes back of the draft, said before it is taken. */
export const payDropped = (rows: readonly OrgPayChange[]): string =>
  `还没保存的工资系数改动会一起换掉：${rows.map((r) => `「${r.name}」${r.before}% → ${r.after}%`).join('、')}。要留着就先保存，再换模板。`;

/** What the kernel says would change without a yes (409 ORG_PAY_NOT_CONFIRMED). */
export const payUnconfirmed = (rows: readonly OrgPayDifference[]): string =>
  rows.map((r) => `「${r.name}」现在是 ${r.stored}%，会变成 ${r.requested}%。`).join('') + '要改就在职位编辑页重填一次工资系数。';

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

/** The members on the position of `row` now who are still on it afterwards, and so earn what it pays. */
function staying(row: OrgPayChange, pay: readonly OrgPayChange[], accepted: Accepted): string[] {
  // Who leaves without a row of its own earns the same there, and goes in any case.
  const goes = (id: string) => pay.every((other) => other.subject !== 'member' || other.id !== id || payOutcome(other, pay, accepted).moves);
  return [...(row.stay ?? []), ...(row.leave ?? []).filter((id) => !goes(id))];
}

/** Whose multiplier the import changes with these ticks: the positions, and every member who then earns another one. */
export function payChanged(pay: readonly OrgPayChange[], accepted: Accepted): { positions: number; members: Set<string> } {
  const positions = pay.filter((row) => row.subject === 'position' && accepted.has(payKey(row)));
  const moved = pay.filter((row) => row.subject === 'member' && payOutcome(row, pay, accepted).pct !== row.before);
  return { positions: positions.length, members: new Set([...positions.flatMap((row) => staying(row, pay, accepted)), ...moved.map((row) => row.id)]) };
}

/** The sentence above 「确认导入」. */
export function payCount(pay: readonly OrgPayChange[], accepted: Accepted): string {
  const { positions, members } = payChanged(pay, accepted);
  if (!positions && !members.size) return '按现在的勾选：工资系数都不变。';
  return `按现在的勾选：${positions} 个职位、${members.size} 位成员的工资系数会变，其余不变。`;
}

/** Whom the row of a position is about, line by line, everybody by name. Empty for a member. */
export function payHolders(row: OrgPayChange, pay: readonly OrgPayChange[], accepted: Accepted, nameOf: (agentId: string) => string, words = IMPORT_WORDS): string[] {
  if (row.subject !== 'position') return [];
  const names = (ids: readonly string[]) => ids.map(nameOf).join('、');
  const now = [...(row.stay ?? []), ...(row.leave ?? [])];
  const stay = staying(row, pay, accepted), go = now.filter((id) => !stay.includes(id));
  const when = accepted.has(payKey(row)) ? `已勾选，${words.after}` : '勾选后';
  const change = `从 ${row.before}% 变成 ${row.after}%`;
  const lines = row.nowName && row.nowName !== row.name ? [`现在叫「${row.nowName}」，${words.source}改名为「${row.name}」。`] : [];
  lines.push(now.length ? `现在由 ${now.length} 位成员担任：${names(now)}。` : '现在没有成员担任。');
  if (stay.length && !go.length) lines.push(`${when}这 ${stay.length} 位的系数都${change}。`);
  else if (stay.length) lines.push(`${when}，留在这个职位上的 ${stay.length} 位（${names(stay)}）系数都${change}。`);
  if (go.length) lines.push(`${names(go)}会离开这个职位，不跟着它变。`);
  const come = pay.filter((other) => other.subject === 'member' && other.to?.id === row.id).map((other) => other.id);
  if (come.length) lines.push(`${words.source}要换到这个职位的有 ${come.length} 位：${names(come)}。他们的系数看各自那一行。`);
  return lines;
}

/** What a member's new position allows more, when it does (`wider`). */
export const payWiderText = (row: OrgPayChange): string | null => (row.wider ? (row.to ? PAY_TEXT.wider : PAY_TEXT.unbound) : null);

/** Which positions a template does not have stay for whoever keeps the salary there. */
export const payKept = (names: readonly string[]): string => `先不删${names.map((name) => `「${name}」`).join('')}：还有成员没勾选工资系数，要留在上面。`;

/**
 * Why a template with what stays beside it does not fit, by name: who was not ticked, which position that keeps and what is in
 * the way. `own`: the template's positions. Empty exactly when it fits (presetFits). `crowded` of pay.rs says it of an import.
 */
export function presetClashes(next: PayOrg, own: PayOrg['positions'], nameOf: (agentId: string) => string): string[] {
  const kept = next.positions.filter((p) => !own.some((x) => x.id === p.id))
    .map((p) => ({ name: cleanName(p.name), who: next.members.filter((m) => m.positionId === p.id).map((m) => nameOf(m.agentId)).join('、') }));
  const found = kept.filter(({ name }) => own.some((x) => cleanName(x.name) === name))
    .map(({ name, who }) => `成员 ${who} 的工资系数没勾，要留在现在的职位「${name}」上，但模板里另有一个职位也叫「${name}」，重名了。勾上 ${who} 的工资系数，再换。`);
  const { max } = ORG_LIMITS.positions;
  const all = own.length + kept.length;
  if (all > max) {
    const list = kept.map(({ name, who }) => `「${name}」（${who}）`).join('、');
    found.push(`模板里有 ${own.length} 个职位，没勾工资系数的成员还要留住 ${kept.length} 个：${list}。加起来 ${all} 个，最多 ${max} 个。至少让其中 ${all - max} 个不用留：把括号里的成员都勾上，再换。`);
  }
  return found;
}

/** Whether the ticks alone make the import change something. */
export const payDoes = (pay: readonly OrgPayChange[], accepted: Accepted): boolean =>
  pay.some((row) => (row.subject === 'position' ? accepted.has(payKey(row)) : payOutcome(row, pay, accepted).moves));

const place = (position: OrgPayChange['from']) => (position ? `「${position.name}」` : '没有职位');

/** 「从 100% 变成 150%」, or for a template both sides: 「现在 150% · 模板里 100%」 */
export function payChangeText(row: OrgPayChange, words = IMPORT_WORDS): string {
  if (words.sides) return `现在 ${row.before}%${row.change === 'added' ? '（新职位，默认的）' : ''} · ${words.source} ${row.after}%`;
  // Only the new position's own row makes a difference here.
  if (row.after === row.before) return `现在 ${row.before}%，文件里也是 ${row.after}%；但${place(row.to)}现在不是这个数`;
  const said = `从 ${row.before}% 变成 ${row.after}%`;
  return row.change === 'added' ? `${said}（新${row.subject === 'position' ? '职位' : '安排'}，默认 ${row.before}%）` : said;
}

/** 「工资系数从 150% 变成 100%」, for a member the user moves by hand (payMoved): the words an import has for it. */
export const payMovedText = (row: OrgPayChange): string => PAY_TEXT.title + payChangeText(row);

/** 「从「员工」换到「总监」」, for a member. */
export const payMoveText = (row: OrgPayChange): string | null =>
  (row.subject === 'position' ? null : `职位：${place(row.from)} → ${place(row.to)}`);

/** What happens to the row with the ticks as they are. */
export function payStatusText(row: OrgPayChange, pay: readonly OrgPayChange[], accepted: Accepted, words = IMPORT_WORDS): string {
  const { pct, moves } = payOutcome(row, pay, accepted);
  const yes = accepted.has(payKey(row));
  if (row.subject === 'position') return yes ? `已勾选：改成 ${pct}%` : `没勾选：不改，${row.change === 'added' ? '用默认的' : '保持'} ${pct}%`;
  if (yes) return `已勾选：换职位，${words.after} ${pct}%`;
  if (moves) return `没勾选：会换职位，系数不变，还是 ${pct}%`;
  const stays = row.from ? `留在${place(row.from)}` : '先不安排职位';
  return `没勾选：${stays}，${pct === row.before ? '还是' : '跟着这个职位变成'} ${pct}%`;
}

/** Why something listed as removed stays after all: a member keeps its multiplier by keeping its position. */
export function heldText(change: { subject: string; change: string; id?: string }, pay: readonly OrgPayChange[], accepted: Accepted): string | null {
  if (change.change !== 'removed') return null;
  const held = pay.filter((row) => row.subject === 'member' && !payOutcome(row, pay, accepted).moves);
  if (change.subject === 'position' && held.some((row) => row.from?.id === change.id)) return '先不删：还有成员没勾选工资系数，要留在这个职位上。';
  if (change.subject === 'member' && held.some((row) => row.id === change.id)) return '先不全删：工资系数没勾选，这位成员会留在现在的职位上；其余个人设置照文件清掉。';
  return null;
}
