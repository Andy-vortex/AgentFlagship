// Payday feedback (block B16, design 6.6): the rules behind the payroll toast and the first-expansion
// banner. Pure, so the unit tests cover the merge window, the wording and the once-only milestone.
// Amounts are the kernel's: the only sum made here is 「共 +N」, the members' shares of a merged
// toast added up for display. Nothing here decides money.
import type { CatalogCategory, LedgerEntry, OwnedItem } from '@agent-office/shared';
import { taskName } from './ledgerText.ts';
import { DEFAULT_CURRENCY, formatCoinDelta } from './walletFormat.ts';

/** Salaries that arrive within this long of the first one share one toast (design 6.6). */
export const MERGE_WINDOW_MS = 3000;
/** How long a toast stays after its merge window closed. */
export const TOAST_SHOW_MS = 6000;
/** Toasts on screen at most; the oldest goes first. */
export const MAX_TOASTS = 3;

/** One salary as the toast needs it: who, for what, and the kernel's two shares. */
export interface PayItem {
  entryId: number;
  agentId: string;
  taskTitle: string | undefined;
  /** What the member got (the kernel's memberDelta). */
  memberDelta: number;
  /** The treasury's share (the kernel's treasuryDelta). */
  treasuryDelta: number;
}

/** The salary entries of an announcement (purchases and kinds this screen does not know are left out). */
export function payItems(entries: readonly LedgerEntry[]): PayItem[] {
  const items: PayItem[] = [];
  for (const e of entries) {
    if (e.kind !== 'salary' || e.agentId === null) continue;
    items.push({ entryId: e.id, agentId: e.agentId, taskTitle: e.salary?.taskTitle, memberDelta: e.memberDelta, treasuryDelta: e.treasuryDelta });
  }
  return items;
}

/** One toast: the salaries of one merge window. */
export interface PayrollBatch {
  /** The first entry's id: unique, stable as the batch grows. */
  id: number;
  openedAt: number;
  /** Salaries from now on start a new toast; the screen reader hears this one now (once). */
  closesAt: number;
  hideAt: number;
  items: PayItem[];
}

/**
 * Add salaries that arrived at `now`. Inside the open window of the newest toast they join it (an entry
 * already in it is not counted twice); otherwise they open a new toast. At most MAX_TOASTS stay.
 */
export function addPay(batches: readonly PayrollBatch[], items: readonly PayItem[], now: number): PayrollBatch[] {
  if (!items.length) return [...batches];
  const last = batches.at(-1);
  if (last && now < last.closesAt) {
    const known = new Set(last.items.map((i) => i.entryId));
    const fresh = items.filter((i) => !known.has(i.entryId));
    if (!fresh.length) return [...batches];
    return [...batches.slice(0, -1), { ...last, items: [...last.items, ...fresh] }];
  }
  const batch: PayrollBatch = { id: items[0].entryId, openedAt: now, closesAt: now + MERGE_WINDOW_MS, hideAt: now + MERGE_WINDOW_MS + TOAST_SHOW_MS, items: [...items] };
  return [...batches, batch].slice(-MAX_TOASTS);
}

/** Toasts still on screen at `now`. */
export function visibleBatches(batches: readonly PayrollBatch[], now: number): PayrollBatch[] {
  return batches.filter((b) => now < b.hideAt);
}

/** Closed toasts not read out yet, oldest first: each batch is read out once, when its window closes. */
export function batchesToSpeak(batches: readonly PayrollBatch[], spoken: ReadonlySet<number>, now: number): PayrollBatch[] {
  return batches.filter((b) => now >= b.closesAt && !spoken.has(b.id));
}

/** The next moment something changes (a window closes or a toast goes), or null when nothing is pending. */
export function nextPayrollTick(batches: readonly PayrollBatch[], spoken: ReadonlySet<number>, now: number): number | null {
  let next: number | null = null;
  for (const b of batches) {
    for (const at of [spoken.has(b.id) ? null : b.closesAt, b.hideAt]) {
      if (at !== null && at > now && (next === null || at < next)) next = at;
    }
  }
  return next;
}

/**
 * The toast's sentence. One salary: 「小林 完成了《修登录页》，+270 金币（金库 +30）」 (the ledger's wording,
 * design 6.6's shape). One member, several: 「小林 领了 2 笔薪水，共 +450 金币」. Several members:
 * 「3 位成员领了薪水，共 +90 金币」, or 「3 位成员领了 5 笔薪水，共 +… 金币」 when someone was paid twice.
 * 「共」 is the members' shares added up, for display only.
 */
export function batchSentence(items: readonly PayItem[], nameOf: (agentId: string) => string, currency: string = DEFAULT_CURRENCY): string {
  if (!items.length) return '';
  if (items.length === 1) {
    const [one] = items;
    const head = `${nameOf(one.agentId)} 完成了${taskName(one.taskTitle)}，${formatCoinDelta(one.memberDelta)} ${currency}`;
    return one.treasuryDelta > 0 ? `${head}（金库 ${formatCoinDelta(one.treasuryDelta)}）` : head;
  }
  const total = items.reduce((sum, i) => sum + (Number.isFinite(i.memberDelta) ? i.memberDelta : 0), 0);
  const members = [...new Set(items.map((i) => i.agentId))];
  const sum = `共 ${formatCoinDelta(total)} ${currency}`;
  if (members.length === 1) return `${nameOf(members[0])} 领了 ${items.length} 笔薪水，${sum}`;
  const what = items.length === members.length ? '薪水' : ` ${items.length} 笔薪水`;
  return `${members.length} 位成员领了${what}，${sum}`;
}

// ---- first expansion (the one milestone the UI can tell by itself) --------------------------------

/** Catalog category of an item id; null when the catalog does not know it. */
export type CategoryOf = (itemId: string) => CatalogCategory | null;

/**
 * The expansion that is the office's first, or null. `acquired` are the items a live purchase added;
 * `inventoryBefore` is what was owned before it. Only when nothing owned before was an expansion
 * (catalog category 'room') and the purchase added one. The tenth delivery is not counted here
 * (ruling 27: no milestone events in the first version; the UI does not count deliveries itself).
 */
export function firstExpansion(acquired: readonly OwnedItem[], inventoryBefore: readonly OwnedItem[], categoryOf: CategoryOf): OwnedItem | null {
  const added = acquired.find((o) => categoryOf(o.itemId) === 'room');
  if (!added) return null;
  if (inventoryBefore.some((o) => o.id !== added.id && categoryOf(o.itemId) === 'room')) return null;
  return added;
}

/** What was owned before a purchase: the inventory now, without the items it added (it may already hold them). */
export function inventoryBefore(inventory: readonly OwnedItem[], acquired: readonly OwnedItem[]): OwnedItem[] {
  const added = new Set(acquired.map((o) => o.id));
  return inventory.filter((o) => !added.has(o.id));
}

/**
 * The note's one sentence. It says the expansion was bought; the room is not drawn bigger in this version
 * (the 3D office has no expansion yet), so it must not read as if the office already looks different.
 */
export function expansionSentence(itemName: string): string {
  const name = itemName.trim();
  const what = !name ? '第一次扩建' : name.includes('扩建') ? `「${name}」` : `第一次扩建「${name}」`;
  return `公司买下了${what}。新房间这一版还画不出来，办公室暂时看起来不变。`;
}

/** How long the expansion note stays on screen (longer while hovered or focused); screen readers keep it. */
export const MILESTONE_SHOW_MS = 10_000;

/** Shows the first-expansion banner at most once per run of the app. */
export interface MilestoneTracker {
  /** The banner text for this purchase, or null (not a first expansion, or the banner was already shown). */
  check(acquired: readonly OwnedItem[], before: readonly OwnedItem[], categoryOf: CategoryOf, nameOf: (itemId: string) => string): string | null;
  readonly shown: boolean;
}

export function createMilestoneTracker(): MilestoneTracker {
  let shown = false;
  return {
    check(acquired, before, categoryOf, nameOf) {
      if (shown) return null;
      const first = firstExpansion(acquired, before, categoryOf);
      if (!first) return null;
      shown = true;
      return expansionSentence(nameOf(first.itemId));
    },
    get shown() { return shown; },
  };
}

/**
 * The text to put in a live region so that it is read out even when it says the same as last time: a
 * screen reader only reads a change, so a repeated sentence alternates with one trailing no-break space
 * (invisible, not read). Review round 3, N8.
 */
export function liveText(previous: string, next: string): string {
  if (previous !== next) return next;
  return next.endsWith('\u00a0') ? next.slice(0, -1) : next + '\u00a0';
}
