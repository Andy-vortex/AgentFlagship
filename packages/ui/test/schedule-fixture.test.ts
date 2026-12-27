import assert from 'node:assert/strict';
import test from 'node:test';
import type { ScheduleRunView, ScheduleView } from '@agent-office/shared';
import {
  SCHEDULE_ID_PATTERN,
  SCHEDULE_LIMITS,
  SCHEDULE_REASON_CODES,
  SCHEDULE_RUN_STATUSES,
  SCHEDULE_SPREAD,
  scheduleSpecError,
} from '@agent-office/shared/schedule';
import {
  FIXTURE_SCHEDULE_NOW,
  FIXTURE_SCHEDULE_RUNS,
  FIXTURE_SCHEDULE_SESSION,
  FIXTURE_SCHEDULES,
  createFixtureSchedule,
  fixtureScheduleRoom,
} from '../src/schedule/fixture.ts';

function codePoints(s: string): number {
  return [...s].length;
}

function checkSchedule(s: ScheduleView): void {
  assert.ok(SCHEDULE_ID_PATTERN.test(s.id), s.id);
  assert.equal(scheduleSpecError(s.spec), null, s.id);
  assert.ok(codePoints(s.name.trim()) >= 1 && codePoints(s.name) <= SCHEDULE_LIMITS.nameMaxChars, s.id);
  assert.ok(codePoints(s.content.trim()) >= 1 && codePoints(s.content) <= SCHEDULE_LIMITS.contentMaxChars, s.id);
  assert.ok(!s.content.includes('@'), `${s.id}: no direct mention (G3)`);
  assert.ok(!s.content.trimStart().startsWith('修改意见'), `${s.id}: not a revision (G4)`);
  assert.ok(s.graceMinutes >= 0 && s.graceMinutes <= SCHEDULE_LIMITS.graceMaxMinutes, s.id);
  assert.ok(Number.isInteger(s.spreadMs) && s.spreadMs >= 0 && s.spreadMs < SCHEDULE_SPREAD.maxMs, s.id);
  assert.equal(s.createdBy, 'user');
  assert.ok(s.updatedAt >= s.createdAt, s.id);
  assert.equal(s.nextRunAt === null, !s.enabled, `${s.id}: nextRunAt is null exactly when disabled`);
  if (s.nextRunAt !== null) assert.ok(s.nextRunAt > FIXTURE_SCHEDULE_NOW, s.id);
}

function checkRun(run: ScheduleRunView, scheduleId: string): void {
  assert.equal(run.scheduleId, scheduleId);
  assert.ok((SCHEDULE_RUN_STATUSES as readonly string[]).includes(run.status), run.id);
  assert.equal(run.reason === null, run.reasonCode === null, `${run.id}: reason and reasonCode go together`);
  if (run.reasonCode !== null) assert.ok((SCHEDULE_REASON_CODES as readonly string[]).includes(run.reasonCode), run.id);
  if (run.status === 'posted') {
    assert.equal(typeof run.messageId, 'string', run.id);
    assert.ok(run.reasonCode === null || run.reasonCode === 'stopped_before_start' || run.reasonCode === 'turn_failed', run.id);
    assert.equal(run.reasonCode === 'stopped_before_start', run.startedAt === null, run.id);
  } else {
    assert.equal(run.messageId, null, run.id);
    assert.notEqual(run.reasonCode, null, run.id);
    assert.equal(run.startedAt, null, run.id);
  }
  assert.ok(run.occurrences >= 1, run.id);
  assert.equal(run.occurrences > 1, run.lastOccurrenceAt !== null, `${run.id}: folded rows carry their last occurrence`);
  assert.ok(run.createdAt >= run.scheduledFor, run.id);
  assert.ok(run.scheduledFor < FIXTURE_SCHEDULE_NOW, run.id);
}

test('F1: every fixture task is valid and the four kinds each appear once', () => {
  assert.equal(FIXTURE_SCHEDULES.length, 4);
  for (const s of FIXTURE_SCHEDULES) checkSchedule(s);
  assert.deepEqual(FIXTURE_SCHEDULES.map((s) => s.spec.kind), ['daily', 'weekdays', 'weekly', 'every_hours']);
  assert.equal(new Set(FIXTURE_SCHEDULES.map((s) => s.id)).size, 4);
  assert.ok(FIXTURE_SCHEDULES.every((s) => s.sessionId === FIXTURE_SCHEDULE_SESSION));
  assert.ok(FIXTURE_SCHEDULES.some((s) => s.costAckAt === null), 'one task awaits the cost confirmation');
  assert.ok(FIXTURE_SCHEDULES.some((s) => s.missedPolicy === 'latest_within_grace' && s.graceMinutes > 0));
  assert.ok(FIXTURE_SCHEDULES.some((s) => !s.enabled));
  assert.equal(fixtureScheduleRoom(), SCHEDULE_LIMITS.perSession - 4);
});

test('F2: run histories are consistent, newest first, and cover every status', () => {
  const statuses = new Set<string>();
  for (const [scheduleId, runs] of Object.entries(FIXTURE_SCHEDULE_RUNS)) {
    assert.ok(FIXTURE_SCHEDULES.some((s) => s.id === scheduleId), scheduleId);
    for (const run of runs) {
      checkRun(run, scheduleId);
      statuses.add(run.status);
    }
    for (let i = 1; i < runs.length; i += 1) {
      assert.ok(runs[i - 1].runNumber > runs[i].runNumber, `${scheduleId}: run numbers descend`);
      assert.ok(runs[i - 1].scheduledFor > runs[i].scheduledFor, `${scheduleId}: newest first`);
    }
  }
  assert.deepEqual([...statuses].sort(), [...SCHEDULE_RUN_STATUSES].sort());
  assert.ok(Object.values(FIXTURE_SCHEDULE_RUNS).flat().some((r) => r.occurrences === 3), 'one folded skip row');
  assert.ok(Object.values(FIXTURE_SCHEDULE_RUNS).flat().some((r) => r.trigger === 'manual'));
  for (const code of ['compact_command', 'turn_failed']) assert.ok(Object.values(FIXTURE_SCHEDULE_RUNS).flat().some((r) => r.reasonCode === code), code);
});

test('F3: createFixtureSchedule copies, so fixtures never share a spec object', () => {
  const a = createFixtureSchedule({ spec: { kind: 'weekly', days: [2, 4], time: '08:00' } });
  const b = createFixtureSchedule();
  assert.notEqual(b.spec, FIXTURE_SCHEDULES[0].spec);
  assert.deepEqual(b.spec, FIXTURE_SCHEDULES[0].spec);
  assert.equal(scheduleSpecError(a.spec), null);
  assert.equal(a.id, FIXTURE_SCHEDULES[0].id);
});
