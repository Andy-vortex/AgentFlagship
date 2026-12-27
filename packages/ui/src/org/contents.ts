// Whether what is stored is what was to be stored: for a write whose answer never came (store.ts), and for the stand-in
// service (fakeServer.ts). Compared as the kernel compares (`contents` in crates/kernel/src/org/routes.rs).
import type { OrgCheckResponse, OrgPayRow, PutOrgRequest } from '@agent-office/shared';

type Contents = Pick<PutOrgRequest, 'rules' | 'positions' | 'departments' | 'members'>;

/** The same text for the same organization, whatever the order of its keys; without what the page writes anew on each save, and with words as the kernel stores them (trimmed, NFC). */
export function contentsOf({ rules, positions, departments, members }: Contents): string {
  const said = (m: Contents['members'][number]) => m.positionId || m.departmentId || m.reportsTo || m.personalDuty || Object.keys(m.limits).length > 0;
  const byOrder = <T extends { id: string; sortOrder: number }>(list: readonly T[]) => [...list].sort((a, b) => a.sortOrder - b.sortOrder || (a.id < b.id ? -1 : 1));
  return JSON.stringify([
    rules,
    byOrder(positions).map(({ id, name, rank, badge, grants, duties, payMultiplierPct }) => ({ id, name, rank, badge, grants, duties, payMultiplierPct })),
    byOrder(departments).map(({ id, name }) => ({ id, name })),
    members.filter(said).map(({ agentId, positionId, departmentId, reportsTo, personalDuty, limits }) => ({ agentId, positionId, departmentId, reportsTo, personalDuty, limits }))
      .sort((a, b) => (a.agentId < b.agentId ? -1 : 1)),
  ], (_, value: unknown) => (typeof value === 'string' ? value.normalize('NFC').trim()
    : value && typeof value === 'object' && !Array.isArray(value) ? Object.fromEntries(Object.entries(value).sort(([a], [b]) => (a < b ? -1 : 1))) : value));
}

/**
 * Whether a file is imported already, by what checking it says now: nothing is left that importing it with the same ticks
 * would change. A row that was not ticked is still told. Whoever stays where they were for that reason keeps their position
 * and their row, also when the file has neither (`settle` in crates/kernel/src/org/pay.rs).
 */
export function isImported(check: OrgCheckResponse, acceptPay: readonly OrgPayRow[]): boolean {
  if (check.pay.some((row) => acceptPay.some((yes) => yes.subject === row.subject && yes.id === row.id))) return false;
  const staying = check.pay.filter((row) => row.subject === 'member');
  return check.changes.every((c) => c.change === 'removed' && (
    c.subject === 'position' ? staying.some((row) => row.from?.id === c.id)
      : c.subject === 'member' && staying.some((row) => row.id === c.id) && c.fields.every((f) => (f.before ?? '') === '')));
}
