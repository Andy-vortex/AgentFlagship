// Payday feedback (block B16, design 6.6) and milestones (block U17): the rules behind the payroll toast, the
// milestone banner and the badge toast. Pure, so the unit tests cover the merge window and the wording.
// Amounts are the kernel's: the only sum made here is 「共 +N」, the members' shares of a merged
// toast added up for display. Nothing here decides money.
import { MILESTONES, type LedgerEntry, type MilestoneDefinition, type WorldMilestone } from '@agent-office/shared/world';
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
 * The toast's sentence. One salary: 「小林 完成了《修登录页》，+240 金币（金库 +60）」 (the ledger's wording,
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

// ---- milestones (block U17) ------------------------------------------------------------------------

const DEFINITIONS: ReadonlyMap<string, MilestoneDefinition> = new Map(MILESTONES.map((m) => [m.id, m]));

/**
 * What the news shows: the company's milestones on the banner, the members' on the lighter badge toast. An id this
 * version does not know (a newer kernel) has no name to show and is left out; it still counts as reached.
 */
export function milestoneNews(reached: readonly WorldMilestone[]): { company: WorldMilestone[]; badges: WorldMilestone[] } {
  const known = reached.filter((m) => DEFINITIONS.has(m.id));
  return { company: known.filter((m) => m.agentId === null), badges: known.filter((m) => m.agentId !== null) };
}

/** An item a milestone brought. Read from the ledger's reward entry, never guessed from the milestone. */
export interface MilestoneReward { entryId: number; milestoneId: string; itemId: string; toMember: boolean }

export function milestoneRewards(entries: readonly LedgerEntry[]): MilestoneReward[] {
  return entries.flatMap((e) => (e.kind === 'reward' && e.reward
    ? [{ entryId: e.id, milestoneId: e.reward.milestoneId, itemId: e.reward.itemId, toMember: e.agentId !== null }] : []));
}

/** The part of the office an expansion opens (compared with the floor plan in test/world-celebration.test.ts). */
export const LEVEL_OPENS: Readonly<Record<string, string>> = { 'level-1': '会议区', 'level-4': '露台', 'level-5': '大堂', 'level-6': '高管室' };

function whatHappened(m: WorldMilestone): string {
  const opened = Object.prototype.hasOwnProperty.call(LEVEL_OPENS, m.id) ? `，${LEVEL_OPENS[m.id]}已开放` : '';
  return `${DEFINITIONS.get(m.id)?.description ?? ''}${opened}`;
}

/** Named one by one up to this many. */
const NAMED = 3;

/**
 * The banner's sentence. One: 「达成里程碑「第一次扩建」：办公室扩建成大开间，会议区已开放。」; several name each. The bonus is
 * what the kernel paid (only told here: the balance changes with the ledger entry alone), the items are those of the
 * reward entries.
 */
export function milestoneSentence(
  reached: readonly WorldMilestone[],
  rewards: readonly MilestoneReward[] = [],
  itemNameOf: (itemId: string) => string = (id) => id,
  currency: string = DEFAULT_CURRENCY,
): string {
  if (!reached.length) return '';
  const name = (m: WorldMilestone) => DEFINITIONS.get(m.id)?.name ?? m.id;
  const head = reached.length === 1
    ? `达成里程碑「${name(reached[0])}」：${whatHappened(reached[0])}。`
    : `达成 ${reached.length} 个里程碑：${reached.slice(0, NAMED).map((m) => `「${name(m)}」${whatHappened(m)}`).join('；')}${reached.length > NAMED ? `；还有 ${reached.length - NAMED} 个` : ''}。`;
  const bonus = reached.reduce((sum, m) => sum + m.bonus, 0);
  const ids = new Set(reached.map((m) => m.id));
  const gifts = (toMember: boolean) => [...new Set(rewards.filter((r) => ids.has(r.milestoneId) && r.toMember === toMember).map((r) => `「${itemNameOf(r.itemId)}」`))].join('');
  const toCompany = gifts(false);
  const toMembers = gifts(true);
  return [
    head,
    bonus > 0 ? `奖金 ${formatCoinDelta(bonus)} ${currency}进了金库。` : '',
    toCompany ? `奖励${toCompany}放进了仓库。` : '',
    toMembers ? `交付过的成员都得到${toMembers}。` : '',
  ].join('');
}

/** The sentence in two or three parts, the middle one being 「还有 N 个。」, which stays on one line: a last line of only 「个。」 says nothing. */
export function restTogether(sentence: string): [before: string, rest: string, after: string] {
  const at = /还有 \d+ 个。/.exec(sentence);
  return at ? [sentence.slice(0, at.index), at[0], sentence.slice(at.index + at[0].length)] : [sentence, '', ''];
}

/** The badge toast's sentence: who got which badge, or how many people did. */
export function badgeSentence(badges: readonly WorldMilestone[], nameOf: (agentId: string) => string): string {
  if (!badges.length) return '';
  const members = [...new Set(badges.map((b) => b.agentId ?? ''))];
  const names = badges.map((b) => DEFINITIONS.get(b.id)?.name ?? b.id);
  if (members.length > 1) return `${members.length} 位成员拿到了 ${badges.length} 枚新徽章`;
  if (badges.length === 1) return `${nameOf(members[0])} 拿到徽章「${names[0]}」：${DEFINITIONS.get(badges[0].id)?.description ?? ''}`;
  return `${nameOf(members[0])} 拿到 ${badges.length} 枚徽章：${names.slice(0, NAMED).map((n) => `「${n}」`).join('')}${names.length > NAMED ? '等' : ''}`;
}

/** How long the milestone banner stays on screen (longer while hovered or focused); screen readers keep it. */
export const MILESTONE_SHOW_MS = 10_000;
/** Milestones reached within this time are read out together. */
export const MILESTONE_SAY_MS = 500;

/**
 * The text to put in a live region so that it is read out even when it says the same as last time: a
 * screen reader only reads a change, so a repeated sentence alternates with one trailing no-break space
 * (invisible, not read). Review round 3, N8.
 */
export function liveText(previous: string, next: string): string {
  if (previous !== next) return next;
  return next.endsWith('\u00a0') ? next.slice(0, -1) : next + '\u00a0';
}

/** The part of `document` the clock below needs. */
export interface VisiblePage {
  readonly hidden: boolean;
  addEventListener(name: 'visibilitychange', fn: () => void): void;
  removeEventListener(name: 'visibilitychange', fn: () => void): void;
}

/** Runs `done` once the page has been visible for `ms` in all: a hidden page stops the clock. Returns how to call it off. */
export function whileVisible(ms: number, done: () => void, page: VisiblePage): () => void {
  let left = ms;
  let since = 0;
  let timer: ReturnType<typeof setTimeout> | null = null;
  const stop = () => {
    if (timer === null) return;
    clearTimeout(timer);
    timer = null;
    left -= Date.now() - since;
  };
  const run = () => {
    if (timer !== null || page.hidden) return;
    since = Date.now();
    timer = setTimeout(() => {
      timer = null;
      page.removeEventListener('visibilitychange', change);
      done();
    }, Math.max(0, left));
  };
  const change = () => (page.hidden ? stop() : run());
  page.addEventListener('visibilitychange', change);
  run();
  return () => {
    stop();
    page.removeEventListener('visibilitychange', change);
  };
}
