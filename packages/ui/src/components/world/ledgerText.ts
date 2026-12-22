// One ledger entry in plain words (block B14). Pure, so the unit tests cover every wording and the
// payroll toast (B16) can reuse the salary sentence. All text from the kernel (task titles, names)
// goes out as plain text; React escapes it.
import type { LedgerEntry, SalaryDetail, WorldCatalogItem } from '@agent-office/shared';
import { MILESTONES } from '@agent-office/shared/world';
import { DEFAULT_CURRENCY, formatCoinAmount, formatCoins, formatCoinDelta, speakCoinDelta } from './walletFormat.ts';
import { joinWithName } from '../uiNames.ts';

/** Which list the entry is shown in: it decides which side of the entry the amount column shows. */
export type LedgerView = 'all' | 'treasury' | 'member';

export interface LedgerTextContext {
  /** The name to show for a member (selectMemberDisplayName). */
  nameOf: (agentId: string) => string;
  /** Whether the member is no longer installed (its profile says known = false, or it is not in the agent list). */
  isUninstalled: (agentId: string) => boolean;
  /** Catalog lookup; null when the catalog is not loaded or the item is not in it. */
  itemOf: (itemId: string) => WorldCatalogItem | null;
  /** Whether the catalog is loaded (to tell "not loaded yet" from "not in the catalog"). */
  catalogLoaded: boolean;
  currency?: string;
  view: LedgerView;
}

export interface LedgerLine {
  /** "小林 完成了《修登录页》，得 300 金币；其中金库 60" */
  title: string;
  /** "难度 3 档 · 返工 1 次，按 2 档发 · 职位系数 ×1.5" or "个人钱包付款" */
  detail: string;
  kind: '薪水' | '购买' | '里程碑奖金' | '里程碑奖励' | '其他';
  /** Signed amount for the list's side: "+270", "−60". */
  amount: string;
  /** The same for a screen reader: "收入 270 金币". */
  amountSpoken: string;
  /** The raw change on the list's side, for styling (sign only). */
  delta: number;
  /** Internal ids, for the hover title only ("收进详情"): never in the visible text. */
  ids: string;
  /** The row's first line, who and why: "小林完成了《修登录页》", "Claude Code 买了蓝色棒球帽". */
  headline: string;
  /** The row's second line, the money in full: "到手 240 · 进金库 60 · 共 300 金币", "花 60 金币". */
  money: string;
  /** What the right-hand number is: 到手 (the member's share), 进金库 (the treasury's), 共计 (gross), 花费, 赠送 (a reward item, 0). */
  amountLabel: string;
  /** The whole row for a screen reader, one sentence (the list adds the time). */
  spoken: string;
}

/** "小林" or "小林（已卸载）". */
export function memberLabel(name: string, uninstalled: boolean): string {
  return uninstalled ? `${name}（已卸载）` : name;
}

/** "难度 3 档", or with rework "难度 3 档 · 返工 1 次，按 2 档发" (ruling 2: final = max(1, base − rework)). */
export function salaryTierText(salary: Pick<SalaryDetail, 'baseTier' | 'reworkCount' | 'finalTier'>): string {
  const base = `难度 ${salary.baseTier} 档`;
  const rework = Number.isFinite(salary.reworkCount) ? Math.max(0, Math.trunc(salary.reworkCount)) : 0;
  if (rework === 0) return base;
  return `${base} · 返工 ${rework} 次，按 ${salary.finalTier} 档发`;
}

/** "职位系数 ×1.5" for a salary paid with a multiplier; empty at 100 % and when the kernel sent none. */
export function salaryMultiplierText(salary: Pick<SalaryDetail, 'payMultiplierPct'>): string {
  const pct = salary.payMultiplierPct;
  return pct === undefined || !Number.isFinite(pct) || pct === 100 ? '' : `职位系数 ×${pct / 100}`;
}

/** 《修登录页》, or 一个任务 when the title is empty. */
export function taskName(title: string | undefined): string {
  const text = (title ?? '').trim();
  return text ? `《${text}》` : '一个任务';
}

/** The item's name; without the catalog, a fallback that never shows the internal id. */
export function itemName(item: WorldCatalogItem | null, catalogLoaded: boolean): string {
  if (item?.name?.trim()) return item.name.trim();
  return catalogLoaded ? '一件商品（商店里已经没有了）' : '一件商品';
}

/** The amount on the list's side: the member's share, the treasury's, or the whole entry. */
export function ledgerDelta(entry: Pick<LedgerEntry, 'kind' | 'gross' | 'memberDelta' | 'treasuryDelta'>, view: LedgerView): number {
  if (view === 'member') return entry.memberDelta;
  if (view === 'treasury') return entry.treasuryDelta;
  // Everything: the kernel's gross as it is (the UI never adds amounts up); a purchase is money going out.
  // A reward item moves no money (its gross is only what the item is worth).
  if (entry.kind === 'reward') return 0;
  return entry.kind === 'purchase' ? -entry.gross : entry.gross;
}

/** The salary sentence (also for the payroll toast): "小林 完成了《修登录页》，得 300 金币；其中金库 60". */
export function salarySentence(name: string, salary: Pick<SalaryDetail, 'taskTitle'>, gross: number, treasuryShare: number, currency: string = DEFAULT_CURRENCY): string {
  const head = `${name} 完成了${taskName(salary.taskTitle)}，得 ${formatCoinAmount(gross, currency)}`;
  return treasuryShare > 0 ? `${head}；其中金库 ${formatCoins(treasuryShare)}` : head;
}

/** What the right-hand number of a row is, in the list it is shown in (block P3c). */
export function ledgerAmountLabel(kind: LedgerEntry['kind'] | string, view: LedgerView, delta: number): string {
  if (kind === 'purchase') return '花费';
  if (kind === 'bonus') return '进金库';
  if (kind === 'reward') return '赠送';
  if (kind === 'salary') return view === 'member' ? '到手' : view === 'treasury' ? '进金库' : '共计';
  return delta < 0 ? '支出' : '收入';
}

/**
 * The money of a salary as the kernel booked it: memberDelta is what the member got, treasuryDelta the
 * treasury's share, gross the whole pay. Each is shown as it is; nothing is added up or subtracted here.
 */
export function salaryMoney(entry: Pick<LedgerEntry, 'gross' | 'memberDelta' | 'treasuryDelta'>, currency: string = DEFAULT_CURRENCY): string {
  if (entry.treasuryDelta === 0) return `到手 ${formatCoinAmount(entry.memberDelta, currency)}`;
  return `到手 ${formatCoins(entry.memberDelta)} · 进金库 ${formatCoins(entry.treasuryDelta)} · 共 ${formatCoinAmount(entry.gross, currency)}`;
}

export function describeLedgerEntry(entry: LedgerEntry, ctx: LedgerTextContext): LedgerLine {
  const line = describeLedgerEntryText(entry, ctx);
  const currency = ctx.currency ?? DEFAULT_CURRENCY;
  const amountLabel = ledgerAmountLabel(entry.kind, ctx.view, line.delta);
  const right = entry.kind === 'reward'
    ? '右边一栏是赠送，金币不变'
    : `右边一栏是${amountLabel} ${formatCoinAmount(Math.abs(line.delta), currency)}`;
  const spoken = `${line.headline}，${line.money}。${line.kind}，${line.detail}。${right}`;
  return { ...line, amountLabel, spoken };
}

function describeLedgerEntryText(entry: LedgerEntry, ctx: LedgerTextContext): Omit<LedgerLine, 'amountLabel' | 'spoken'> {
  const currency = ctx.currency ?? DEFAULT_CURRENCY;
  const delta = ledgerDelta(entry, ctx.view);
  const who = entry.agentId === null ? '金库' : memberLabel(ctx.nameOf(entry.agentId), ctx.isUninstalled(entry.agentId));
  const amount = { amount: formatCoinDelta(delta), amountSpoken: speakCoinDelta(delta, currency), delta };
  const idParts = [`流水号 ${entry.id}`];
  if (entry.kind === 'salary') {
    const salary = entry.salary;
    if (salary) idParts.push(`任务 ${salary.taskId}`, `运行 ${salary.runId}`);
    return {
      title: salary ? salarySentence(who, salary, entry.gross, entry.treasuryDelta, currency) : `${who} 领到薪水 ${formatCoinAmount(entry.gross, currency)}`,
      detail: salary ? [salaryTierText(salary), salaryMultiplierText(salary)].filter(Boolean).join(' · ') : '薪水',
      kind: '薪水',
      headline: salary ? joinWithName([who, '完成了', taskName(salary.taskTitle)]) : joinWithName([who, '领到薪水']),
      money: salaryMoney(entry, currency),
      ids: idParts.join(' · '),
      ...amount,
    };
  }
  if (entry.kind === 'purchase') {
    const itemId = entry.purchase?.itemId ?? '';
    if (itemId) idParts.push(`商品 ${itemId}`);
    const name = itemName(itemId ? ctx.itemOf(itemId) : null, ctx.catalogLoaded);
    return {
      title: `${who} 买了 ${name}，花 ${formatCoinAmount(entry.gross, currency)}`,
      detail: entry.agentId === null ? '金库付款' : '个人钱包付款',
      kind: '购买',
      headline: joinWithName([who, '买了', name]),
      money: `花 ${formatCoinAmount(entry.gross, currency)}`,
      ids: idParts.join(' · '),
      ...amount,
    };
  }
  if (entry.kind === 'bonus' || entry.kind === 'reward') {
    const milestoneId = entry.bonus?.milestoneId ?? entry.reward?.milestoneId ?? '';
    if (milestoneId) idParts.push(`里程碑 ${milestoneId}`);
    const milestone = MILESTONES.find((m) => m.id === milestoneId)?.name;
    const why = milestone ? `达成里程碑「${milestone}」` : '达成里程碑';
    if (entry.kind === 'bonus') {
      const money = formatCoinAmount(entry.gross, currency);
      return { title: `${why}，金库得 ${money}`, detail: why, kind: '里程碑奖金', headline: why, money: `金库得 ${money}`, ids: idParts.join(' · '), ...amount };
    }
    const itemId = entry.reward?.itemId ?? '';
    if (itemId) idParts.push(`商品 ${itemId}`);
    const name = itemName(itemId ? ctx.itemOf(itemId) : null, ctx.catalogLoaded);
    return {
      title: `${why}，${who} 得到 ${name}`, detail: why, kind: '里程碑奖励', headline: joinWithName([who, '得到', name]), money: '不花钱', ids: idParts.join(' · '), ...amount,
    };
  }
  // A kind this screen does not know yet (a newer kernel): say what moved, nothing more.
  return {
    title: `${who} 的一笔账目`, detail: '其他', kind: '其他', ids: idParts.join(' · '),
    headline: joinWithName([who, '的一笔账目']), money: amount.amountSpoken, ...amount,
  };
}

// ---- time ----------------------------------------------------------------------------------

const pad = (n: number) => String(n).padStart(2, '0');

/** "2026-12-18 14:03:22" in local time; "时间未知" for a bad timestamp. */
export function fullTime(at: number): string {
  if (!Number.isFinite(at)) return '时间未知';
  const d = new Date(at);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

/** "刚刚", "5 分钟前", "3 小时前", "昨天", "4 天前", then the date ("12-01", or "2025-12-01" in another year). */
export function relativeTime(at: number, now: number): string {
  if (!Number.isFinite(at) || !Number.isFinite(now)) return '时间未知';
  const diff = now - at;
  if (diff < 60_000) return '刚刚';
  if (diff < 3_600_000) return `${Math.floor(diff / 60_000)} 分钟前`;
  if (diff < 86_400_000) return `${Math.floor(diff / 3_600_000)} 小时前`;
  const days = Math.floor(diff / 86_400_000);
  if (days === 1) return '昨天';
  if (days < 7) return `${days} 天前`;
  const d = new Date(at);
  const md = `${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
  return d.getFullYear() === new Date(now).getFullYear() ? md : `${d.getFullYear()}-${md}`;
}
