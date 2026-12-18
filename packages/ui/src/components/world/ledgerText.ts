// One ledger entry in plain words (block B14). Pure, so the unit tests cover every wording and the
// payroll toast (B16) can reuse the salary sentence. All text from the kernel (task titles, names)
// goes out as plain text; React escapes it.
import type { LedgerEntry, SalaryDetail, WorldCatalogItem } from '@agent-office/shared';
import { DEFAULT_CURRENCY, formatCoinAmount, formatCoins, formatCoinDelta, speakCoinDelta } from './walletFormat.ts';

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
  /** "小林 完成了《修登录页》，得 300 金币；其中金库 30" */
  title: string;
  /** "难度 3 档 · 返工 1 次，按 2 档发" or "个人钱包付款" */
  detail: string;
  kind: '薪水' | '购买' | '其他';
  /** Signed amount for the list's side: "+270", "−60". */
  amount: string;
  /** The same for a screen reader: "收入 270 金币". */
  amountSpoken: string;
  /** The raw change on the list's side, for styling (sign only). */
  delta: number;
  /** Internal ids, for the hover title only ("收进详情"): never in the visible text. */
  ids: string;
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
  // Everything: a salary brings in its gross (member + treasury); a purchase spends its price.
  return entry.kind === 'purchase' ? -Math.abs(entry.gross) : entry.memberDelta + entry.treasuryDelta;
}

/** The salary sentence (also for the payroll toast): "小林 完成了《修登录页》，得 300 金币；其中金库 30". */
export function salarySentence(name: string, salary: Pick<SalaryDetail, 'taskTitle'>, gross: number, treasuryShare: number, currency: string = DEFAULT_CURRENCY): string {
  const head = `${name} 完成了${taskName(salary.taskTitle)}，得 ${formatCoinAmount(gross, currency)}`;
  return treasuryShare > 0 ? `${head}；其中金库 ${formatCoins(treasuryShare)}` : head;
}

export function describeLedgerEntry(entry: LedgerEntry, ctx: LedgerTextContext): LedgerLine {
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
      detail: salary ? salaryTierText(salary) : '薪水',
      kind: '薪水',
      ids: idParts.join(' · '),
      ...amount,
    };
  }
  if (entry.kind === 'purchase') {
    const itemId = entry.purchase?.itemId ?? '';
    if (itemId) idParts.push(`商品 ${itemId}`);
    const name = itemName(itemId ? ctx.itemOf(itemId) : null, ctx.catalogLoaded);
    return {
      title: `${who} 买了 ${name}，花 ${formatCoinAmount(Math.abs(entry.gross), currency)}`,
      detail: entry.agentId === null ? '金库付款' : '个人钱包付款',
      kind: '购买',
      ids: idParts.join(' · '),
      ...amount,
    };
  }
  // A kind this screen does not know yet (a newer kernel): say what moved, nothing more.
  return { title: `${who} 的一笔账目`, detail: '其他', kind: '其他', ids: idParts.join(' · '), ...amount };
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
