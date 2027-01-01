// Organization (positions, departments, who holds which position, reporting lines and the
// permissions a position grants): design ext-roles.md, rulings ext-rulings.md part one.
// Types, limits and a few pure helpers only. No imports, so node can load
// `@agent-office/shared/org` directly (as world.ts). String lengths count Unicode code points
// of the trimmed value; text follows the member-profile rules (one line, no control or
// zero-width characters). Position and department names are composed (NFC)
// first. The kernel serves everything here but GET /api/org/effective/{agentId}
// (docs/kernel-contract/openapi.yaml); nothing applies positions to dispatch or
// review yet, so it refuses to switch `enforced` on.

/** Task roles a position may take (P4) and is good at (duties.focusRoles); the same values as a plan task's role. */
export type OrgTaskRole = 'design' | 'implement' | 'verify' | 'docs';
export const ORG_TASK_ROLES: readonly OrgTaskRole[] = ['design', 'implement', 'verify', 'docs'];

/** Badge colour keys, a fixed palette; the UI maps each key to its own colours. */
export const ORG_BADGES = ['gray', 'red', 'orange', 'amber', 'green', 'teal', 'blue', 'indigo', 'purple', 'pink', 'gold'] as const;
export type OrgBadge = (typeof ORG_BADGES)[number];

/** Preset positions inserted by the migration (never assigned to anyone by it). */
export const ORG_PRESET_POSITION_IDS = ['pos.chairman', 'pos.gm', 'pos.director', 'pos.manager', 'pos.staff'] as const;
export type OrgPresetPositionId = (typeof ORG_PRESET_POSITION_IDS)[number];

/**
 * Numbers of the shapes on the badges (OrgPosition.badgeShape): a preset has the number of its place in
 * ORG_PRESET_POSITION_IDS; from `ownFirst` up to `count` - 1 those of the positions the user makes, one for each an
 * organization may have, so no two positions ever share one. What a number looks like is the UI's table.
 */
export const ORG_BADGE_SHAPE_NUMBERS = { ownFirst: 5, count: 37 } as const;

/**
 * A shape number for each position of `ids` (in their stored order). The kernel does this on every save and is the one
 * that counts (crates/kernel/src/org/badge_shape.rs); here for a draft that is not saved yet, so it shows what the save
 * will give. The user's own keep what `kept` says and otherwise get the lowest free number. badge_shape_cases.json, next
 * to the kernel's, holds the two together.
 */
export function assignBadgeShapes(kept: ReadonlyMap<string, number>, ids: readonly string[]): Map<string, number> {
  const { ownFirst, count } = ORG_BADGE_SHAPE_NUMBERS;
  const shapes = new Map<string, number>();
  const taken = new Set<number>();
  for (const id of ids) {
    const preset = (ORG_PRESET_POSITION_IDS as readonly string[]).indexOf(id);
    const number = preset >= 0 ? preset : kept.get(id);
    if (number === undefined || (preset < 0 && (!Number.isInteger(number) || number < ownFirst || number >= count || taken.has(number)))) continue;
    taken.add(number);
    shapes.set(id, number);
  }
  let next = ownFirst;
  for (const id of ids) {
    if (shapes.has(id)) continue;
    while (taken.has(next)) next++;
    taken.add(next);
    shapes.set(id, next);
  }
  return shapes;
}
/** Ids of positions and departments the user creates: a prefix and 16 lower-case hex digits. */
export const ORG_POSITION_ID_PATTERN = /^pos_[0-9a-f]{16}$/;
export const ORG_DEPARTMENT_ID_PATTERN = /^dept_[0-9a-f]{16}$/;
/**
 * `reportsTo` value for "the user" (the chairman node, which is not a member). Chosen so it can
 * never be a member id: member ids allow only ASCII letters, digits and `._:@-`.
 */
export const ORG_USER_NODE = '~user';

/** Limits the kernel enforces on PUT /api/org and on an import; the UI uses them for counters. */
export const ORG_LIMITS = {
  positionName: { min: 1, max: 12 },          // ext-roles.md 5.2
  departmentName: { min: 1, max: 16 },        // set in R0
  rank: { min: 1, max: 9 },                   // 1 is the highest
  payMultiplierPct: { min: 50, max: 300, default: 100 }, // ruling Q5
  dutySummary: { min: 1, max: 40 },           // ext-roles.md 4.1
  dutyItems: { maxCount: 5, min: 1, max: 60 },
  dutyTags: { maxCount: 8, min: 1, max: 12 },
  personalDuty: { min: 0, max: 60 },
  promptDutyMax: 300,                         // code points of one member's duty block in a prompt
  writeScope: { maxCount: 20, min: 1, max: 120 }, // P10, per prefix
  timeLimitSecs: { min: 30, max: 7200 },      // P11
  maxTasksPerRun: { min: 1, max: 12 },        // P12
  maxAttempts: { min: 1, max: 6 },            // P13; the kernel's own cap is 6
  skills: { maxCount: 100, min: 1, max: 120 },  // P14, per key
  mcpTools: { maxCount: 32, min: 1, max: 64 },  // P15, per name
  positions: { min: 1, max: 32 },             // ruling: presets may be deleted, but one position must remain
  departments: { max: 32 },
  members: { max: 500 },                      // rows of the assignment table; far more than anybody has, and keeps a write quick
  exportBytes: 2097152,                       // as much as a request may carry; only an organization stored right at that size can be a little longer as a file, which an import then refuses
} as const;

/** What a position is for (P16). Only text and focusRoles reach prompts; tags are shown only. */
export interface OrgDuties {
  /** One-line role summary, 1..40. */
  summary: string;
  /** 0..5 items, each 1..60, one line each. */
  items: string[];
  /** What the position is good at; a subset of ORG_TASK_ROLES in that order. Used for dispatch preference instead of free text. */
  focusRoles: OrgTaskRole[];
  /** 0..8 display tags, each 1..12; never in a prompt, never used for dispatch. */
  tags: string[];
}

/**
 * What a position allows (P1–P15, all enforced by the kernel once the organization is enforced).
 * Effective permission = position ∩ the member's own limits ∩ today's rules; a position can only
 * restrict, never widen today's rules. The user's own gates (approving plans, granting commands
 * and plugins, consenting to read other tools' settings) are not permissions and no position has them.
 */
export interface OrgGrants {
  /** P1: may be chosen as a session's supervisor (plans, answers, reviews). */
  canSupervise: boolean;
  /** P2: may review as the supervisor. */
  canReview: boolean;
  /** P3: may take tasks that write files (implement or docs, or with a write scope). */
  canWrite: boolean;
  /** P4: task roles it may take; a subset of ORG_TASK_ROLES in that order, no duplicates ([] = none). */
  roles: OrgTaskRole[];
  /** P5: enters the candidate pool when a task names no member. */
  autoDispatch: boolean;
  /** P6: may be suggested by dispatch advice. */
  advisable: boolean;
  /** P7: may be sent a task with `@name`. */
  mentionable: boolean;
  /** P8: may be dispatched by the supervisor through MCP `dispatch_worker`. */
  mcpDispatchable: boolean;
  /** P9: may be picked to take over on a recovery card. */
  recoveryPickable: boolean;
  /**
   * P10: path prefixes a delivery may touch; [] = no limit. Each 1..120, relative, `/` separators,
   * ends with `/`, no `..` segment, no `\`, no leading `/`; at most 20. Limits what is accepted into
   * the candidate, not what the member writes on disk (there is no sandbox).
   */
  writeScope: string[];
  /** P11: per-task time limit in seconds, 30..7200; null = the global workerTimeoutSeconds. Effective = the smaller one. */
  timeLimitSecs: number | null;
  /** P12: at most this many tasks of one run, 1..12; null = no limit. Not "at the same time" (a member always works one task at a time). */
  maxTasksPerRun: number | null;
  /** P13: at most this many attempts per task, 1..6; null = the kernel's 6. Effective = the smaller one. */
  maxAttempts: number | null;
  /**
   * P14: which of the skills the project allows may be used, by plugin id (`skill:<source>:<id>`, orgSkillKey; the id
   * comes from the file name, so it is the same in every project). Absent or null = no limit, [] = none at all. The
   * project's own grant comes first: a skill listed here is still away while the project does not allow it.
   */
  skills?: string[] | null;
  /**
   * P15: which of the MCP tools the project allows may be called (ORG_MCP_TOOLS), by whoever is the session's
   * supervisor. Absent, null and [] as in `skills`; the project's own grant comes first here too.
   */
  mcpTools?: string[] | null;
}
/** The `skills` entry of a skill, as the kernel's `skill_key` writes it. */
export const orgSkillKey = (skill: { source?: 'global' | 'workspace'; id: string }): string => `skill:${skill.source ?? 'global'}:${skill.id}`;
/** The MCP tools there are, in the kernel's order (`ACTIONS` in crates/kernel/src/orchestrator/plugins.rs). */
export const ORG_MCP_TOOLS = [
  'match_and_load_skill', 'propose_execution_plan', 'dispatch_worker', 'inspect_and_verify', 'search_conversation_history', 'read_history_message',
  'get_repo_map', 'find_symbol', 'read_symbol_body', 'find_references', 'get_project_blueprint',
] as const;
export type OrgMcpTool = (typeof ORG_MCP_TOOLS)[number];
export type OrgGrantKey = keyof OrgGrants;
export type OrgGrantCode = 'P1' | 'P2' | 'P3' | 'P4' | 'P5' | 'P6' | 'P7' | 'P8' | 'P9' | 'P10' | 'P11' | 'P12' | 'P13' | 'P14' | 'P15';

/** Every grant with its code, in P order (the UI lists them in this order). */
export const ORG_GRANT_INFO: readonly { key: OrgGrantKey; code: OrgGrantCode }[] = [
  { key: 'canSupervise', code: 'P1' },
  { key: 'canReview', code: 'P2' },
  { key: 'canWrite', code: 'P3' },
  { key: 'roles', code: 'P4' },
  { key: 'autoDispatch', code: 'P5' },
  { key: 'advisable', code: 'P6' },
  { key: 'mentionable', code: 'P7' },
  { key: 'mcpDispatchable', code: 'P8' },
  { key: 'recoveryPickable', code: 'P9' },
  { key: 'writeScope', code: 'P10' },
  { key: 'timeLimitSecs', code: 'P11' },
  { key: 'maxTasksPerRun', code: 'P12' },
  { key: 'maxAttempts', code: 'P13' },
  { key: 'skills', code: 'P14' },
  { key: 'mcpTools', code: 'P15' },
];

/** Grants that restrict nothing (`skills` and `mcpTools` are absent then): what a member without a position, or any member while the organization is not enforced, gets. */
export const ORG_UNRESTRICTED_GRANTS: OrgGrants = {
  canSupervise: true, canReview: true, canWrite: true, roles: ['design', 'implement', 'verify', 'docs'],
  autoDispatch: true, advisable: true, mentionable: true, mcpDispatchable: true, recoveryPickable: true,
  writeScope: [], timeLimitSecs: null, maxTasksPerRun: null, maxAttempts: null,
};

/**
 * Grants a position the user creates starts with (ruling: the preset staff set, i.e. those of the
 * migration's `pos.staff`): no supervising, no reviewing, implement and docs tasks, at most 4 attempts.
 */
export const ORG_NEW_POSITION_GRANTS: OrgGrants = {
  ...ORG_UNRESTRICTED_GRANTS,
  canSupervise: false, canReview: false, roles: ['implement', 'docs'], writeScope: [], maxAttempts: 4,
};

/** A member's own limits (ruling Q7: only P10–P12 in the first batch). Absent = follow the position; present values can only make it stricter. */
export interface OrgMemberLimits {
  /** Non-empty when present; effective = intersection with the position's write scope. */
  writeScope?: string[];
  timeLimitSecs?: number;
  maxTasksPerRun?: number;
}

export interface OrgPosition {
  /** One of ORG_PRESET_POSITION_IDS, or matches ORG_POSITION_ID_PATTERN. */
  id: string;
  name: string;
  /** 1..9, 1 is the highest. Compared by rule G2 and used by seatHint. */
  rank: number;
  badge: OrgBadge;
  grants: OrgGrants;
  duties: OrgDuties;
  /** Salary multiplier (工资系数) in percent, 50..300, default 100; taken at payout time, for back pay that of the moment it is paid (ruling Q5). */
  payMultiplierPct: number;
  sortOrder: number;
  /**
   * Read only: inserted by the migration. A preset may still be renamed, given other grants or
   * deleted, as long as one position remains; deleting a position someone holds needs the user's
   * confirmation and leaves those members without a position (positionId null).
   */
  isPreset: boolean;
  /** Read only: the number of the shape on the badge (ORG_BADGE_SHAPE_NUMBERS), different for every position; kept while the position exists. */
  badgeShape: number;
  createdAt: number;
  updatedAt: number;
}

export interface OrgDepartment {
  /** Matches ORG_DEPARTMENT_ID_PATTERN. */
  id: string;
  name: string;
  sortOrder: number;
  createdAt: number;
  updatedAt: number;
}

/** What the small world reads about a member (ext-roles.md 5.5); members without a position look as today. */
export interface OrgMemberView {
  agentId: string;
  positionId: string | null;
  positionName: string | null;
  rank: number | null;
  /** null while the member has no position (no badge is drawn). */
  badge: OrgBadge | null;
  /** The position's OrgPosition.badgeShape; null while the member has no position. */
  badgeShape: number | null;
  departmentName: string | null;
  /** Another member's id, ORG_USER_NODE, or null (nobody set). */
  reportsTo: string | null;
}

/** One row of the assignment table. Members without a row are absent from OrgSnapshot.members and have no position. */
export interface OrgMember extends OrgMemberView {
  departmentId: string | null;
  /** 0..60, one line; reaches the member's own work prompt only. */
  personalDuty: string;
  limits: OrgMemberLimits;
  /** Whether the member is in the current member list; an uninstalled member keeps its row with known = false. */
  known: boolean;
  createdAt: number;
  updatedAt: number;
}

/** The two organization-wide rules (not per position). */
export interface OrgRules {
  /** G1: a supervisor dispatches only to members below it in the reporting tree. */
  subtreeDispatch: boolean;
  /** G2: the reviewer's rank must be higher (a smaller number) than every executor's of the run. */
  reviewerOutranks: boolean;
}

export const ORG_DIAGNOSTIC_CODES = [
  'NO_SUPERVISOR_ELIGIBLE',
  'CURRENT_SUPERVISOR_NOT_ELIGIBLE',
  'NO_REVIEWER_PATH',
  'NO_EXECUTOR_FOR_ROLE',
  'REVIEWER_RANK_UNSATISFIABLE',
  'SUBTREE_EMPTY',
  'REPORTS_CYCLE',
  'UNKNOWN_MEMBER',
  'UNKNOWN_MCP_TOOL',
  'POSITION_LOST',
  'MEMBER_ID_CLASH',
  'MEMBER_OLD_ROWS',
] as const;
export type OrgDiagnosticCode = (typeof ORG_DIAGNOSTIC_CODES)[number];
export type OrgDiagnosticSeverity = 'error' | 'warn';
/**
 * ext-roles.md 5.4. REPORTS_CYCLE is never found: a write, a check and an import refuse a cycle with 400 INVALID_ORG.
 * MEMBER_ID_CLASH: members there really are whose ids are the same but for case; neither may do anything while limits hold.
 * MEMBER_OLD_ROWS (GET /api/org alone): what is stored for a member was written otherwise than under its own id.
 */
export const ORG_DIAGNOSTIC_SEVERITY: Readonly<Record<OrgDiagnosticCode, OrgDiagnosticSeverity>> = {
  NO_SUPERVISOR_ELIGIBLE: 'error',
  CURRENT_SUPERVISOR_NOT_ELIGIBLE: 'error',
  NO_REVIEWER_PATH: 'error',
  NO_EXECUTOR_FOR_ROLE: 'warn',
  REVIEWER_RANK_UNSATISFIABLE: 'error',
  SUBTREE_EMPTY: 'warn',
  REPORTS_CYCLE: 'error',
  UNKNOWN_MEMBER: 'warn',
  UNKNOWN_MCP_TOOL: 'warn',
  POSITION_LOST: 'error',
  MEMBER_ID_CLASH: 'error',
  MEMBER_OLD_ROWS: 'warn',
};

export interface OrgDiagnostic {
  code: OrgDiagnosticCode;
  severity: OrgDiagnosticSeverity;
  /** Plain Chinese for the user. */
  message: string;
  /** Stable digest of an error-level finding (code + involved object ids in canonical order). Absent on warnings. */
  digest?: string;
  agentIds?: string[];
  /** CURRENT_SUPERVISOR_NOT_ELIGIBLE: the sessions whose supervisor lost eligibility. */
  sessionIds?: string[];
  /** NO_EXECUTOR_FOR_ROLE: the role nobody can take. */
  role?: OrgTaskRole;
}

/** One error-level finding the user saw and confirmed: both `code` and `digest` must match what the kernel computes on save. */
export interface OrgAcknowledge {
  code: OrgDiagnosticCode;
  digest: string;
}

/**
 * The whole organization (GET /api/org, PUT /api/org, the ORG_UPDATED event). `revision` covers
 * the organization data only; `diagnostics` are computed when read (they also depend on sessions'
 * supervisors and the routing policy), so the same revision can come with different diagnostics.
 */
export interface OrgSnapshot {
  /** Whether the kernel enforces positions (ruling Q4); false after the upgrade and after every import. */
  enforced: boolean;
  rules: OrgRules;
  /** Starts at 1; a write with an older revision is 409 REVISION_CONFLICT; a write that changes nothing keeps it. */
  revision: number;
  updatedAt: number;
  positions: OrgPosition[];
  departments: OrgDepartment[];
  members: OrgMember[];
  diagnostics: OrgDiagnostic[];
  /** Only after the limits went off in spite of damage, and until they are on again. */
  switchedOff?: OrgSwitchedOff;
}

/** The limits are off since `at` because the user switched them off while the stored organization was damaged. Shown, and nothing else goes by it. */
export interface OrgSwitchedOff {
  at: number;
  /** By `?repair=true`; else by the first way out, with something lost. */
  repaired: boolean;
  /** The rules that could not be read then and were stored as off; what they were is not known. */
  rulesLost: (keyof OrgRules)[];
}

/** `readable` of 409 ORG_UNREADABLE while `limits` is 'on': which parts can be read, each by itself. All of them, when the damage is in none of these. */
export interface OrgReadable { switch: boolean; rules: boolean; positions: boolean; departments: boolean; members: boolean }

/** A member id a write or a file had in another case, or with blanks around it, and the member's own it was stored under. */
export interface OrgRenamedMember { from: string; to: string }
/** The answer to `PUT /api/org` and to an import. Other pages get the OrgSnapshot of the event, without this. */
export interface OrgSavedSnapshot extends OrgSnapshot {
  /** Each once; absent when every id was the member's own. An id that belongs to nobody stays as it is (UNKNOWN_MEMBER). */
  renamedMembers?: OrgRenamedMember[];
}

/** "未生效 / 已生效" (ruling Q4 b, c): the UI shows this state on the organization page and member profiles. */
export type OrgEnforcementState = 'inactive' | 'active';
export function orgEnforcementState(enforced: boolean): OrgEnforcementState {
  return enforced ? 'active' : 'inactive';
}

export interface OrgPositionInput {
  id: string; name: string; rank: number; badge: OrgBadge; grants: OrgGrants; duties: OrgDuties; payMultiplierPct: number; sortOrder: number;
}
export interface OrgDepartmentInput { id: string; name: string; sortOrder: number }
export interface OrgMemberInput {
  agentId: string; positionId: string | null; departmentId: string | null; reportsTo: string | null; personalDuty: string; limits: OrgMemberLimits;
}

/** PUT /api/org: replaces the whole organization in one transaction. */
export interface PutOrgRequest {
  revision: number;
  enforced: boolean;
  rules: OrgRules;
  positions: OrgPositionInput[];
  departments: OrgDepartmentInput[];
  members: OrgMemberInput[];
  /**
   * Turning enforcement on with error-level diagnostics needs each of them here with both its code and
   * its digest; otherwise 409 ORG_NOT_READY. Legacy requests with code only (no digest) are treated as
   * unacknowledged (409). It must be the only change of its request (400 INVALID_ORG, path `enforced`),
   * so a template or an import never brings it along. While it is on, a write needs the code and digest
   * of each error-level diagnostic it adds (one about other members or sessions than before counts as
   * added), otherwise the same 409; its `diagnostics` are all there would be, also those there were
   * before. While nothing applies positions it is always 409 ORG_NOT_READY.
   */
  acknowledge?: OrgAcknowledge[];
  /**
   * The stored positions whose salary multiplier this request changes: exactly those, each with the multiplier stored now
   * and the one it gets. Otherwise 409 ORG_PAY_NOT_CONFIRMED with OrgPayDifference[] and nothing is stored. A client puts a
   * row here only after the user said yes to it. A stored position is the one of the same id; when that id is gone, the new
   * one of its name (compared as names are, after trimming and NFC): deleting and adding it again is no way around. Any
   * other new position may have any multiplier and is not listed.
   */
  payChanges?: OrgPayConfirmation[];
}

/** One row of PutOrgRequest.payChanges; percent. `positionId` is the id in the request. Named twice: 400 INVALID_ORG. */
export interface OrgPayConfirmation { positionId: string; from: number; to: number }
/** Body detail `payDifferences` of 409 ORG_PAY_NOT_CONFIRMED: every stored multiplier the refused request would have changed. */
export interface OrgPayDifference { positionId: string; name: string; stored: number; requested: number }

export const ORG_EXPORT_FORMAT = 'agentflagship-org-v1';
/** Export and import file (≤ ORG_LIMITS.exportBytes, unknown and repeated fields refused). Never carries enforced, revision or timestamps. */
export interface OrgExportDocument {
  format: typeof ORG_EXPORT_FORMAT;
  rules: OrgRules;
  positions: OrgPositionInput[];
  departments: OrgDepartmentInput[];
  /** Assignments by member id; included by default. A file without them keeps the current ones, less positions and departments that go. */
  members?: OrgMemberInput[];
}

/**
 * One fault of 400 INVALID_ORG, whose body lists them in `problems`; its `path` is the first one's and its `error` all their
 * messages in one text. An import finds every fault at once (more than 50: a last one says how many are left out), a PUT and
 * a file that cannot be read the first only. A message about names or numbers of rows says them itself.
 * `members`: the members a message is about, each with the name it has there, which is the tool's (AgentInfo.displayName, else
 * the id); a client that knows another name for one adds it.
 */
export interface OrgProblem { path: string; message: string; members?: { id: string; name: string }[] }
/**
 * POST /api/org/check: what importing `file` would change; nothing is written. `file` is the export file's
 * text, not a parsed value, so the kernel itself sees its size, nesting and repeated fields. A refused file is
 * 400 INVALID_ORG with `path`, the place in the file, and `problems` (OrgProblem[]).
 */
export interface OrgCheckRequest { file: string }
export type OrgImportValue = string | number | boolean | string[] | null;
export interface OrgImportField {
  /** Dotted field name, for example 'grants.canReview' or 'rules.reviewerOutranks'; the id itself is never one. */
  field: string;
  /** null for an added row. A member's 'positionId' and 'departmentId' say the name, not the id. */
  before: OrgImportValue;
  /** null for a removed row. */
  after: OrgImportValue;
  /**
   * Allows more than before: a permission, role, folder or larger limit is added, a rule is switched off, the rank
   * rises, or a member's position allows something its last one did not or ranks higher (salaries are told in
   * OrgCheckResponse.pay instead). While 'rules.reviewerOutranks' is on before and after, also a rank that falls (more members
   * outrank it) and a first position (it outranks more); while 'rules.subtreeDispatch' is, also a 'reportsTo' that
   * puts the member below someone it was not below. In an added position: it may lead, review or be dispatched
   * through MCP, or may write anywhere.
   */
  wider: boolean;
}
/** One row an import adds, changes or removes; an added or removed one lists all its fields, a changed one those that differ. */
export interface OrgImportChange {
  subject: 'rules' | 'position' | 'department' | 'member';
  change: 'added' | 'changed' | 'removed';
  /** The position's, department's or member's id; absent for the rules. */
  id?: string;
  /** The position's or department's name (the new one). */
  name?: string;
  fields: OrgImportField[];
}
export interface OrgCheckResponse {
  /** The revision `file` was compared with; sent back with the import. */
  revision: number;
  /**
   * Everything that would differ if every row of `pay` were accepted, without what `pay` tells itself (a position's
   * 'payMultiplierPct', a member's 'positionId'); `enforced` aside, which an import always switches off.
   */
  changes: OrgImportChange[];
  /** The salary multipliers that would change, each kept unless the import accepts its row. */
  pay: OrgPayChange[];
  /** The findings of the organization as the file has it. */
  diagnostics: OrgDiagnostic[];
  /** Ids of the file that are taken for a member's own; `changes` and `pay` have the own ones. As in OrgSavedSnapshot. */
  renamedMembers?: OrgRenamedMember[];
}
export interface OrgPayPlace { id: string; name: string }
/** Names one row of OrgCheckResponse.pay. */
export interface OrgPayRow { subject: 'position' | 'member'; id: string }
/**
 * One salary multiplier an import would change. Not accepted, the row keeps `before` and everything else comes from the
 * file: a position keeps its number (a new one gets the default); a member, whose multiplier is its position's, moves
 * only if that pays the same afterwards. Otherwise it stays where it is, on a position the file does not have too, or
 * without one if it is new.
 */
export interface OrgPayChange extends OrgPayRow {
  /** 'removed': the file has no row for this member. */
  change: 'added' | 'changed' | 'removed';
  /** A position's name (the new one). */
  name?: string;
  /** Percent; the default for a new row. */
  before: number;
  /** Percent, as in the file. A member's can equal `before`: then only the row of its new position decides whether it changes. */
  after: number;
  /** A position's name now; null for a new one. */
  nowName?: string | null;
  /** The members who hold a position now: whom the file leaves on it, and whom it gives another one or none. */
  stay?: string[];
  leave?: string[];
  /** A member's position now and in the file; null without one. */
  from?: OrgPayPlace | null;
  to?: OrgPayPlace | null;
  /** A member's: whether the new position allows more or ranks higher, as in OrgImportField.wider but for the salary. */
  wider?: boolean;
}
/**
 * POST /api/org/import, after the user has seen the check: replaces the organization at `revision` (409
 * REVISION_CONFLICT when it is another by now) and answers with the OrgSnapshot. `enforced` is false afterwards.
 * `acceptPay`: the rows of the check's `pay` the user accepted one by one; absent = none. One the kernel did not find
 * itself, or named twice, is 400 INVALID_ORG with path `acceptPay[i]`; `acceptPay` alone when a position or member that has to
 * stay does not fit beside those of the file; the message names the members to tick and the position.
 */
export interface OrgImportRequest { revision: number; file: string; acceptPay?: OrgPayRow[] }

/** Where an effective grant comes from: today's rules (no position, not enforced, or a rule of today is stricter), the position, or the member's own limit. */
export type OrgGrantSource = 'baseline' | 'position' | 'personal';
/** GET /api/org/effective/{agentId}: "what this member can do", for the member profile. */
export interface OrgEffective {
  agentId: string;
  enforced: boolean;
  positionId: string | null;
  grants: OrgGrants;
  sources: Record<OrgGrantKey, OrgGrantSource>;
}

export type OrgPresetKey = 'small' | 'standard' | 'strict';
export interface OrgPreset {
  key: OrgPresetKey;
  name: string;
  summary: string;
  /** A template never carries assignments: document.members is absent. */
  document: OrgExportDocument;
}
/** GET /api/org/presets. */
export interface OrgPresetCatalog { presets: OrgPreset[] }

/** Sent to every socket after a write that changed something; not replayed. Clients ignore event types they do not know. */
export type OrgServerEvent = { type: 'ORG_UPDATED'; org: OrgSnapshot };

/** The organization routes, OpenAPI-style templates. Not served yet: getEffective (openapi.yaml lists what is served). */
export const ORG_ROUTES = {
  getOrg: { method: 'GET', path: '/api/org' },
  putOrg: { method: 'PUT', path: '/api/org' },
  checkOrg: { method: 'POST', path: '/api/org/check' },
  getPresets: { method: 'GET', path: '/api/org/presets' },
  /** `?members=false` leaves the assignments out. */
  exportOrg: { method: 'GET', path: '/api/org/export' },
  importOrg: { method: 'POST', path: '/api/org/import' },
  /** 204. Only for an organization that cannot be read (409 ORG_UNREADABLE) or saved (POSITION_LOST): the limits go off, nothing else changes. `?repair=true`, after a yes of its own: also when the switch takes no writing (409 ORG_SWITCH_DAMAGED); its table is set aside and made anew. */
  switchOffOrg: { method: 'POST', path: '/api/org/switch-off' },
  getEffective: { method: 'GET', path: '/api/org/effective/{agentId}' },
} as const;
export type OrgRouteName = keyof typeof ORG_ROUTES;

/** Every `code` an organization route can answer with (besides the common 401, 403 and 500). */
export const ORG_ERROR_CODES = [
  'INVALID_ORG',               // 400, with `path` (the field)
  'REVISION_CONFLICT',         // 409
  'ORG_NOT_READY',             // 409, enforcing with unacknowledged error diagnostics
  'ORG_PAY_NOT_CONFIRMED',     // 409, with `payDifferences`: a stored salary multiplier would change without its row in `payChanges`
  'ORG_UNREADABLE',            // 409, the stored data is damaged; the organization's own routes add `limits`: 'on' (nobody is let through; with `readable`) or 'off', and `switchedOff` as in OrgSnapshot
  'ORG_NEEDS_UNREADABLE',      // 409 of getOrg and putOrg: the organization can be read, and something else its page is made of cannot (the members, their connections, the sessions); `error` says what and why, and `limits`, `readable` and `switchedOff` are there as with ORG_UNREADABLE
  'ORG_NOT_READ',              // 409, the stored data was not reached this time (locked, or its file does not open): try again; ORG_UNREADABLE once the disk failed several times in a row
  'ORG_NOT_SWITCHED_OFF',      // 409 of switchOffOrg and putOrg: the database takes no writing at all, so the limits are as they were
  'ORG_SWITCH_DAMAGED',        // 409 of the same: only the table of the switch takes none; switchOffOrg with `?repair=true` helps
  'ORG_SWITCH_NOT_REACHED',    // 409 of the same: the limits still hold because of something else than the switch (what the page needs beside the organization does not read, a save failed elsewhere); `error` says what, and switchOffOrg with `?repair=true` asks for the switch alone
  'ORG_SWITCH_NOT_MENDED',     // 409 of `?repair=true`: that did not work, and nothing was changed; `error` says what is in the way
  'ORG_POSITION_LOST',         // 409, a plan is approved whose run needs a member whose position is not there any more; the card still waits
  'MEMBER_NOT_FOUND',          // 404, GET effective for an unknown id
  'SUPERVISOR_NOT_PERMITTED',  // 409, a member without P1 would lead a session: create it, take it over, plan again; or a plan is approved that he leads (the card still waits)
  'REVIEW_NOT_PERMITTED',      // 409, a plan is approved whose run its supervisor could not review (P2); nobody was started and the card still waits
  'REVIEW_RANK',               // 409, the same because he does not rank above everybody who would work on it (G2)
  'ORG_NO_WORKERS',            // 409, plan/revise when no member may be given a task of the plan; plan approval when nobody may do one of its tasks
  'ORG_ASSIGNMENT_REFUSED',    // 409, with `refusals`: plan approval assigns a task against a position
] as const;
export type OrgErrorCode = (typeof ORG_ERROR_CODES)[number];

/** Which rule refused (ruling Q9: tell the user which limit stopped it and where to change it). */
export type OrgRefusalRule = OrgGrantCode | 'G1' | 'G2';
/** One of `refusals` in the body of 409 ORG_ASSIGNMENT_REFUSED, and of `PlanLimits.refused`: one per refused task. */
export interface OrgAssignmentRefusal {
  taskId: string;
  agentId: string;
  rule: OrgRefusalRule;
  positionId: string | null;
  message: string;
}

/** New run block reasons (evidence `blockReason`), next to the existing ones. */
export const ORG_BLOCK_REASONS = ['REVIEW_NOT_PERMITTED', 'REVIEW_RANK'] as const;
export type OrgBlockReason = (typeof ORG_BLOCK_REASONS)[number];

/** Seat hint for the 3D office: rank 1–2 'exec', 3–4 'lead', anything else (5–9, no position, out of range) 'staff'. */
export type OrgSeatHint = 'exec' | 'lead' | 'staff';
export function seatHint(rank: number | null | undefined): OrgSeatHint {
  if (typeof rank !== 'number' || !Number.isInteger(rank)) return 'staff';
  if (rank === 1 || rank === 2) return 'exec';
  if (rank === 3 || rank === 4) return 'lead';
  return 'staff';
}
