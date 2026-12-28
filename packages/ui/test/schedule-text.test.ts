// Block O4f: what the scheduled-task panel says and sends, as pure functions. Mounted: schedule-panel.test.ts; with the
// real kernel: scripts/verify-schedule-browser.py.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { SCHEDULE_LATE_TOLERANCE_MS, SCHEDULE_REASON_CODES } from '@agent-office/shared/schedule';
import { createBody, draftOf, draftProblems, needsAck, newDraft, specOf, updateBody, type ScheduleDraft } from '../src/components/schedule/scheduleDraft.ts';
import { COST_YES, RULES, STANDING, begunText, costText, delayMinutes, fixText, missedText, nextText, outcomeOf, runWhen, shiftedText, specText, standingOf, whenText } from '../src/components/schedule/scheduleText.ts';
import { FIXTURE_SCHEDULES, FIXTURE_SCHEDULE_RUNS, createFixtureSchedule } from '../src/schedule/fixture.ts';
import { isProblem, mergeRuns, seenKey, unreadRuns } from '../src/schedule/runs.ts';

const NOW = new Date(2026, 11, 29, 8, 0).getTime();
const at = (day: number, hour: number, minute = 0) => new Date(2026, 11, day, hour, minute).getTime();
const task = createFixtureSchedule({ nextRunAt: at(29, 9) });
const filled = (more: Partial<ScheduleDraft> = {}): ScheduleDraft => ({ ...newDraft(), name: '早会', content: '汇总进展', ackFor: 'claude', ...more });

test('schedule text: the four schedules and the times, in words', () => {
  assert.deepEqual(FIXTURE_SCHEDULES.map((s) => specText(s.spec)), ['每天 09:00', '周一到周五 18:30', '每周一、三、五 10:00', '每 4 小时（0:15、4:15…）']);
  assert.equal(specText({ kind: 'every_hours', n: 12, minute: 5 }), '每 12 小时（0:05、12:05）');
  assert.deepEqual([at(29, 9), at(30, 0, 5), at(28, 23, 59), at(31, 7)].map((t) => whenText(t, NOW)), ['今天 09:00', '明天 00:05', '昨天 23:59', '12月31日 周四 07:00']);
  assert.equal(whenText(new Date(2027, 0, 5, 9).getTime(), NOW), '2027年1月5日 周二 09:00');
});

test('schedule text: the next run is only promised when it will be posted', () => {
  // 11.6 s of its own and up to 30 s until the service looks.
  assert.deepEqual([0, 11_559, 97_583, 179_999].map((spreadMs) => delayMinutes({ spreadMs })), [1, 1, 3, 4]);
  assert.equal(nextText(task, 'on', NOW), '下次 今天 09:00，到点后约 1 分钟内发出');
  assert.equal(nextText(task, 'on', at(29, 9)), '今天 09:00 这次到点了，约 1 分钟内发出');
  assert.equal(nextText({ ...task, nextRunAt: null }, 'off', NOW), '停用着，没有下次运行');
  for (const standing of ['approval_off', 'cost', 'plan'] as const) for (const now of [NOW, at(29, 9)]) {
    const said = nextText(task, standing, now);
    assert.match(said, /会跳过/);
    assert.doesNotMatch(said, /发出/);
  }
  for (const now of [NOW, at(29, 9)]) assert.match(nextText(task, 'on', now, true), /手上的事还没做完就跳过$/);
  assert.match(STANDING.plan.note!, /等你确认.*那次就不发，也不补发.*之后到点的才会发/);
  const free = { approval: true, planWaits: false }, waits = { approval: true, planWaits: true }, off = { approval: false, planWaits: false };
  assert.deepEqual([standingOf(task, free), standingOf(task, off), standingOf({ ...task, costAckAt: null }, waits), standingOf({ ...task, enabled: false }, waits), standingOf(task, waits)], ['on', 'approval_off', 'cost', 'off', 'plan']);
  assert.equal(missedText(task), '错过的不补');
  assert.equal(missedText({ missedPolicy: 'latest_within_grace', graceMinutes: 120 }), '错过了只补最近一次，最多晚 120 分钟');
});

test('schedule text: every reason of the kernel comes with what to do, for a run at its time and one by hand', () => {
  for (const code of SCHEDULE_REASON_CODES) {
    for (const trigger of ['scheduled', 'manual'] as const) {
      const fix = fixText({ reasonCode: code, trigger }, task, false);
      assert.ok(fix.length > 6, code);
      assert.doesNotMatch(fix, /关掉“先给我看方案”|自动批准|绕过/, code);
      // By hand there is no next slot to wait for, and a task that is off has none.
      if (trigger === 'manual') assert.doesNotMatch(fix, /到点会再试/, code);
      assert.doesNotMatch(fixText({ reasonCode: code, trigger }, { ...task, enabled: false }, false), /下次到点会再试/, code);
    }
  }
  assert.equal(fixText({ reasonCode: null, trigger: 'scheduled' }, task, true), '');
  const now = (code: 'approval_off' | 'cost_unconfirmed', approval: boolean, costAckAt: number | null) => fixText({ reasonCode: code, trigger: 'scheduled' }, { ...task, costAckAt }, approval);
  assert.match(now('approval_off', false, 1), /打开“先给我看方案”/);
  assert.match(now('approval_off', true, 1), /已经打开了/);
  assert.match(now('cost_unconfirmed', true, null), /点“重新确认费用”/);
  assert.match(now('cost_unconfirmed', true, 1), /已经重新确认过了/);
});

test('schedule text: missed slots and what became of a run', () => {
  const runs = Object.values(FIXTURE_SCHEDULE_RUNS).flat();
  const missed = runs.find((r) => r.reasonCode === 'missed')!;
  assert.match(runWhen(missed, NOW), /^.+ 到 .+，共 3 次$/);
  assert.match(fixText(missed, task, true), /不会补发.*“编辑”/);
  assert.match(fixText(missed, { ...task, missedPolicy: 'latest_within_grace', graceMinutes: 90 }, true), /只补最近一次，而且最多晚 90 分钟/);
  assert.deepEqual(['sent', 'broke', 'skipped', 'failed'].map((o) => runs.some((r) => outcomeOf(r) === o)), [true, true, true, true]);
  assert.equal(outcomeOf({ status: 'posted', reasonCode: 'turn_failed' }), 'broke', 'posted, and nothing came of it');
});

test('schedule text: a run made up for a missed slot says so, and every run says when it really was', () => {
  const run = { ...FIXTURE_SCHEDULE_RUNS.sch_3f9a0c1d2e4b5a61[0], scheduledFor: at(29, 10), createdAt: at(29, 11, 30) };
  const now = at(29, 12);
  assert.equal(begunText(run, task, now), '错过后补发，实际 今天 11:30 发出');
  assert.equal(begunText({ ...run, createdAt: at(30, 0, 10) }, task, at(30, 8)), '错过后补发，实际 今天 00:10 发出');
  assert.equal(begunText({ ...run, createdAt: at(29, 10) + 20_000 }, task, now), '到点运行');
  // Its own delay, and the service waking up: on time for the service, and still not the minute that was asked for.
  assert.equal(begunText({ ...run, createdAt: at(29, 10, 7) }, { spreadMs: 179_999 }, now), '到点运行，实际 今天 10:07 发出');
  assert.equal(begunText({ ...run, status: 'skipped_busy', reasonCode: 'busy_pending_plan' }, task, now), '错过后补发，今天 11:30 试过');
  assert.equal(begunText({ ...run, status: 'skipped_missed', reasonCode: 'missed' }, task, now), '到点运行');
  assert.equal(begunText({ ...run, trigger: 'manual' }, task, now), '你点了立即运行');
});

test('schedule text: where the clock goes forward, the day after is tomorrow and a time that is not there is explained', () => {
  const zone = process.env.TZ;
  process.env.TZ = 'America/Los_Angeles';
  try {
    const eve = new Date(2027, 2, 13, 23, 30).getTime(), next = new Date(2027, 2, 14, 2, 30).getTime();
    assert.equal(new Date(next).getHours(), 3, 'the zone is in force');
    assert.equal(whenText(next, eve), '明天 03:30');
    assert.equal(whenText(new Date(2027, 2, 15, 0, 5).getTime(), new Date(2027, 2, 14, 0, 5).getTime()), '明天 00:05');
    assert.equal(whenText(new Date(2027, 10, 8, 0, 5).getTime(), new Date(2027, 10, 7, 0, 5).getTime()), '明天 00:05');
    const daily = { kind: 'daily', time: '02:30' } as const;
    assert.equal(shiftedText({ spec: daily, nextRunAt: next }), '那天夏令时把钟拨快，没有 02:30，所以顺延到 03:30。');
    assert.match(shiftedText({ spec: { kind: 'every_hours', n: 2, minute: 0 }, nextRunAt: new Date(2027, 2, 14, 2).getTime() })!, /没有 02:00，所以顺延到 03:00/);
    assert.equal(shiftedText({ spec: daily, nextRunAt: new Date(2027, 2, 15, 2, 30).getTime() }), null);
    // Another time for another reason (the zone was changed a moment ago): nothing is made up about it.
    assert.equal(shiftedText({ spec: daily, nextRunAt: new Date(2027, 2, 15, 5, 30).getTime() }), null);
  } finally {
    if (zone === undefined) delete process.env.TZ; else process.env.TZ = zone;
  }
});

test('schedule text: the rules and the cost say what the user has to know', () => {
  const rules = RULES.join('\n');
  for (const words of [/没有“到点自动批准”/, /职位权限、项目授权和用量限制照常算/, /不排队/, /睡眠时不会运行/, /夏令时/, /时区/]) assert.match(rules, words);
  assert.match(costText({ kind: 'api' }, '甲'), /「甲」是在线模型.*计费/);
  assert.match(costText({ kind: 'cli' }, '乙'), /「乙」是本机编程工具.*额度或账单/);
  assert.match(costText(undefined, '丙'), /可能产生费用/);
  // O4h: what a run may cost, as the kernel does it; nothing says "once" or "the supervisor" alone.
  for (const agent of [{ id: 'gpt', kind: 'api' as const }, { id: 'claude', kind: 'cli' as const }, { id: 'codex', kind: 'cli' as const }, undefined]) {
    const said = costText(agent, '甲');
    assert.match(said, /可能不止一次/);
    assert.match(said, /别的模型，不一定是主控/);
    assert.doesNotMatch(said, /调用它一次|调用一次/);
    assert.equal(/没法保证.*点“现在开始”/.test(said), agent?.id === 'codex', agent?.id);
  }
  assert.match(COST_YES, /可能不止一次，可能产生费用/);
});

test('schedule runs: one that made up for a missed slot is called so from the moment the kernel calls it late', () => {
  const due = Date.UTC(2026, 11, 27, 1, 0), spreadMs = 60_000;
  const said = (lateBy: number, missedPolicy: 'skip' | 'latest_within_grace') =>
    begunText({ ...FIXTURE_SCHEDULE_RUNS.sch_3f9a0c1d2e4b5a61[0], scheduledFor: due, createdAt: due + spreadMs + lateBy }, { spreadMs, missedPolicy }, due + 3_600_000);
  assert.doesNotMatch(said(SCHEDULE_LATE_TOLERANCE_MS, 'latest_within_grace'), /补发/);
  assert.match(said(SCHEDULE_LATE_TOLERANCE_MS + 1, 'latest_within_grace'), /补发/);
  // Such a task makes up for nothing: this one was held back after the computer woke up.
  assert.doesNotMatch(said(SCHEDULE_LATE_TOLERANCE_MS + 1, 'skip'), /补发/);
});

test('schedule draft: nothing is agreed to beforehand, and nothing in the form lets a plan through', () => {
  const fresh = newDraft();
  assert.equal(fresh.ackFor, null);
  assert.deepEqual(Object.keys(draftProblems(fresh, null, 'claude')).sort(), ['content', 'costAck', 'name']);
  assert.equal(createBody({ ...filled(), ackFor: null }, 'claude').costAck, false);
  assert.equal(createBody(filled(), 'codex').costAck, false, 'the tick was for another supervisor');
  assert.match(draftProblems(filled(), null, 'codex').costAck!, /会调用模型，可能产生费用/);
  assert.deepEqual(createBody(filled(), 'claude'), {
    name: '早会', content: '汇总进展', spec: { kind: 'daily', time: '09:00' }, missedPolicy: 'skip', graceMinutes: 0, costAck: true,
  });
});

test('schedule draft: the parts of the form are checked, in code points', () => {
  const wrong = (more: Partial<ScheduleDraft>) => draftProblems(filled(more), null, 'claude');
  assert.deepEqual(wrong({}), {});
  assert.deepEqual(wrong({ name: '😀'.repeat(40) }), {});
  assert.match(wrong({ name: '名'.repeat(41) }).name!, /最多 40 个字，现在 41/);
  assert.match(wrong({ kind: 'weekly', days: [] }).spec!, /至少选一天/);
  assert.match(wrong({ kind: 'every_hours', minute: '60' }).spec!, /0 到 59/);
  assert.match(wrong({ kind: 'every_hours', minute: '' }).spec!, /0 到 59/);
  assert.match(wrong({ time: '' }).spec!, /选一个时间/);
  assert.match(wrong({ makeUp: true, grace: '721' }).graceMinutes!, /1 到 720/);
  assert.deepEqual(specOf(filled({ kind: 'weekly', days: [5, 1, 3], time: '10:00' })), { kind: 'weekly', days: [1, 3, 5], time: '10:00' });
});

test('schedule draft: an edit sends what changed, and a new sentence or time needs the yes again', () => {
  for (const s of FIXTURE_SCHEDULES) assert.deepEqual(updateBody(draftOf(s), s, 'claude'), {}, s.name);
  const same = draftOf(task);
  assert.equal(needsAck(same, task), false);
  assert.equal(needsAck({ ...same, name: '别的' }, task), false);
  assert.equal(needsAck({ ...same, content: '别的' }, task), true);
  assert.equal(needsAck({ ...same, time: '10:00' }, task), true);
  assert.equal(needsAck(same, { ...task, costAckAt: null }), true);
  assert.deepEqual(updateBody({ ...same, name: '别的' }, task, 'claude'), { name: '别的' });
  assert.deepEqual(updateBody({ ...same, content: '别的', ackFor: 'claude' }, task, 'claude'), { content: '别的', costAck: true });
});

test('schedule runs: what did not work counts until it was looked at, and again when it says more', () => {
  const [posted, busy, missed, stopped] = FIXTURE_SCHEDULE_RUNS.sch_3f9a0c1d2e4b5a61;
  assert.deepEqual([posted, busy, missed, stopped].map(isProblem), [false, true, true, true]);
  const seen = [busy, missed, stopped].map(seenKey);
  assert.deepEqual(unreadRuns([posted, busy, missed, stopped]).length, 3);
  assert.deepEqual(unreadRuns([posted, busy, missed, stopped], seen), []);
  const once = { ...busy, occurrences: 2, lastOccurrenceAt: NOW };
  assert.deepEqual(unreadRuns([posted, once], seen), [once]);
  // The same row again, now with the error its planning ended with: in its place, not a second one.
  const broke = { ...posted, reasonCode: 'turn_failed' as const, reason: '已经发出，但主控没能完成规划。' };
  const merged = mergeRuns([posted, busy], [broke]);
  assert.deepEqual(merged, [broke, busy]);
  assert.deepEqual(unreadRuns(merged, seen), [broke]);
});

test('schedule reasons: the codes here are the ones the kernel writes', () => {
  const model = readFileSync(new URL('../../../crates/kernel/src/schedule/model.rs', import.meta.url), 'utf8');
  for (const code of SCHEDULE_REASON_CODES) assert.ok(model.includes(`"${code}"`), code);
  const tick = readFileSync(new URL('../../../crates/kernel/src/schedule/tick.rs', import.meta.url), 'utf8');
  const listed = (path: string, after: string) => [...readFileSync(new URL(path, import.meta.url), 'utf8').split(after)[1].split(']')[0].matchAll(/['"](\w+)['"]/g)].map((m) => m[1]);
  assert.deepEqual(listed('../src/components/schedule/useConversation.ts', 'AT_WORK = ['), listed('../../../crates/kernel/src/orchestrator/mod.rs', 'ACTIVE_THREAD_STATUSES: [&str; 5] = ['), 'the members at work that keep a run away');
  const senders = readFileSync(new URL('../src/components/schedule/senders.ts', import.meta.url), 'utf8');
  assert.ok(tick.includes('format!("定时任务·{}"') && senders.includes("PREFIX = '定时任务·'"), 'the sender a scheduled message is known by');
});
