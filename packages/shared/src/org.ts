// Organization (positions, departments, who holds which position, reporting lines and the
// permissions a position grants): design ext-roles.md, rulings ext-rulings.md part one.
// Types, limits and a few pure helpers only. No imports, so node can load
// `@agent-office/shared/org` directly (as world.ts). String lengths count Unicode code points
// of the trimmed value; text follows the member-profile rules (one line, no control or
// zero-width characters). The kernel serves GET and PUT /api/org and GET
// /api/org/presets (docs/kernel-contract/openapi.yaml); nothing applies positions to dispatch or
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

/** Limits the kernel enforces on PUT /api/org (and on import, once there is one); the UI uses them for counters. */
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
  positions: { min: 1, max: 32 },             // ruling: presets may be deleted, but one position must remain
  departments: { max: 32 },
  members: { max: 500 },                      // rows of the assignment table; far more than anybody has, and keeps a write quick
  exportBytes: 32768,                         // ext-roles.md 5.6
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
 * What a position allows (P1–P13, all enforced by the kernel once the organization is enforced).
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
}
export type OrgGrantKey = keyof OrgGrants;
export type OrgGrantCode = 'P1' | 'P2' | 'P3' | 'P4' | 'P5' | 'P6' | 'P7' | 'P8' | 'P9' | 'P10' | 'P11' | 'P12' | 'P13';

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
];

/** Grants that restrict nothing: what a member without a position, or any member while the organization is not enforced, gets. */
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
  /** Salary multiplier (工资系数) in percent, 50..300, default 100; taken at payout time (ruling Q5). */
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
] as const;
export type OrgDiagnosticCode = (typeof ORG_DIAGNOSTIC_CODES)[number];
export type OrgDiagnosticSeverity = 'error' | 'warn';
/** ext-roles.md 5.4. REPORTS_CYCLE only appears in POST /api/org/check; PUT refuses a cycle with 400 INVALID_ORG. */
export const ORG_DIAGNOSTIC_SEVERITY: Readonly<Record<OrgDiagnosticCode, OrgDiagnosticSeverity>> = {
  NO_SUPERVISOR_ELIGIBLE: 'error',
  CURRENT_SUPERVISOR_NOT_ELIGIBLE: 'error',
  NO_REVIEWER_PATH: 'error',
  NO_EXECUTOR_FOR_ROLE: 'warn',
  REVIEWER_RANK_UNSATISFIABLE: 'error',
  SUBTREE_EMPTY: 'warn',
  REPORTS_CYCLE: 'error',
  UNKNOWN_MEMBER: 'warn',
};

export interface OrgDiagnostic {
  code: OrgDiagnosticCode;
  severity: OrgDiagnosticSeverity;
  /** Plain Chinese for the user. */
  message: string;
  agentIds?: string[];
  /** CURRENT_SUPERVISOR_NOT_ELIGIBLE: the sessions whose supervisor lost eligibility. */
  sessionIds?: string[];
  /** NO_EXECUTOR_FOR_ROLE: the role nobody can take. */
  role?: OrgTaskRole;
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
   * Turning enforcement on with error-level diagnostics needs each of their codes here; otherwise 409
   * ORG_NOT_READY. It must be the only change of its request (400 INVALID_ORG, path `enforced`), so a
   * template or an import never brings it along. While nothing applies positions it is always 409 ORG_NOT_READY.
   */
  acknowledge?: OrgDiagnosticCode[];
}

export const ORG_EXPORT_FORMAT = 'agentflagship-org-v1';
/** Export and import file (≤ ORG_LIMITS.exportBytes, unknown fields refused). Never carries enforced, revision or timestamps. */
export interface OrgExportDocument {
  format: typeof ORG_EXPORT_FORMAT;
  rules: OrgRules;
  positions: OrgPositionInput[];
  departments: OrgDepartmentInput[];
  /** Assignments by member id; included by default, may be left out. */
  members?: OrgMemberInput[];
}

/** POST /api/org/check: a dry run used before an import; nothing is written. */
export interface OrgCheckRequest { document: OrgExportDocument }
export type OrgWideningKind =
  | 'grant-enabled'        // a boolean grant goes from false to true
  | 'roles-added'          // P4 gains roles
  | 'write-scope-widened'  // P10 gains a prefix or becomes [] (no limit)
  | 'limit-raised'         // P11–P13 larger, or becomes null
  | 'rule-disabled'        // G1 or G2 switched off
  | 'duties-changed'       // any duty text differs (shown in full, never rendered)
  | 'pay-changed'          // payMultiplierPct differs
  | 'position-added'
  | 'assignment-changed';
export type OrgWideningValue = string | number | boolean | string[] | null;
/** One way the checked document is wider than the current organization; the import preview highlights each. */
export interface OrgWidening {
  kind: OrgWideningKind;
  positionId?: string;
  agentId?: string;
  /** Dotted field name, for example 'grants.canReview' or 'rules.reviewerOutranks'. */
  field: string;
  before: OrgWideningValue;
  after: OrgWideningValue;
}
export interface OrgCheckResponse { diagnostics: OrgDiagnostic[]; widenings: OrgWidening[] }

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

/** The organization routes, OpenAPI-style templates. Served so far: getOrg, putOrg and getPresets (openapi.yaml lists what is served). */
export const ORG_ROUTES = {
  getOrg: { method: 'GET', path: '/api/org' },
  putOrg: { method: 'PUT', path: '/api/org' },
  checkOrg: { method: 'POST', path: '/api/org/check' },
  getPresets: { method: 'GET', path: '/api/org/presets' },
  exportOrg: { method: 'GET', path: '/api/org/export' },
  getEffective: { method: 'GET', path: '/api/org/effective/{agentId}' },
} as const;
export type OrgRouteName = keyof typeof ORG_ROUTES;

/** Every `code` an organization route can answer with (besides the common 401, 403 and 500). */
export const ORG_ERROR_CODES = [
  'INVALID_ORG',               // 400, with `path` (the field)
  'REVISION_CONFLICT',         // 409
  'ORG_NOT_READY',             // 409, enforcing with unacknowledged error diagnostics
  'MEMBER_NOT_FOUND',          // 404, GET effective for an unknown id
  'SUPERVISOR_NOT_PERMITTED',  // 409, a member without P1 would lead a session: create it, take it over, plan again
  'ORG_NO_WORKERS',            // 409, plan/revise when no member may be given a task of the plan
  'ORG_ASSIGNMENT_REFUSED',    // 409, plan approval assigns a task against a position
] as const;
export type OrgErrorCode = (typeof ORG_ERROR_CODES)[number];

/** Which rule refused (ruling Q9: tell the user which limit stopped it and where to change it). */
export type OrgRefusalRule = OrgGrantCode | 'G1' | 'G2';
/** Body detail of 409 ORG_ASSIGNMENT_REFUSED, one per refused task. */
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
