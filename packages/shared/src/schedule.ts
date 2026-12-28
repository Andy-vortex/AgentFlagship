// Scheduled tasks: a sentence the user wrote, a schedule and a target session; when it falls due
// the sentence is posted to the session as the user's own message. Until the user in person says yes
// the kernel then calls only what it holds to reading (SCHEDULE_READ_ONLY_CLIS); after that everything
// works as if the user had typed it. Design
// ext-o4-scheduled-tasks.md, rulings ext-rulings.md "12-21 O4". Types, limits and a few pure
// helpers only. No imports, so node can load `@agent-office/shared/schedule` directly (as world.ts).
// Times are Unix epoch milliseconds; schedules are read on the host's wall clock. String lengths
// count Unicode code points. The Rust kernel serves SCHEDULE_ROUTES (crates/kernel/src/schedule);
// the UI shows them in packages/ui/src/components/schedule.

/** The four schedule kinds (design 2.4). */
export const SCHEDULE_KINDS = ['daily', 'weekdays', 'weekly', 'every_hours'] as const;
export type ScheduleKind = (typeof SCHEDULE_KINDS)[number];

/** `every_hours` steps: the divisors of 24 from 1 to 12, so the same wall times repeat every day. */
export const SCHEDULE_EVERY_HOURS_STEPS = [1, 2, 3, 4, 6, 8, 12] as const;
export type ScheduleEveryHoursStep = (typeof SCHEDULE_EVERY_HOURS_STEPS)[number];

/** ISO weekday: 1 = Monday … 7 = Sunday. */
export type ScheduleWeekday = 1 | 2 | 3 | 4 | 5 | 6 | 7;

/**
 * A schedule, as stored (`schedules.spec_json`) and sent. `time` is `HH:MM` (00–23, 00–59) on the
 * host's wall clock. `weekly.days` is strictly ascending with at least one day. `every_hours`
 * fires at the wall hours divisible by `n` (0, n, 2n … < 24), at `minute`.
 * Daylight saving: a skipped time fires the gap's length later; a repeated time fires once, on
 * its first pass (also for `every_hours`).
 */
export type ScheduleSpec =
  | { kind: 'daily'; time: string }
  | { kind: 'weekdays'; time: string }
  | { kind: 'weekly'; days: ScheduleWeekday[]; time: string }
  | { kind: 'every_hours'; n: ScheduleEveryHoursStep; minute: number };

/** Why a spec was refused; the same codes and the same order of checks as the kernel (schedule/spec.rs). */
export const SCHEDULE_SPEC_ERRORS = [
  'not_object',
  'unknown_kind',
  'unknown_field',
  'missing_field',
  'bad_time',
  'bad_days',
  'bad_every_hours',
  'bad_minute',
] as const;
export type ScheduleSpecError = (typeof SCHEDULE_SPEC_ERRORS)[number];

const SCHEDULE_SPEC_FIELDS: Record<ScheduleKind, readonly string[]> = {
  daily: ['time'],
  weekdays: ['time'],
  weekly: ['days', 'time'],
  every_hours: ['n', 'minute'],
};

const SCHEDULE_TIME_PATTERN = /^([01][0-9]|2[0-3]):[0-5][0-9]$/;

function isWholeNumber(value: unknown): value is number {
  return typeof value === 'number' && Number.isInteger(value);
}

/**
 * Checks a value received as JSON. Order of checks: object, kind, unknown keys, missing keys, then
 * each field in the order of the canonical form (`days` before `time`, `n` before `minute`).
 * Returns null when the value is a valid spec.
 */
export function scheduleSpecError(value: unknown): ScheduleSpecError | null {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return 'not_object';
  const record = value as Record<string, unknown>;
  const kind = record.kind;
  if (typeof kind !== 'string' || !Object.hasOwn(SCHEDULE_SPEC_FIELDS, kind)) return 'unknown_kind';
  const fields = SCHEDULE_SPEC_FIELDS[kind as ScheduleKind];
  const keys = Object.keys(record);
  if (keys.some((key) => key !== 'kind' && !fields.includes(key))) return 'unknown_field';
  if (fields.some((field) => !Object.hasOwn(record, field))) return 'missing_field';
  if (kind === 'weekly') {
    const days = record.days;
    if (!Array.isArray(days) || days.length === 0) return 'bad_days';
    let previous = 0;
    for (const day of days) {
      if (!isWholeNumber(day) || day < 1 || day > 7 || day <= previous) return 'bad_days';
      previous = day;
    }
  }
  if (kind === 'every_hours') {
    const n = record.n;
    if (!isWholeNumber(n) || !(SCHEDULE_EVERY_HOURS_STEPS as readonly number[]).includes(n)) return 'bad_every_hours';
    const minute = record.minute;
    if (!isWholeNumber(minute) || minute < 0 || minute > 59) return 'bad_minute';
    return null;
  }
  const time = record.time;
  if (typeof time !== 'string' || !SCHEDULE_TIME_PATTERN.test(time)) return 'bad_time';
  return null;
}

/** The stored text of a valid spec: keys in the canonical order, no spaces (the kernel writes the same). */
export function canonicalScheduleSpec(spec: ScheduleSpec): string {
  switch (spec.kind) {
    case 'daily':
    case 'weekdays':
      return JSON.stringify({ kind: spec.kind, time: spec.time });
    case 'weekly':
      return JSON.stringify({ kind: spec.kind, days: spec.days, time: spec.time });
    case 'every_hours':
      return JSON.stringify({ kind: spec.kind, n: spec.n, minute: spec.minute });
  }
}

/** What to do with slots missed while the app was closed or the machine asleep (ruling 3: default skip). */
export const SCHEDULE_MISSED_POLICIES = ['skip', 'latest_within_grace'] as const;
export type ScheduleMissedPolicy = (typeof SCHEDULE_MISSED_POLICIES)[number];

export const SCHEDULE_RUN_TRIGGERS = ['scheduled', 'manual'] as const;
export type ScheduleRunTrigger = (typeof SCHEDULE_RUN_TRIGGERS)[number];

/** A run row's outcome (design 2.3). `posted`: the sentence is in the session. */
export const SCHEDULE_RUN_STATUSES = ['posted', 'skipped_missed', 'skipped_busy', 'skipped_gate', 'failed'] as const;
export type ScheduleRunStatus = (typeof SCHEDULE_RUN_STATUSES)[number];

/**
 * Machine-readable reason of a skipped or failed run (design 3.3 G1–G7, 3.4, 3.5, 3.7, ruling 2).
 * The run row also carries a plain-language `reason` for the user.
 */
export const SCHEDULE_REASON_CODES = [
  'approval_off',         // G1: the session no longer asks for plan approval
  'approval_phrase',      // G2: the sentence would approve a pending plan
  'direct_mention',       // G3: the sentence names a member with @ (direct dispatch)
  'revision_prefix',      // G4: the sentence starts as a plan revision
  'skill_not_granted',    // G5: a named skill is not granted for the project
  'compact_command',      // the sentence is the command that compacts the session's memory
  'busy_planning',        // G6: the session is planning
  'busy_executing',       // G6: the session is executing
  'busy_pending_plan',    // G6: a plan card waits for the user's confirmation
  'busy_active_thread',   // G6: a member thread is still running
  'missed',               // slots passed while the app was closed or the machine asleep
  'cost_unconfirmed',     // ruling 2: the agreement to the cost no longer holds, the user must confirm again
  'post_failed',          // the sentence could not be posted
  'stopped_before_start', // the app stopped after posting, before planning started
  'turn_failed',          // posted, but its planning (or the direct answer) broke off with an error
] as const;
export type ScheduleReasonCode = (typeof SCHEDULE_REASON_CODES)[number];

/** Limits (design Q5, ruling 3). */
export const SCHEDULE_LIMITS = {
  nameMaxChars: 40,
  contentMaxChars: 2000,
  perSession: 5,
  enabledTotal: 20,
  runsKept: 100,
  graceMaxMinutes: 720,
} as const;

/** Later than this after its slot and its spread, a run is no longer on time: missed, or made up for (schedule/due.rs). */
export const SCHEDULE_LATE_TOLERANCE_MS = 150_000;

/**
 * The command line tools the kernel can hold to reading while the user is away (orchestrator/unattended.rs).
 * With any other as the supervisor a due sentence that it would answer itself waits on a card
 * (`PlanPayload.heldTurn`) until the user starts it. An API model has no tools and needs none of this.
 */
export const SCHEDULE_READ_ONLY_CLIS: readonly string[] = ['claude'];

/** The spread: a run whose next slot is at least `minGapMs` away starts up to `maxMs` late, fixed by its id. */
export const SCHEDULE_SPREAD = { maxMs: 180_000, minGapMs: 900_000 } as const;

/** Schedule ids: `sch_` and 16 lower-case hexadecimal digits. */
export const SCHEDULE_ID_PATTERN = /^sch_[0-9a-f]{16}$/;

/** A scheduled task as the routes return it. Only the user creates them (`createdBy` is always 'user'). */
export interface ScheduleView {
  id: string;
  sessionId: string;
  name: string;
  /** The sentence posted, exactly as the user wrote it. */
  content: string;
  spec: ScheduleSpec;
  enabled: boolean;
  missedPolicy: ScheduleMissedPolicy;
  /** 0–720; only used with 'latest_within_grace'. */
  graceMinutes: number;
  /** The next slot (without the spread); null while disabled. */
  nextRunAt: number | null;
  /** How long after a slot this task starts (0–179,999 ms), fixed by its id. */
  spreadMs: number;
  lastRunAt: number | null;
  /**
   * When the user agreed that a run calls models and may cost money (ruling 2); null: not agreed, or agreed to
   * words that no longer hold (another supervisor, sentence or schedule, or an earlier text of the question).
   * Runs are skipped then.
   */
  costAckAt: number | null;
  createdBy: 'user';
  createdAt: number;
  updatedAt: number;
}

/** One run row (newest first in GET …/runs). Repeated skips for the same reason fold into one row. */
export interface ScheduleRunView {
  id: string;
  scheduleId: string;
  runNumber: number;
  trigger: ScheduleRunTrigger;
  scheduledFor: number;
  status: ScheduleRunStatus;
  /**
   * Null for a posted run, except 'stopped_before_start' (posted, but the app stopped before
   * planning started; written when the app starts again) and 'turn_failed' (posted, but its planning
   * broke off: `reason` ends with the error the session was told; written when that happens, or at
   * the next start when the app stopped meanwhile). Never null for the other statuses.
   */
  reasonCode: ScheduleReasonCode | null;
  /** Plain-language reason for the user; null exactly when reasonCode is null. */
  reason: string | null;
  /** The posted message, when status is 'posted'. */
  messageId: string | null;
  /** How many skips this row stands for (1 unless folded). */
  occurrences: number;
  lastOccurrenceAt: number | null;
  /** When planning or the direct answer started after posting; null if it never did. */
  startedAt: number | null;
  createdAt: number;
}

/** POST /api/sessions/{id}/schedules. `costAck` must be true (ruling 2). */
export interface ScheduleCreateRequest {
  name: string;
  content: string;
  spec: ScheduleSpec;
  enabled?: boolean;
  missedPolicy?: ScheduleMissedPolicy;
  graceMinutes?: number;
  costAck: boolean;
}

/** PATCH /api/schedules/{id}. Changing `content` or `spec` clears the cost confirmation unless `costAck` is true again. */
export interface ScheduleUpdateRequest {
  name?: string;
  content?: string;
  spec?: ScheduleSpec;
  enabled?: boolean;
  missedPolicy?: ScheduleMissedPolicy;
  graceMinutes?: number;
  costAck?: boolean;
}

/** GET and PATCH /api/schedules/{id}, and 201 of POST /api/sessions/{id}/schedules. */
export interface ScheduleResponse { schedule: ScheduleView }
/** POST /api/schedules/{id}/run: always a run row, also when the sentence was not posted. */
export interface ScheduleRunResponse { run: ScheduleRunView }
export interface ScheduleListResponse { schedules: ScheduleView[] }
export interface ScheduleRunsPage { runs: ScheduleRunView[]; nextCursor: string | null }

/** Sent to every socket; not replayed. `schedule: null` means it was deleted. Clients ignore event types they do not know. */
export type ScheduleServerEvent =
  | { type: 'SCHEDULE_UPDATED'; sessionId: string; scheduleId: string; schedule: ScheduleView | null }
  | { type: 'SCHEDULE_RUN_ADDED'; sessionId: string; run: ScheduleRunView };

/** The schedule routes, OpenAPI-style templates. No MCP tool exists for them. */
export const SCHEDULE_ROUTES = {
  listSchedules: { method: 'GET', path: '/api/sessions/{id}/schedules' },
  createSchedule: { method: 'POST', path: '/api/sessions/{id}/schedules' },
  getSchedule: { method: 'GET', path: '/api/schedules/{id}' },
  updateSchedule: { method: 'PATCH', path: '/api/schedules/{id}' },
  deleteSchedule: { method: 'DELETE', path: '/api/schedules/{id}' },
  runSchedule: { method: 'POST', path: '/api/schedules/{id}/run' },
  listScheduleRuns: { method: 'GET', path: '/api/schedules/{id}/runs' },
} as const;
export type ScheduleRouteName = keyof typeof SCHEDULE_ROUTES;

/**
 * Why `dispatch_worker` (MCP) refuses while the session is in a turn a scheduled task began and the
 * user has not approved that turn's plan, whatever the session's plan approval setting says. The
 * turn lasts until the user's next message in person. The answer's text carries the code.
 */
export const SCHEDULED_TURN_NEEDS_APPROVAL = 'SCHEDULED_TURN_NEEDS_APPROVAL';

/** Every `code` a schedule route can answer with (besides the common 401, 403, SESSION_NOT_FOUND and 500). */
export const SCHEDULE_ERROR_CODES = [
  'INVALID_SCHEDULE',              // 400, with `path` (the field) and, for `spec`, `specError` (a ScheduleSpecError)
  'SCHEDULE_NOT_FOUND',            // 404
  'SCHEDULE_CONTENT_REFUSED',      // 409, G2–G5 or the compact command, at creation or change, with `reasonCode`
  'SCHEDULE_LIMIT',                // 409, a limit of SCHEDULE_LIMITS
  'SCHEDULE_SESSION_APPROVAL_OFF', // 409, G1
] as const;
export type ScheduleErrorCode = (typeof SCHEDULE_ERROR_CODES)[number];
