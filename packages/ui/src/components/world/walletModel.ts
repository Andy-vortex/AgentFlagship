// What the wallet chip and the ledger drawer read off the world store (block B14). Pure.
import type { AgentInfo, WorldBalances, WorldMemberProfile } from '@agent-office/shared';
import type { WorldApiError } from '../../world/api.ts';
import type { LedgerFeed, LedgerFeedQuery, WorldStatus } from '../../world/model.ts';
import { selectMemberDisplayName } from '../../world/model.ts';

/**
 * Whether the wallet chip (and with it the ledger entry) shows. Hidden while nobody asked for the
 * world ('idle'), while the first answer is on its way ('loading' with no earlier failure: we do
 * not know yet whether this kernel has a world), and on a kernel without world routes
 * ('unavailable'). Shown with data ('ready') and after a real failure ('error', shown as "—").
 */
export function walletVisible(status: WorldStatus, error: WorldApiError | null): boolean {
  if (status === 'ready' || status === 'error') return true;
  return status === 'loading' && error !== null && error.kind !== 'unavailable';
}

export interface WalletMemberRow {
  agentId: string;
  name: string;
  uninstalled: boolean;
  balance: number;
}

/** Whether a member is gone: its world profile says so, or (without a profile) it is not in the agent list. */
export function memberUninstalled(
  agentId: string,
  members: Record<string, WorldMemberProfile>,
  agents: readonly Pick<AgentInfo, 'id'>[],
): boolean {
  const profile = members[agentId];
  if (profile) return !profile.known;
  return !agents.some((a) => a.id === agentId);
}

/**
 * Every member with a profile or a wallet, richest first, then by name. Members who are gone and
 * have nothing left are not listed.
 */
export function walletMemberRows(
  members: Record<string, WorldMemberProfile>,
  balances: WorldBalances,
  agents: readonly Pick<AgentInfo, 'id' | 'displayName'>[],
): WalletMemberRow[] {
  const ids = new Set([...Object.keys(members), ...Object.keys(balances.members)]);
  const rows: WalletMemberRow[] = [];
  for (const agentId of ids) {
    const balance = balances.members[agentId] ?? 0;
    const uninstalled = memberUninstalled(agentId, members, agents);
    if (uninstalled && balance === 0) continue;
    rows.push({ agentId, name: selectMemberDisplayName({ members } as Parameters<typeof selectMemberDisplayName>[0], agentId, agents), uninstalled, balance });
  }
  return rows.sort((a, b) => b.balance - a.balance || a.name.localeCompare(b.name, 'zh-CN') || a.agentId.localeCompare(b.agentId));
}

/** The ledger filter the drawer shows: all entries, the treasury's, or one member's. */
export type LedgerFilter = { kind: 'all' } | { kind: 'treasury' } | { kind: 'member'; agentId: string };

/** The B11 query for a filter (one of the three LedgerFeedQuery shapes). */
export function filterQuery(filter: LedgerFilter): LedgerFeedQuery {
  if (filter.kind === 'member') return { agentId: filter.agentId };
  if (filter.kind === 'treasury') return { account: 'treasury' };
  return {};
}

export function filterView(filter: LedgerFilter): 'all' | 'treasury' | 'member' {
  return filter.kind;
}

/**
 * What is paid for and what is not (crates/kernel/src/world/payroll.rs: every task of a run whose receipt says MERGED,
 * once; a question answered in the chat is no run). Stands in the wallet and over the ledger, or in the words of an empty ledger.
 */
export const PAY_RULE = '任务验收通过并合入（本地文件夹是写回）后才发薪水，每个任务一笔；直接问答和没有改动的不发。';

/** The empty-list text for a filter (design 6.5 for "everything"). */
export function emptyLedgerText(filter: LedgerFilter, memberName: string): string {
  if (filter.kind === 'treasury') return `金库还没有进出。成员领薪水时，每笔抽两成进金库。${PAY_RULE}`;
  if (filter.kind === 'member') return `${memberName} 还没有流水。${PAY_RULE}`;
  return `还没有入账。${PAY_RULE}`;
}

/** "共 120 条" when every entry is loaded, else "已加载 50 条，还有更早的". */
export function ledgerCountText(loaded: number, hasMore: boolean): string {
  return hasMore ? `已加载 ${loaded} 条，还有更早的` : `共 ${loaded} 条`;
}

/**
 * What 重试 asks for after a failure: the first page when that is what failed (a refresh after a
 * reconnect, or the first load), the next older page only when an older page failed.
 */
export function ledgerRetryTarget(feed: Pick<LedgerFeed, 'entries' | 'nextBefore' | 'errorAt'> | null | undefined): 'first' | 'older' {
  if (!feed || !feed.entries.length) return 'first';
  return feed.errorAt === 'older' && feed.nextBefore !== null ? 'older' : 'first';
}
