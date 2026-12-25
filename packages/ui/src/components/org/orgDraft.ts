// The organization page's draft: a copy of the saved organization the user edits, sent whole on save.
// Pure, so node can test it. Field names and limits come from packages/shared/src/org.ts.
import type {
  OrgDepartmentInput, OrgDiagnostic, OrgDiagnosticCode, OrgDuties, OrgGrants, OrgMemberInput, OrgPositionInput, OrgPreset, OrgRules, OrgSnapshot,
  OrgTaskRole, PutOrgRequest,
} from '@agent-office/shared';
import { assignBadgeShapes, ORG_GRANT_INFO, ORG_LIMITS, ORG_NEW_POSITION_GRANTS, ORG_TASK_ROLES } from '@agent-office/shared/org';
import type { OrgPayChange } from '@agent-office/shared';
import type { OrgSaveOutcome } from '../../org/store.ts';
import { hasForbidden } from '../../world/model.ts';
import { NOTHING_ACCEPTED, payRows, settlePay } from './orgPay.ts';

export interface OrgDraft {
  /** The saved revision this draft started from; sent with the save. */
  revision: number;
  rules: OrgRules;
  /** In display order; sortOrder is written from it when sending. */
  positions: OrgPositionInput[];
  departments: OrgDepartmentInput[];
  members: OrgMemberInput[];
}

const byOrder = (a: { sortOrder: number }, b: { sortOrder: number }) => a.sortOrder - b.sortOrder;

export function draftOf(org: OrgSnapshot): OrgDraft {
  return structuredClone({
    revision: org.revision,
    rules: org.rules,
    positions: [...org.positions].sort(byOrder).map(({ id, name, rank, badge, grants, duties, payMultiplierPct, sortOrder }) =>
      ({ id, name, rank, badge, grants, duties, payMultiplierPct, sortOrder })),
    departments: org.departments.map(({ id, name, sortOrder }) => ({ id, name, sortOrder })),
    members: org.members.map(({ agentId, positionId, departmentId, reportsTo, personalDuty, limits }) =>
      ({ agentId, positionId, departmentId, reportsTo, personalDuty, limits })),
  });
}

/** The badge shape number of every position of the draft: the saved ones keep theirs, a new one shows what the save will give it. */
export function draftShapes(draft: OrgDraft, org: Pick<OrgSnapshot, 'positions'>): Map<string, number> {
  return assignBadgeShapes(new Map(org.positions.map((p) => [p.id, p.badgeShape])), draft.positions.map((p) => p.id));
}

/** A name as the kernel stores it (crates/kernel/src/org/model.rs): no spaces around it and composed (NFC), so two that look the same are the same name. */
export const cleanName = (name: string): string => name.normalize('NFC').trim();

const trimDuties = (d: OrgDuties): OrgDuties => ({
  summary: d.summary.trim(), items: d.items.map((s) => s.trim()).filter(Boolean), focusRoles: d.focusRoles, tags: d.tags,
});

/** The body of PUT /api/org. `enforced` is always said by the caller: an ordinary save never changes it. */
export function requestOf(draft: OrgDraft, enforced: boolean, acknowledge?: OrgDiagnosticCode[]): PutOrgRequest {
  return {
    revision: draft.revision,
    enforced,
    rules: draft.rules,
    positions: draft.positions.map((p, i) => ({
      ...p, name: cleanName(p.name), sortOrder: i, duties: trimDuties(p.duties),
      grants: { ...p.grants, writeScope: p.grants.writeScope.map((s) => s.trim()).filter(Boolean) },
    })),
    departments: draft.departments.map((d) => ({ ...d, name: cleanName(d.name) })),
    members: draft.members.filter((m) => m.positionId || m.departmentId || m.reportsTo || m.personalDuty || Object.keys(m.limits).length > 0),
    ...(acknowledge?.length ? { acknowledge } : {}),
  };
}

/**
 * The draft to keep after `sent` was saved or not. A refused save loses nothing; after a good one only what
 * was typed meanwhile stays, on top of what was just saved.
 */
export function draftAfterSave(outcome: OrgSaveOutcome, sent: OrgDraft, now: OrgDraft | null): OrgDraft | null {
  if (!outcome.ok) return now;
  return now === null || now === sent ? null : { ...now, revision: outcome.org.revision };
}

/** Whether saving would change anything (what is sent, not what was typed: a trailing space is no change). */
export function isDirty(draft: OrgDraft, org: OrgSnapshot): boolean {
  const sent = (d: OrgDraft) => JSON.stringify({ ...requestOf(d, false), revision: 0 });
  return sent(draft) !== sent(draftOf(org));
}

/** Whether any program-enforced limit differs (position grants P1–P13, rules, or who holds which position). */
export function limitsChanged(draft: OrgDraft, org: OrgSnapshot): boolean {
  const limits = (d: OrgDraft) => {
    const r = requestOf(d, false);
    return JSON.stringify([r.rules, r.positions.map((p) => [p.id, p.rank, p.grants]), r.members.map((m) => [m.agentId, m.positionId])]);
  };
  return limits(draft) !== limits(draftOf(org));
}

export function newPositionId(random: () => string = () => crypto.randomUUID()): string {
  return `pos_${random().replace(/-/g, '').slice(0, 16)}`;
}

export function canAddPosition(draft: OrgDraft): boolean {
  return draft.positions.length < ORG_LIMITS.positions.max;
}

export function addPosition(draft: OrgDraft, id: string): OrgDraft {
  if (!canAddPosition(draft)) return draft;
  const names = new Set(draft.positions.map((p) => p.name));
  let name = '新职位';
  for (let n = 2; names.has(name); n++) name = `新职位 ${n}`;
  const position: OrgPositionInput = {
    id, name, rank: 5, badge: 'gray', grants: structuredClone(ORG_NEW_POSITION_GRANTS),
    duties: { summary: '按任务要求完成工作', items: [], focusRoles: [], tags: [] },
    payMultiplierPct: ORG_LIMITS.payMultiplierPct.default, sortOrder: draft.positions.length,
  };
  return { ...draft, positions: [...draft.positions, position] };
}

/** Deletes a position; whoever held it has none afterwards. The last one stays. */
export function removePosition(draft: OrgDraft, id: string): OrgDraft {
  if (draft.positions.length <= ORG_LIMITS.positions.min) return draft;
  return {
    ...draft,
    positions: draft.positions.filter((p) => p.id !== id),
    members: draft.members.map((m) => (m.positionId === id ? { ...m, positionId: null } : m)),
  };
}

export function movePosition(draft: OrgDraft, id: string, by: -1 | 1): OrgDraft {
  const from = draft.positions.findIndex((p) => p.id === id);
  const to = from + by;
  if (from < 0 || to < 0 || to >= draft.positions.length) return draft;
  const positions = [...draft.positions];
  [positions[from], positions[to]] = [positions[to], positions[from]];
  return { ...draft, positions };
}

export function patchPosition(draft: OrgDraft, id: string, patch: Partial<Omit<OrgPositionInput, 'id'>>): OrgDraft {
  return { ...draft, positions: draft.positions.map((p) => (p.id === id ? { ...p, ...patch } : p)) };
}

export function patchGrants(draft: OrgDraft, id: string, patch: Partial<OrgGrants>): OrgDraft {
  return { ...draft, positions: draft.positions.map((p) => (p.id === id ? { ...p, grants: { ...p.grants, ...patch } } : p)) };
}

export function patchDuties(draft: OrgDraft, id: string, patch: Partial<OrgDuties>): OrgDraft {
  return { ...draft, positions: draft.positions.map((p) => (p.id === id ? { ...p, duties: { ...p.duties, ...patch } } : p)) };
}

/** Adds or removes a role, keeping the contract's order. */
export function toggleRole(roles: readonly OrgTaskRole[], role: OrgTaskRole): OrgTaskRole[] {
  return ORG_TASK_ROLES.filter((r) => (r === role ? !roles.includes(r) : roles.includes(r)));
}

export function assignPosition(draft: OrgDraft, agentId: string, positionId: string | null): OrgDraft {
  if (draft.members.some((m) => m.agentId === agentId)) {
    return { ...draft, members: draft.members.map((m) => (m.agentId === agentId ? { ...m, positionId } : m)) };
  }
  return { ...draft, members: [...draft.members, { agentId, positionId, departmentId: null, reportsTo: null, personalDuty: '', limits: {} }] };
}

export function holdersOf(draft: OrgDraft, positionId: string): string[] {
  return draft.members.filter((m) => m.positionId === positionId).map((m) => m.agentId);
}

/** The draft with everything of the template, salary multipliers too; people keep a position or department it still has. */
function wholePreset(draft: OrgDraft, preset: OrgPreset): OrgDraft {
  const { rules, positions, departments } = structuredClone(preset.document);
  const has = (list: readonly { id: string }[], id: string | null) => (id !== null && list.some((x) => x.id === id) ? id : null);
  return {
    revision: draft.revision, rules, positions: positions.sort(byOrder), departments,
    members: draft.members.map((m) => ({ ...m, positionId: has(positions, m.positionId), departmentId: has(departments, m.departmentId) })),
  };
}

/** The salary multipliers the template would change: each row is accepted on its own, as in an import. */
export function presetPay(draft: OrgDraft, preset: OrgPreset): OrgPayChange[] {
  const limited = (id: string | undefined) => draft.positions.some((p) => p.id === id && restrictionCount(p.grants) > 0);
  // A template gives nobody another position, it only takes some away, and with them what they forbid.
  return payRows(draft, wholePreset(draft, preset)).map((row) => (row.subject === 'member' ? { ...row, wider: limited(row.from?.id) } : row));
}

/** Puts a template in place. Only the salary multipliers in `accepted` change; every position and member keeps the others. */
export function applyPreset(draft: OrgDraft, preset: OrgPreset, accepted: ReadonlySet<string> = NOTHING_ACCEPTED): OrgDraft {
  const next = wholePreset(draft, preset);
  return { ...next, ...settlePay(draft, next, accepted) };
}

/** Whether the positions that stay for a member fit beside the template's: the kernel refuses two of one name, and too many. */
export function presetFits({ positions }: OrgDraft): boolean {
  return positions.length <= ORG_LIMITS.positions.max && new Set(positions.map((p) => cleanName(p.name))).size === positions.length;
}

/** What applyPreset takes away with these ticks: the members who lose their position, and how many departments go. */
export function presetLosses(draft: OrgDraft, preset: OrgPreset, accepted: ReadonlySet<string> = NOTHING_ACCEPTED): { members: string[]; departments: number } {
  const { departments } = preset.document;
  const { members } = applyPreset(draft, preset, accepted);
  return {
    members: draft.members.filter((m, i) => m.positionId !== null && members[i].positionId === null).map((m) => m.agentId),
    departments: draft.departments.filter((d) => !departments.some((x) => x.id === d.id)).length,
  };
}

// ---- checks before sending (the local service checks again) -----------------------------------

export interface DraftProblem { positionId: string; field: string; text: string }

const lengthOf = (s: string) => [...s.trim()].length;

function textProblem(value: string, min: number, max: number): string | null {
  if (hasForbidden(value.trim())) return '不能包含换行或不可见的控制字符';
  const n = lengthOf(value);
  if (n < min) return '不能为空';
  return n > max ? `最多 ${max} 个字` : null;
}

/** The same rule as the kernel's is_write_scope (crates/kernel/src/org/model.rs), with a reason. */
export function scopeProblem(prefix: string): string | null {
  const p = prefix.trim();
  const text = textProblem(p, 1, ORG_LIMITS.writeScope.max);
  if (text) return text;
  if (p.includes('\\')) return '请用 / 分隔，不要用反斜杠';
  if (p.startsWith('/') || /^[a-z]:/i.test(p)) return '写项目里的相对路径，例如 src/ui/';
  if (p.includes(':')) return '不能包含冒号';
  if (!p.endsWith('/')) return '要以 / 结尾，例如 src/ui/';
  const folders = p.slice(0, -1).split('/');
  if (folders.includes('..')) return '不能包含 ..';
  if (folders.includes('.')) return '不用写 ./，直接写 src/ui/';
  if (folders.includes('')) return '多了一个 /';
  return folders.every((f) => f.trim() === f) ? null : '文件夹名前后不能有空格';
}

function numberProblem(value: number | null, min: number, max: number): string | null {
  return value === null || (Number.isInteger(value) && value >= min && value <= max) ? null : `填 ${min} 到 ${max} 的整数，或留空`;
}

export function problemsOf(draft: OrgDraft): DraftProblem[] {
  const out: DraftProblem[] = [];
  const names = new Map<string, number>();
  for (const p of draft.positions) names.set(cleanName(p.name), (names.get(cleanName(p.name)) ?? 0) + 1);
  for (const p of draft.positions) {
    const add = (field: string, text: string | null) => { if (text) out.push({ positionId: p.id, field, text }); };
    const L = ORG_LIMITS;
    add('name', textProblem(cleanName(p.name), L.positionName.min, L.positionName.max) ?? ((names.get(cleanName(p.name)) ?? 0) > 1 ? '和别的职位重名了' : null));
    const pay = L.payMultiplierPct;
    add('payMultiplierPct', Number.isInteger(p.payMultiplierPct) && p.payMultiplierPct >= pay.min && p.payMultiplierPct <= pay.max ? null : `填 ${pay.min} 到 ${pay.max} 的整数`);
    add('summary', textProblem(p.duties.summary, L.dutySummary.min, L.dutySummary.max));
    p.duties.items.forEach((item, i) => add(`items.${i}`, item.trim() ? textProblem(item, L.dutyItems.min, L.dutyItems.max) : null));
    const scopes = p.grants.writeScope.filter((s) => s.trim());
    add('writeScope', scopes.length > L.writeScope.maxCount ? `最多 ${L.writeScope.maxCount} 个文件夹`
      : scopes.map((s) => { const why = scopeProblem(s); return why && `「${s.trim()}」${why}`; }).find(Boolean) ?? null);
    add('timeLimitSecs', numberProblem(p.grants.timeLimitSecs, L.timeLimitSecs.min, L.timeLimitSecs.max));
    add('maxTasksPerRun', numberProblem(p.grants.maxTasksPerRun, L.maxTasksPerRun.min, L.maxTasksPerRun.max));
    add('maxAttempts', numberProblem(p.grants.maxAttempts, L.maxAttempts.min, L.maxAttempts.max));
  }
  return out;
}

/**
 * The input a refused save's `path` is about, such as positions[1].grants.writeScope[0]; null when the page has
 * no input for it. Its numbers count what was sent, which leaves blank duty lines out (requestOf).
 */
export function placeOf(sent: OrgDraft, path: string): Omit<DraftProblem, 'text'> | null {
  const [, index, field, item] = /^positions\[(\d+)\]\.(name|payMultiplierPct|duties\.summary|duties\.items|grants\.(?:writeScope|timeLimitSecs|maxTasksPerRun|maxAttempts))(?:\[(\d+)\])?$/.exec(path) ?? [];
  const position = sent.positions[Number(index)];
  if (!position) return null;
  if (field !== 'duties.items') return { positionId: position.id, field: field.replace(/^.*\./, '') };
  const line = position.duties.items.flatMap((s, i) => (s.trim() ? [i] : []))[Number(item)];
  return line === undefined ? null : { positionId: position.id, field: `items.${line}` };
}

// ---- turning enforcement on -------------------------------------------------------------------

/** Error-level findings, one per code: each needs its own tick before enforcing. */
export function findingsToAcknowledge(diagnostics: readonly OrgDiagnostic[]): OrgDiagnostic[] {
  const seen = new Set<OrgDiagnosticCode>();
  return diagnostics.filter((d) => d.severity === 'error' && !seen.has(d.code) && seen.add(d.code));
}

export function canEnforce(diagnostics: readonly OrgDiagnostic[], ticked: ReadonlySet<OrgDiagnosticCode>): boolean {
  return findingsToAcknowledge(diagnostics).every((d) => ticked.has(d.code));
}

/** How many of the thirteen limits differ from "no limit", for the position list. */
export function restrictionCount(grants: OrgGrants): number {
  return ORG_GRANT_INFO.filter(({ key }) => {
    const v = grants[key];
    if (typeof v === 'boolean') return !v;
    if (key === 'roles') return (v as OrgTaskRole[]).length < ORG_TASK_ROLES.length;
    return Array.isArray(v) ? v.length > 0 : v !== null;
  }).length;
}
