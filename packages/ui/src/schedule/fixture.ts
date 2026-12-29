// Scheduled-task data for testing the schedule panel (test/schedule-panel.test.ts). Data only. Times are fixed numbers (UTC host), never the current time.
import type { ScheduleRunView, ScheduleView } from '@agent-office/shared';
import { SCHEDULE_LIMITS } from '@agent-office/shared/schedule';

/** 2026-12-29T00:00:00Z, a Tuesday: "now" for every fixture. */
export const FIXTURE_SCHEDULE_NOW = 1_798_502_400_000;
export const FIXTURE_SCHEDULE_SESSION = 'fixture-session-1';

const HOUR = 3_600_000;
const DAY = 24 * HOUR;

/** One task per kind: enabled with confirmation, enabled awaiting confirmation, catching up, and disabled. */
export const FIXTURE_SCHEDULES: ScheduleView[] = [
  {
    id: 'sch_3f9a0c1d2e4b5a61',
    sessionId: FIXTURE_SCHEDULE_SESSION,
    name: '早会进度汇报',
    content: '汇总昨天各成员完成的任务和遇到的阻碍，列出今天要先处理的三件事。',
    spec: { kind: 'daily', time: '09:00' },
    enabled: true,
    missedPolicy: 'skip',
    graceMinutes: 0,
    nextRunAt: FIXTURE_SCHEDULE_NOW + 9 * HOUR,
    spreadMs: 11_559,
    lastRunAt: FIXTURE_SCHEDULE_NOW - 15 * HOUR,
    costAckAt: FIXTURE_SCHEDULE_NOW - 30 * DAY,
    createdBy: 'user',
    createdAt: FIXTURE_SCHEDULE_NOW - 30 * DAY,
    updatedAt: FIXTURE_SCHEDULE_NOW - 30 * DAY,
  },
  {
    id: 'sch_7b21e0d94c3a8f02',
    sessionId: FIXTURE_SCHEDULE_SESSION,
    name: '下班前检查',
    content: '检查今天合入的改动有没有遗漏的测试，给出需要补的清单。',
    spec: { kind: 'weekdays', time: '18:30' },
    enabled: true,
    missedPolicy: 'skip',
    graceMinutes: 0,
    nextRunAt: FIXTURE_SCHEDULE_NOW + 18 * HOUR + HOUR / 2,
    spreadMs: 97_583,
    lastRunAt: FIXTURE_SCHEDULE_NOW - 5 * HOUR - HOUR / 2,
    costAckAt: null,
    createdBy: 'user',
    createdAt: FIXTURE_SCHEDULE_NOW - 3 * DAY,
    updatedAt: FIXTURE_SCHEDULE_NOW - 1 * DAY,
  },
  {
    id: 'sch_c0ffee0000000001',
    sessionId: FIXTURE_SCHEDULE_SESSION,
    name: '依赖更新巡检',
    content: '列出本周有新版本的依赖，说明哪些值得升级、升级的风险是什么。',
    spec: { kind: 'weekly', days: [1, 3, 5], time: '10:00' },
    enabled: true,
    missedPolicy: 'latest_within_grace',
    graceMinutes: 120,
    nextRunAt: FIXTURE_SCHEDULE_NOW + 1 * DAY + 10 * HOUR,
    spreadMs: 35_730,
    lastRunAt: FIXTURE_SCHEDULE_NOW - 1 * DAY + 10 * HOUR,
    costAckAt: FIXTURE_SCHEDULE_NOW - 10 * DAY,
    createdBy: 'user',
    createdAt: FIXTURE_SCHEDULE_NOW - 10 * DAY,
    updatedAt: FIXTURE_SCHEDULE_NOW - 10 * DAY,
  },
  {
    id: 'sch_d15ab1ed00000002',
    sessionId: FIXTURE_SCHEDULE_SESSION,
    name: '构建状态',
    content: '看一下最近一次构建是否通过，没通过的话说明是哪一步。',
    spec: { kind: 'every_hours', n: 4, minute: 15 },
    enabled: false,
    missedPolicy: 'skip',
    graceMinutes: 0,
    nextRunAt: null,
    spreadMs: 6_078,
    lastRunAt: null,
    costAckAt: FIXTURE_SCHEDULE_NOW - 2 * DAY,
    createdBy: 'user',
    createdAt: FIXTURE_SCHEDULE_NOW - 2 * DAY,
    updatedAt: FIXTURE_SCHEDULE_NOW - 2 * DAY,
  },
];

/** Run history per task id, newest first. Every status appears at least once; one skip row is folded. */
export const FIXTURE_SCHEDULE_RUNS: Record<string, ScheduleRunView[]> = {
  sch_3f9a0c1d2e4b5a61: [
    {
      id: 'run_fixture_0004',
      scheduleId: 'sch_3f9a0c1d2e4b5a61',
      runNumber: 4,
      trigger: 'scheduled',
      scheduledFor: FIXTURE_SCHEDULE_NOW - 15 * HOUR,
      status: 'posted',
      reasonCode: null,
      reason: null,
      messageId: 'msg_fixture_0004',
      occurrences: 1,
      lastOccurrenceAt: null,
      startedAt: FIXTURE_SCHEDULE_NOW - 15 * HOUR + 11_559 + 800,
      createdAt: FIXTURE_SCHEDULE_NOW - 15 * HOUR + 11_559,
    },
    {
      id: 'run_fixture_0003',
      scheduleId: 'sch_3f9a0c1d2e4b5a61',
      runNumber: 3,
      trigger: 'scheduled',
      scheduledFor: FIXTURE_SCHEDULE_NOW - 1 * DAY - 15 * HOUR,
      status: 'skipped_busy',
      reasonCode: 'busy_pending_plan',
      reason: '上次的方案还在等你确认，或有句没开始的话在等你，这次没有发送。',
      messageId: null,
      occurrences: 1,
      lastOccurrenceAt: null,
      startedAt: null,
      createdAt: FIXTURE_SCHEDULE_NOW - 1 * DAY - 15 * HOUR + 11_559,
    },
    {
      id: 'run_fixture_0002',
      scheduleId: 'sch_3f9a0c1d2e4b5a61',
      runNumber: 2,
      trigger: 'scheduled',
      scheduledFor: FIXTURE_SCHEDULE_NOW - 4 * DAY - 15 * HOUR,
      status: 'skipped_missed',
      reasonCode: 'missed',
      reason: '应用没有打开，或电脑在睡眠，错过 3 次。',
      messageId: null,
      occurrences: 3,
      lastOccurrenceAt: FIXTURE_SCHEDULE_NOW - 2 * DAY - 15 * HOUR,
      startedAt: null,
      createdAt: FIXTURE_SCHEDULE_NOW - 2 * DAY - 14 * HOUR,
    },
    {
      id: 'run_fixture_0001',
      scheduleId: 'sch_3f9a0c1d2e4b5a61',
      runNumber: 1,
      trigger: 'manual',
      scheduledFor: FIXTURE_SCHEDULE_NOW - 30 * DAY + HOUR,
      status: 'posted',
      reasonCode: 'stopped_before_start',
      reason: '已经发出，但应用在开始规划前退出了，请到会话里重新发送。',
      messageId: 'msg_fixture_0001',
      occurrences: 1,
      lastOccurrenceAt: null,
      startedAt: null,
      createdAt: FIXTURE_SCHEDULE_NOW - 30 * DAY + HOUR,
    },
  ],
  sch_7b21e0d94c3a8f02: [
    {
      id: 'run_fixture_0102',
      scheduleId: 'sch_7b21e0d94c3a8f02',
      runNumber: 2,
      trigger: 'scheduled',
      scheduledFor: FIXTURE_SCHEDULE_NOW - 5 * HOUR - HOUR / 2,
      status: 'skipped_gate',
      reasonCode: 'cost_unconfirmed',
      reason: '换了主控，或改过内容、时间，或者费用说明更新过，需要你重新确认费用，这次没有发送。',
      messageId: null,
      occurrences: 1,
      lastOccurrenceAt: null,
      startedAt: null,
      createdAt: FIXTURE_SCHEDULE_NOW - 5 * HOUR - HOUR / 2 + 97_583,
    },
    {
      id: 'run_fixture_0101',
      scheduleId: 'sch_7b21e0d94c3a8f02',
      runNumber: 1,
      trigger: 'scheduled',
      scheduledFor: FIXTURE_SCHEDULE_NOW - 1 * DAY - 5 * HOUR - HOUR / 2,
      status: 'failed',
      reasonCode: 'post_failed',
      reason: '消息没能发出，请稍后重试。',
      messageId: null,
      occurrences: 1,
      lastOccurrenceAt: null,
      startedAt: null,
      createdAt: FIXTURE_SCHEDULE_NOW - 1 * DAY - 5 * HOUR - HOUR / 2 + 97_583,
    },
  ],
  sch_c0ffee0000000001: [
    {
      id: 'run_fixture_0202',
      scheduleId: 'sch_c0ffee0000000001',
      runNumber: 2,
      trigger: 'scheduled',
      scheduledFor: FIXTURE_SCHEDULE_NOW - 14 * HOUR,
      status: 'posted',
      reasonCode: 'turn_failed',
      reason: '已经发出，但主控没能完成规划：模型没有回应。请到会话里重新发送。',
      messageId: 'msg_fixture_0202',
      occurrences: 1,
      lastOccurrenceAt: null,
      startedAt: FIXTURE_SCHEDULE_NOW - 14 * HOUR + 36_500,
      createdAt: FIXTURE_SCHEDULE_NOW - 14 * HOUR + 35_730,
    },
    {
      id: 'run_fixture_0201',
      scheduleId: 'sch_c0ffee0000000001',
      runNumber: 1,
      trigger: 'scheduled',
      scheduledFor: FIXTURE_SCHEDULE_NOW - 3 * DAY - 14 * HOUR,
      status: 'skipped_gate',
      reasonCode: 'compact_command',
      reason: '这句话是压缩记忆的命令，不是交给主控的事，这次没有发送。',
      messageId: null,
      occurrences: 1,
      lastOccurrenceAt: null,
      startedAt: null,
      createdAt: FIXTURE_SCHEDULE_NOW - 3 * DAY - 14 * HOUR + 35_730,
    },
  ],
  sch_d15ab1ed00000002: [],
};

/** A copy of the first fixture task with `patch` applied (the spec is copied too). */
export function createFixtureSchedule(patch: Partial<ScheduleView> = {}): ScheduleView {
  const base = FIXTURE_SCHEDULES[0];
  const spec = patch.spec ?? base.spec;
  return { ...base, ...patch, spec: spec.kind === 'weekly' ? { ...spec, days: [...spec.days] } : { ...spec } };
}

/** How many more tasks the fixture session can hold (SCHEDULE_LIMITS.perSession). */
export function fixtureScheduleRoom(): number {
  return SCHEDULE_LIMITS.perSession - FIXTURE_SCHEDULES.filter((s) => s.sessionId === FIXTURE_SCHEDULE_SESSION).length;
}
