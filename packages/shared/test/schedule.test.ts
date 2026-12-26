import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import type { ScheduleSpec } from '../src/index.js';
import {
  SCHEDULE_ERROR_CODES,
  SCHEDULE_EVERY_HOURS_STEPS,
  SCHEDULE_ID_PATTERN,
  SCHEDULE_KINDS,
  SCHEDULE_LIMITS,
  SCHEDULE_MISSED_POLICIES,
  SCHEDULE_REASON_CODES,
  SCHEDULE_ROUTES,
  SCHEDULE_RUN_STATUSES,
  SCHEDULE_RUN_TRIGGERS,
  SCHEDULE_SPEC_ERRORS,
  SCHEDULE_SPREAD,
  canonicalScheduleSpec,
  scheduleSpecError,
} from '../src/index.js';

interface VectorCase { input: unknown; error: string | null; canonical?: string }
interface Vectors { everyHoursSteps: number[]; spread: { maxMs: number; minGapMs: number }; cases: VectorCase[] }

const vectors = JSON.parse(readFileSync(new URL('./schedule-spec-vectors.json', import.meta.url), 'utf8')) as Vectors;

test('S1: every shared vector gets the same answer (the kernel runs the same file)', () => {
  assert.ok(vectors.cases.length >= 70, `${vectors.cases.length} cases`);
  let valid = 0;
  for (const c of vectors.cases) {
    const label = JSON.stringify(c.input);
    assert.equal(scheduleSpecError(c.input), c.error, label);
    if (c.error === null) {
      assert.equal(typeof c.canonical, 'string', label);
      assert.equal(canonicalScheduleSpec(c.input as ScheduleSpec), c.canonical, label);
      assert.equal(scheduleSpecError(JSON.parse(c.canonical as string)), null, label);
      valid += 1;
    }
  }
  assert.ok(valid >= 15, `${valid} valid`);
});

test('S2: the vectors use every error code, and their constants are ours', () => {
  const used = new Set(vectors.cases.map((c) => c.error).filter((e) => e !== null));
  assert.deepEqual([...used].sort(), [...SCHEDULE_SPEC_ERRORS].sort());
  assert.deepEqual(vectors.everyHoursSteps, [...SCHEDULE_EVERY_HOURS_STEPS]);
  assert.deepEqual(vectors.spread, { ...SCHEDULE_SPREAD });
});

test('S3: the enumerations are exactly the design lists', () => {
  assert.deepEqual([...SCHEDULE_KINDS], ['daily', 'weekdays', 'weekly', 'every_hours']);
  assert.deepEqual([...SCHEDULE_EVERY_HOURS_STEPS], [1, 2, 3, 4, 6, 8, 12]);
  assert.deepEqual([...SCHEDULE_MISSED_POLICIES], ['skip', 'latest_within_grace']);
  assert.deepEqual([...SCHEDULE_RUN_TRIGGERS], ['scheduled', 'manual']);
  assert.deepEqual([...SCHEDULE_RUN_STATUSES], ['posted', 'skipped_missed', 'skipped_busy', 'skipped_gate', 'failed']);
  assert.deepEqual([...SCHEDULE_ERROR_CODES], [
    'INVALID_SCHEDULE',
    'SCHEDULE_NOT_FOUND',
    'SCHEDULE_CONTENT_REFUSED',
    'SCHEDULE_LIMIT',
    'SCHEDULE_SESSION_APPROVAL_OFF',
  ]);
  assert.equal(new Set(SCHEDULE_REASON_CODES).size, SCHEDULE_REASON_CODES.length);
  assert.equal(SCHEDULE_REASON_CODES.length, 15);
});

test('S4: limits and spread are the ruled numbers', () => {
  assert.deepEqual({ ...SCHEDULE_LIMITS }, {
    nameMaxChars: 40,
    contentMaxChars: 2000,
    perSession: 5,
    enabledTotal: 20,
    runsKept: 100,
    graceMaxMinutes: 720,
  });
  assert.deepEqual({ ...SCHEDULE_SPREAD }, { maxMs: 180_000, minGapMs: 900_000 });
});

test('S5: the routes are the seven of the design, unique, under /api', () => {
  const expected = [
    { method: 'GET', path: '/api/sessions/{id}/schedules' },
    { method: 'POST', path: '/api/sessions/{id}/schedules' },
    { method: 'GET', path: '/api/schedules/{id}' },
    { method: 'PATCH', path: '/api/schedules/{id}' },
    { method: 'DELETE', path: '/api/schedules/{id}' },
    { method: 'POST', path: '/api/schedules/{id}/run' },
    { method: 'GET', path: '/api/schedules/{id}/runs' },
  ];
  const routes = Object.values(SCHEDULE_ROUTES).map((r) => ({ method: r.method, path: r.path }));
  assert.deepEqual(routes, expected);
  assert.equal(new Set(routes.map((r) => `${r.method} ${r.path}`)).size, routes.length);
});

test('S6: schedule ids are sch_ and 16 lower-case hex digits', () => {
  assert.ok(SCHEDULE_ID_PATTERN.test('sch_0123456789abcdef'));
  for (const bad of ['sch_0123456789ABCDEF', 'sch_0123456789abcde', 'sch_0123456789abcdef0', 'sch-0123456789abcdef', ' sch_0123456789abcdef']) {
    assert.ok(!SCHEDULE_ID_PATTERN.test(bad), bad);
  }
});

test('S7: canonical text puts keys in a fixed order whatever the input order', () => {
  assert.equal(
    canonicalScheduleSpec({ time: '09:00', days: [1, 7], kind: 'weekly' } as ScheduleSpec),
    '{"kind":"weekly","days":[1,7],"time":"09:00"}',
  );
  assert.equal(
    canonicalScheduleSpec({ minute: 5, kind: 'every_hours', n: 6 } as ScheduleSpec),
    '{"kind":"every_hours","n":6,"minute":5}',
  );
});
