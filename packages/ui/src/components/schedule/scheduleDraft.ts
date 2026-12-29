// The form of a scheduled task: what is written in it, what is wrong with that as far as it can be seen here, and what
// is sent. The local service checks everything again and has the last word.
import type { ScheduleCreateRequest, ScheduleKind, ScheduleSpec, ScheduleUpdateRequest, ScheduleView, ScheduleWeekday } from '@agent-office/shared';
import { SCHEDULE_LIMITS, canonicalScheduleSpec, scheduleSpecError, type ScheduleEveryHoursStep } from '@agent-office/shared/schedule';

export interface ScheduleDraft {
  name: string;
  content: string;
  kind: ScheduleKind;
  time: string;
  days: ScheduleWeekday[];
  n: ScheduleEveryHoursStep;
  /** As typed. */
  minute: string;
  makeUp: boolean;
  /** As typed. */
  grace: string;
  /** The supervisor whose cost was agreed to: with another one the tick is gone. */
  ackFor: string | null;
}

/** The parts of the form, by the names the service gives them (`path`). */
export type DraftField = 'name' | 'content' | 'spec' | 'graceMinutes' | 'costAck';

export const newDraft = (): ScheduleDraft => ({
  name: '', content: '', kind: 'daily', time: '09:00', days: [1], n: 4, minute: '0', makeUp: false, grace: '60', ackFor: null,
});

export function draftOf(s: ScheduleView): ScheduleDraft {
  const { spec } = s;
  return {
    ...newDraft(), name: s.name, content: s.content, kind: spec.kind,
    ...('time' in spec ? { time: spec.time } : {}),
    ...(spec.kind === 'weekly' ? { days: [...spec.days] } : {}),
    ...(spec.kind === 'every_hours' ? { n: spec.n, minute: String(spec.minute) } : {}),
    makeUp: s.missedPolicy === 'latest_within_grace',
    grace: s.missedPolicy === 'latest_within_grace' ? String(s.graceMinutes) : '60',
  };
}

const whole = (text: string) => (/^\d+$/.test(text.trim()) ? Number(text) : NaN);

export function specOf(d: ScheduleDraft): ScheduleSpec {
  if (d.kind === 'weekly') return { kind: 'weekly', days: [...d.days].sort((a, b) => a - b), time: d.time };
  if (d.kind === 'every_hours') return { kind: 'every_hours', n: d.n, minute: whole(d.minute) };
  return { kind: d.kind, time: d.time };
}

const length = (text: string) => [...text.trim()].length;

/** Whether saving asks for the user's yes to the cost: a new task, another sentence or time, or a yes that no longer holds. */
export function needsAck(d: ScheduleDraft, was: ScheduleView | null): boolean {
  return !was || was.costAckAt === null || d.content !== was.content || scheduleSpecError(specOf(d)) !== null
    || canonicalScheduleSpec(specOf(d)) !== canonicalScheduleSpec(was.spec);
}

export function draftProblems(d: ScheduleDraft, was: ScheduleView | null, supervisor: string): Partial<Record<DraftField, string>> {
  const out: Partial<Record<DraftField, string>> = {};
  const words = (field: 'name' | 'content', max: number) => {
    if (!length(d[field])) out[field] = '不能为空';
    else if (length(d[field]) > max) out[field] = `最多 ${max} 个字，现在 ${length(d[field])} 个`;
  };
  words('name', SCHEDULE_LIMITS.nameMaxChars);
  words('content', SCHEDULE_LIMITS.contentMaxChars);
  const spec = scheduleSpecError(specOf(d));
  if (spec) out.spec = spec === 'bad_days' ? '至少选一天' : spec === 'bad_minute' ? '分钟要在 0 到 59 之间' : '请选一个时间';
  if (d.makeUp && !(whole(d.grace) >= 1 && whole(d.grace) <= SCHEDULE_LIMITS.graceMaxMinutes)) out.graceMinutes = `要在 1 到 ${SCHEDULE_LIMITS.graceMaxMinutes} 分钟之间`;
  if (needsAck(d, was) && d.ackFor !== supervisor) out.costAck = '请先勾选：到点后会调用模型，可能产生费用';
  return out;
}

const missed = (d: ScheduleDraft) => (d.makeUp
  ? { missedPolicy: 'latest_within_grace' as const, graceMinutes: whole(d.grace) }
  : { missedPolicy: 'skip' as const, graceMinutes: 0 });

/** Only what `draftProblems` finds nothing wrong with; the tick is the user's own. */
export function createBody(d: ScheduleDraft, supervisor: string): ScheduleCreateRequest {
  return { name: d.name.trim(), content: d.content, spec: specOf(d), ...missed(d), costAck: d.ackFor === supervisor };
}

/** Only what is different from the task as it was; whether it is enabled is not decided here. */
export function updateBody(d: ScheduleDraft, was: ScheduleView, supervisor: string): ScheduleUpdateRequest {
  const now = createBody(d, supervisor);
  return {
    ...(now.name !== was.name ? { name: now.name } : {}),
    ...(now.content !== was.content ? { content: now.content } : {}),
    ...(canonicalScheduleSpec(now.spec) !== canonicalScheduleSpec(was.spec) ? { spec: now.spec } : {}),
    ...(now.missedPolicy !== was.missedPolicy ? { missedPolicy: now.missedPolicy } : {}),
    ...(now.graceMinutes !== was.graceMinutes ? { graceMinutes: now.graceMinutes } : {}),
    ...(needsAck(d, was) && now.costAck ? { costAck: true } : {}),
  };
}
