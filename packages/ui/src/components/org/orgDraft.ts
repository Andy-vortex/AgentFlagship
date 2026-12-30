// The organization page's draft: a copy of the saved organization the user edits, sent whole on save.
// Pure, so node can test it. Field names and limits come from packages/shared/src/org.ts.
import type {
  OrgAcknowledge, OrgDepartmentInput, OrgDiagnostic, OrgDiagnosticCode, OrgDuties, OrgGrants, OrgMemberInput, OrgPositionInput, OrgPreset, OrgRules, OrgSnapshot,
  OrgTaskRole, PutOrgRequest,
} from '@agent-office/shared';
import { assignBadgeShapes, ORG_GRANT_INFO, ORG_LIMITS, ORG_NEW_POSITION_GRANTS, ORG_TASK_ROLES } from '@agent-office/shared/org';
import type { OrgPayChange, OrgPayConfirmation } from '@agent-office/shared';
import type { OrgSaveOutcome } from '../../org/store.ts';
import { hasForbidden } from '../../world/model.ts';
import { NOTHING_ACCEPTED, PAY_TEXT, cleanName, payKey, payRows, readPct, rekeyed, settlePay, storedPay, storedRow, type PayOrg } from './orgPay.ts';

export { cleanName };

/** A salary multiplier the user said yes to, in the editor or by a tick: of which saved position, from what was saved then (null: a new one) to what. */
export interface PayYes {
  of: string | null;
  from: number | null;
  to: number;
  /** As typed, when it was. */
  text?: string;
}

export interface OrgDraft {
  /** The saved revision this draft started from; sent with the save. */
  revision: number;
  rules: OrgRules;
  /** In display order; sortOrder is written from it when sending. */
  positions: OrgPositionInput[];
  departments: OrgDepartmentInput[];
  members: OrgMemberInput[];
  /** The multipliers saved at `revision`. A position keeps its own, whatever is done to the draft, unless ... */
  saved: PayOrg['positions'];
  /** ... the user said yes to another one here, by the id of the position in the draft. See `settled`. */
  yes: Readonly<Record<string, PayYes>>;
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
    saved: savedPay(org), yes: {},
  });
}

const savedPay = (org: OrgSnapshot): PayOrg['positions'] => org.positions.map(({ id, name, payMultiplierPct }) => ({ id, name, payMultiplierPct }));

type PayBase = Pick<PayYes, 'of' | 'from'>;
/** What a yes to position `id` of `draft` is given for now. */
function baseOf(saved: PayOrg['positions'], draft: OrgDraft, id: string): PayBase {
  const row = storedRow(saved, draft, id);
  return { of: row?.id ?? null, from: row?.payMultiplierPct ?? null };
}

/** The yes that holds for position `id`: given for the saved position it is, and the multiplier that is saved. */
function yesTo(draft: OrgDraft, id: string): PayYes | undefined {
  const [yes, base] = [draft.yes[id], baseOf(draft.saved, draft, id)];
  return yes && (base.of === null || (yes.of === base.of && yes.from === base.from)) ? yes : undefined;
}

/**
 * The draft with the multipliers it may have, whatever steps led to it: a saved position pays what is saved unless the user
 * said yes to that row, also when it was deleted and made anew under its name. The page keeps every draft like this, and nothing
 * else is ever sent (requestOf).
 */
export function settled(draft: OrgDraft): OrgDraft {
  return {
    ...draft,
    positions: draft.positions.map((p) => {
      const payMultiplierPct = yesTo(draft, p.id)?.to ?? baseOf(draft.saved, draft, p.id).from ?? p.payMultiplierPct;
      return Object.is(payMultiplierPct, p.payMultiplierPct) ? p : { ...p, payMultiplierPct };
    }),
  };
}

/** What the input of the position editor shows: as typed, until that no longer holds. */
export function payTyped(draft: OrgDraft, position: OrgPositionInput): string {
  return yesTo(draft, position.id)?.text ?? (Number.isNaN(position.payMultiplierPct) ? '' : String(position.payMultiplierPct));
}

/** Typing a multiplier is a yes to this position's, from what is saved. */
export function typePay(draft: OrgDraft, id: string, text: string): OrgDraft {
  return settled({ ...draft, yes: { ...draft.yes, [id]: { ...baseOf(draft.saved, draft, id), to: readPct(text), text } } });
}

/**
 * After a change elsewhere: the multipliers where this draft has another number than what is saved now. Not what the user
 * already said yes to from that number, and not what is no number at all.
 */
export function payClashes(draft: OrgDraft, org: OrgSnapshot): OrgPayChange[] {
  return storedPay({ positions: savedPay(org), members: org.members }, settled(draft)).filter((row) => {
    const [yes, base] = [yesTo(draft, row.id), baseOf(savedPay(org), draft, row.id)];
    return !Number.isNaN(row.after) && !(yes?.of === base.of && yes.from === base.from);
  });
}

/** The draft over what was saved elsewhere meanwhile. Of the clashing multipliers only the ticked ones are the draft's. */
export function overLatest(draft: OrgDraft, org: OrgSnapshot, ticked: ReadonlySet<string> = NOTHING_ACCEPTED): OrgDraft {
  const yes = { ...draft.yes };
  for (const row of payClashes(draft, org)) {
    if (ticked.has(payKey(row))) yes[row.id] = { ...baseOf(savedPay(org), draft, row.id), to: row.after };
    else if (yes[row.id]?.of !== null) delete yes[row.id];
  }
  return settled({ ...draft, revision: org.revision, saved: savedPay(org), yes });
}

/** The badge shape number of every position of the draft: the saved ones keep theirs, a new one shows what the save will give it. */
export function draftShapes(draft: OrgDraft, org: Pick<OrgSnapshot, 'positions'>): Map<string, number> {
  return assignBadgeShapes(new Map(org.positions.map((p) => [p.id, p.badgeShape])), draft.positions.map((p) => p.id));
}

const trimDuties = (d: OrgDuties): OrgDuties => ({
  summary: d.summary.trim(), items: d.items.map((s) => s.trim()).filter(Boolean), focusRoles: d.focusRoles, tags: d.tags,
});

/**
 * The rows the user said yes to, each from what was saved then. Taken from the yeses alone and never worked out from what
 * differs: a difference nobody agreed to is not in here, so the kernel refuses it (409) instead of being told it was agreed to.
 */
export function payChangesOf(draft: OrgDraft): OrgPayConfirmation[] {
  return draft.positions.flatMap(({ id }) => {
    const yes = yesTo(draft, id);
    return yes && yes.from !== null && yes.from !== yes.to && baseOf(draft.saved, draft, id).of !== null ? [{ positionId: id, from: yes.from, to: yes.to }] : [];
  });
}

/** A list that narrows as it is sent: in one order, so ticking something off and on again is no change; left out when it is no limit. */
const allowed = (list: string[] | null | undefined): string[] | undefined => (list ? [...list].sort() : undefined);

/** Whether the position somebody holds is not there (only after an edit by hand). The kernel saves nothing with one. */
export const isLost = (org: { positions: readonly { id: string }[] }, positionId: string | null): boolean =>
  positionId !== null && !org.positions.some((p) => p.id === positionId);

/** The body of PUT /api/org. `enforced` is always said by the caller: an ordinary save never changes it. */
export function requestOf(from: OrgDraft, enforced: boolean, acknowledge?: OrgAcknowledge[]): PutOrgRequest {
  const draft = settled(from);
  const payChanges = payChangesOf(from);
  return {
    revision: draft.revision,
    enforced,
    rules: draft.rules,
    positions: draft.positions.map((p, i) => ({
      ...p, name: cleanName(p.name), sortOrder: i, duties: trimDuties(p.duties),
      grants: { ...p.grants, writeScope: p.grants.writeScope.map((s) => s.trim()).filter(Boolean), skills: allowed(p.grants.skills), mcpTools: allowed(p.grants.mcpTools) },
    })),
    departments: draft.departments.map((d) => ({ ...d, name: cleanName(d.name) })),
    members: draft.members.filter((m) => m.positionId || m.departmentId || m.reportsTo || m.personalDuty || Object.keys(m.limits).length > 0),
    ...(acknowledge?.length ? { acknowledge } : {}),
    ...(payChanges.length ? { payChanges } : {}),
  };
}

/**
 * The draft to keep after `sent` was saved or not. A refused save loses nothing; after a good one only what
 * was typed meanwhile stays, on top of what was just saved.
 */
export function draftAfterSave(outcome: OrgSaveOutcome, sent: OrgDraft, now: OrgDraft | null): OrgDraft | null {
  if (!outcome.ok) return now;
  if (now === null || now === sent) return null;
  // What was sent is what is saved now. A multiplier typed since was typed on top of it; the others are done.
  const [saved, yes] = [savedPay(outcome.org), { ...now.yes }];
  for (const [id, one] of Object.entries(now.yes)) {
    const base = baseOf(saved, now, id);
    if (base.of === null) continue;
    if (one.to === sent.yes[id]?.to) delete yes[id];
    else yes[id] = { ...one, ...base };
  }
  return settled({ ...now, revision: outcome.org.revision, saved, yes });
}

/** Whether saving would change anything (what is sent, not what was typed: a trailing space is no change). */
export function isDirty(draft: OrgDraft, org: OrgSnapshot): boolean {
  const sent = (d: OrgDraft) => JSON.stringify({ ...requestOf(d, false), revision: 0, payChanges: [] });
  return sent(draft) !== sent(draftOf(org));
}

/** Whether any program-enforced limit differs (position grants P1–P15, rules, or who holds which position). */
export function limitsChanged(draft: OrgDraft, org: OrgSnapshot): boolean {
  const limits = (d: OrgDraft) => {
    const r = requestOf(d, false);
    return JSON.stringify([r.rules, r.positions.map((p) => [p.id, p.rank, p.grants]), r.members.map((m) => [m.agentId, m.positionId])]);
  };
  return limits(draft) !== limits(draftOf(org));
}

const USUAL_PCT = ORG_LIMITS.payMultiplierPct.default;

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
    payMultiplierPct: USUAL_PCT, sortOrder: draft.positions.length,
  };
  // Its own number, for as long as it is not a deleted one come back.
  return { ...draft, positions: [...draft.positions, position], yes: { ...draft.yes, [id]: { of: null, from: null, to: USUAL_PCT } } };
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

/** Everything but the multiplier, which only a yes changes (typePay). Another name can make it a deleted one come back, or no longer. */
export function patchPosition(draft: OrgDraft, id: string, patch: Partial<Omit<OrgPositionInput, 'id' | 'payMultiplierPct'>>): OrgDraft {
  return settled({ ...draft, positions: draft.positions.map((p) => (p.id === id ? { ...p, ...patch } : p)) });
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
    revision: draft.revision, saved: draft.saved, yes: {}, rules, positions: positions.sort(byOrder), departments,
    members: draft.members.map((m) => ({ ...m, positionId: has(positions, m.positionId), departmentId: has(departments, m.departmentId) })),
  };
}

/**
 * What a template is compared with: who holds what in the draft, and for every position the multiplier that is saved. Changes
 * to one that are not saved go with the rest the template replaces (presetDrops); a position deleted in the draft is still saved.
 */
function presetBase(draft: OrgDraft): { positions: OrgPositionInput[]; members: OrgMemberInput[] } {
  const own = settled({ ...draft, yes: Object.fromEntries(Object.entries(draft.yes).filter(([id]) => baseOf(draft.saved, draft, id).of === null)) }).positions;
  const deleted = rekeyed({ positions: draft.saved, members: [] }, draft).positions.filter((p) => !own.some((x) => x.id === p.id));
  // Nobody holds a deleted one, so only its name and multiplier are ever read.
  return { positions: [...own, ...(deleted as OrgPositionInput[])], members: draft.members };
}

/** The salary multipliers the template would change: each row is accepted on its own, as in an import. */
export function presetPay(draft: OrgDraft, preset: OrgPreset): OrgPayChange[] {
  const limited = (agentId: string) => draft.positions.some((p) => p.id === draft.members.find((m) => m.agentId === agentId)?.positionId && restrictionCount(p.grants) > 0);
  // A template gives nobody another position, it only takes some away, and with them what they forbid.
  return payRows(presetBase(draft), wholePreset(draft, preset)).map((row) => (row.subject === 'member' ? { ...row, wider: limited(row.id) } : row));
}

/** The multipliers changed in the draft and not saved, which a template takes back to what is saved. */
export const presetDrops = (draft: OrgDraft): OrgPayChange[] => storedPay({ positions: draft.saved, members: draft.members }, settled(draft));

/** Puts a template in place. Only the salary multipliers in `accepted` change; every position and member keeps the others. */
export function applyPreset(draft: OrgDraft, preset: OrgPreset, accepted: ReadonlySet<string> = NOTHING_ACCEPTED): OrgDraft {
  const next = wholePreset(draft, preset);
  const after = { ...next, ...settlePay(presetBase(draft), next, accepted) };
  const yes: Record<string, PayYes> = {};
  for (const p of after.positions) {
    const base = baseOf(draft.saved, after, p.id);
    // A new position has its own number, the usual one unless its row was accepted.
    if (base.of === null || accepted.has(payKey({ subject: 'position', id: p.id }))) yes[p.id] = { ...base, to: p.payMultiplierPct };
  }
  return settled({ ...after, yes });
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
    add('payMultiplierPct', Number.isInteger(p.payMultiplierPct) && p.payMultiplierPct >= pay.min && p.payMultiplierPct <= pay.max ? null : PAY_TEXT.form);
    add('summary', textProblem(p.duties.summary, L.dutySummary.min, L.dutySummary.max));
    p.duties.items.forEach((item, i) => add(`items.${i}`, item.trim() ? textProblem(item, L.dutyItems.min, L.dutyItems.max) : null));
    const scopes = p.grants.writeScope.filter((s) => s.trim());
    add('writeScope', scopes.length > L.writeScope.maxCount ? `最多 ${L.writeScope.maxCount} 个文件夹`
      : scopes.map((s) => { const why = scopeProblem(s); return why && `「${s.trim()}」${why}`; }).find(Boolean) ?? null);
    add('timeLimitSecs', numberProblem(p.grants.timeLimitSecs, L.timeLimitSecs.min, L.timeLimitSecs.max));
    add('maxTasksPerRun', numberProblem(p.grants.maxTasksPerRun, L.maxTasksPerRun.min, L.maxTasksPerRun.max));
    for (const key of ['skills', 'mcpTools'] as const) add(key, (p.grants[key]?.length ?? 0) > L[key].maxCount ? `最多勾 ${L[key].maxCount} 个` : null);
    add('maxAttempts', numberProblem(p.grants.maxAttempts, L.maxAttempts.min, L.maxAttempts.max));
  }
  return out;
}

/**
 * The input a refused save's `path` is about, such as positions[1].grants.writeScope[0]; null when the page has
 * no input for it. Its numbers count what was sent, which leaves blank duty lines out (requestOf).
 */
export function placeOf(sent: OrgDraft, path: string): Omit<DraftProblem, 'text'> | null {
  const [, index, field, item] = /^positions\[(\d+)\]\.(name|payMultiplierPct|duties\.summary|duties\.items|grants\.(?:writeScope|timeLimitSecs|maxTasksPerRun|maxAttempts|skills|mcpTools))(?:\[(\d+)\])?$/.exec(path) ?? [];
  const position = sent.positions[Number(index)];
  if (!position) return null;
  if (field !== 'duties.items') return { positionId: position.id, field: field.replace(/^.*\./, '') };
  const line = position.duties.items.flatMap((s, i) => (s.trim() ? [i] : []))[Number(item)];
  return line === undefined ? null : { positionId: position.id, field: `items.${line}` };
}

// ---- turning enforcement on -------------------------------------------------------------------

/** Whether an error-level finding carries the non-empty digest the kernel requires for acknowledgement. */
export const hasFindingDigest = (d: OrgDiagnostic): boolean => typeof d.digest === 'string' && d.digest.length > 0;

/**
 * Error-level findings, one per code: each needs its own tick before enforcing.
 * `crates/kernel/src/org/diagnose.rs` emits at most one error finding per code (aggregating multiple
 * affected sessions, lost-position members, or clashing ids into a single entry), pinned by
 * `org::routes_tests::diagnose_emits_at_most_one_finding_per_error_code`.
 */
export function findingsToAcknowledge(diagnostics: readonly OrgDiagnostic[]): OrgDiagnostic[] {
  const seen = new Set<OrgDiagnosticCode>();
  return diagnostics.filter((d) => d.severity === 'error' && !seen.has(d.code) && seen.add(d.code));
}

export function canEnforce(diagnostics: readonly OrgDiagnostic[], accepted: readonly OrgAcknowledge[]): boolean {
  return findingsToAcknowledge(diagnostics).every(
    (d) => hasFindingDigest(d) && accepted.some((a) => a.code === d.code && a.digest === d.digest),
  );
}

/** Whether a refusal with these findings can be answered with a yes: an error-level one is missing a digest or not among the code+digest pairs the request accepted. */
export function needsYes(diagnostics: readonly OrgDiagnostic[], accepted: readonly OrgAcknowledge[] = []): boolean {
  return findingsToAcknowledge(diagnostics).some(
    (d) => !hasFindingDigest(d) || !accepted.some((a) => !!a && typeof a === 'object' && a.code === d.code && a.digest === d.digest),
  );
}

/** How many of the fifteen limits differ from "no limit", for the position list. */
export function restrictionCount(grants: OrgGrants): number {
  return ORG_GRANT_INFO.filter(({ key }) => {
    const v = grants[key] ?? null;
    // An empty list there is "none at all", the strictest of all.
    if (key === 'skills' || key === 'mcpTools') return v !== null;
    if (typeof v === 'boolean') return !v;
    if (key === 'roles') return (v as OrgTaskRole[]).length < ORG_TASK_ROLES.length;
    return Array.isArray(v) ? v.length > 0 : v !== null;
  }).length;
}
