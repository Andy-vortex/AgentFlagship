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

/** How much of what a write was to change is stored. One that was to change nothing cannot be told so. */
export type Part = 'all' | 'some' | 'none';
const partOf = (wanted: number, stored: number): Part | null => (!wanted ? null : stored === wanted ? 'all' : stored ? 'some' : 'none');

/** Every single thing an organization says, by where it says it. What is not there says nothing. */
function pieces(of: Contents): Map<string, string> {
  const [rules, positions, departments, members] = JSON.parse(contentsOf(of)) as [object, { id: string }[], { id: string }[], { agentId: string }[]];
  const all = new Map<string, string>();
  const put = (at: string, value: unknown) => { if (value !== null && value !== '' && value !== undefined) all.set(at, JSON.stringify(value)); };
  const each = (at: string, row: object) => Object.entries(row).forEach(([key, value]) => {
    if (value && typeof value === 'object' && !Array.isArray(value)) Object.entries(value).forEach(([inner, v]) => put(`${at}.${key}.${inner}`, v));
    else put(`${at}.${key}`, value);
  });
  each('rules', rules);
  positions.forEach((p) => each(`position ${p.id}`, p));
  departments.forEach((d) => each(`department ${d.id}`, d));
  members.forEach((m) => each(`member ${m.agentId}`, m));
  return all;
}

/** The ids of the positions and of the departments, each in the order they stand in. */
const rowsOf = (of: Contents): string[][] => (JSON.parse(contentsOf(of)) as [object, ...{ id: string }[][]]).slice(1, 3).map((rows) => (rows as { id: string }[]).map((row) => row.id));
const inOneOrder = (a: string[], b: string[]): boolean => a.filter((id) => b.includes(id)).join('\n') === b.filter((id) => a.includes(id)).join('\n');

/** Of what `wanted` was to change in `before`, how much `now` has. Somebody else may have saved over it, or beside it. */
export function storedPart(before: Contents, wanted: Contents, now: Contents): Part | null {
  const [old, mine, is] = [pieces(before), pieces(wanted), pieces(now)];
  const changed = [...new Set([...old.keys(), ...mine.keys()])].filter((at) => old.get(at) !== mine.get(at));
  const kept = changed.filter((at) => is.get(at) === mine.get(at)).length;
  // The order is a change of its own. Rows added or removed on one side alone say nothing of it.
  const [was, meant, found] = [rowsOf(before), rowsOf(wanted), rowsOf(now)];
  const moved = [0, 1].filter((i) => !inOneOrder(was[i], meant[i]));
  return partOf(changed.length + moved.length, kept + moved.filter((i) => inOneOrder(found[i], meant[i])).length);
}

/** The same of an import: of what the check it was sent after was to change, how much a check has no more. */
export function importedPart(before: OrgCheckResponse, now: OrgCheckResponse, acceptPay: readonly OrgPayRow[]): Part | null {
  const left = (check: OrgCheckResponse) => new Set([
    ...check.changes.flatMap((c) => [`${c.subject} ${c.id} ${c.change === 'changed' ? '' : c.change}`, ...c.fields.map((f) => `${c.subject} ${c.id} ${f.field}`)]),
    ...check.pay.filter((row) => acceptPay.some((yes) => yes.subject === row.subject && yes.id === row.id)).map((row) => `pay ${row.subject} ${row.id}`),
  ]);
  const still = left(now);
  const wanted = [...left(before)].filter((at) => !at.endsWith(' '));
  return partOf(wanted.length, wanted.filter((at) => !still.has(at)).length);
}
