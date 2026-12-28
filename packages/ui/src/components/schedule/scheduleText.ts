// What the scheduled-task panel says, as pure functions. The behaviour behind every sentence is the local service's
// (crates/kernel/src/schedule); the rows of the history carry their own `reason` from there, and FIXES adds what to do.
import type { AgentInfo, ScheduleReasonCode, ScheduleRunView, ScheduleSpec, ScheduleView } from '@agent-office/shared';
import { SCHEDULE_EVERY_HOURS_STEPS, SCHEDULE_LATE_TOLERANCE_MS, SCHEDULE_LIMITS, SCHEDULE_READ_ONLY_CLIS } from '@agent-office/shared/schedule';

const DAY_NAMES = ['一', '二', '三', '四', '五', '六', '日'];
export const WEEKDAYS = DAY_NAMES.map((name, i) => ({ day: (i + 1) as 1 | 2 | 3 | 4 | 5 | 6 | 7, name: `周${name}` }));
export const STEPS = SCHEDULE_EVERY_HOURS_STEPS;

const two = (n: number) => String(n).padStart(2, '0');

/** 「每天 09:00」 */
export function specText(spec: ScheduleSpec): string {
  switch (spec.kind) {
    case 'daily': return `每天 ${spec.time}`;
    case 'weekdays': return `周一到周五 ${spec.time}`;
    case 'weekly': return `每周${spec.days.map((d) => DAY_NAMES[d - 1]).join('、')} ${spec.time}`;
    case 'every_hours': return `每 ${spec.n} 小时（0:${two(spec.minute)}、${spec.n}:${two(spec.minute)}${spec.n < 12 ? '…' : ''}）`;
  }
}

/** 「今天 09:00」「12月29日 周二 09:00」, on the clock of this computer. */
export function whenText(ts: number, now: number): string {
  const at = new Date(ts), today = new Date(now);
  const clock = `${two(at.getHours())}:${two(at.getMinutes())}`;
  // Noon to noon, so that a day of 23 or 25 hours is still one day.
  const noon = (d: Date) => new Date(d.getFullYear(), d.getMonth(), d.getDate(), 12).getTime();
  const days = Math.round((noon(at) - noon(today)) / 86_400_000);
  const near = ({ [-1]: '昨天', 0: '今天', 1: '明天' } as Record<number, string>)[days];
  if (near) return `${near} ${clock}`;
  const year = at.getFullYear() === today.getFullYear() ? '' : `${at.getFullYear()}年`;
  return `${year}${at.getMonth() + 1}月${at.getDate()}日 周${DAY_NAMES[(at.getDay() + 6) % 7]} ${clock}`;
}

/** The service looks every 30 seconds, and each task has its own delay (`spreadMs`). */
const LOOK_MS = 30_000;
export const delayMinutes = (s: Pick<ScheduleView, 'spreadMs'>): number => Math.ceil((s.spreadMs + LOOK_MS) / 60_000);

/** What of the conversation decides about a run (crates/kernel/src/schedule/gate.rs). */
export interface Conversation {
  /** It asks before anything is done. */
  approval: boolean;
  /** A plan, or a sentence that was not begun by itself, waits for the user: every slot until then is skipped. */
  planWaits: boolean;
  /** The supervisor plans, or members are at work: they may be done by the next slot. */
  working: boolean;
}

export type Standing = 'off' | 'approval_off' | 'cost' | 'plan' | 'on';
/** What will happen at the next slot, as far as it stands now. */
export function standingOf(s: ScheduleView, { approval, planWaits }: Pick<Conversation, 'approval' | 'planWaits'>): Standing {
  if (!s.enabled) return 'off';
  if (!approval) return 'approval_off';
  if (s.costAckAt === null) return 'cost';
  return planWaits ? 'plan' : 'on';
}

export const STANDING: Record<Standing, { word: string; note?: string }> = {
  on: { word: '已启用' },
  off: { word: '已停用' },
  approval_off: { word: '到点会跳过', note: '这段对话关着“先给我看方案”，定时任务不会在这里发送。要让它运行，在输入框的更多选项里打开“先给我看方案”。' },
  cost: { word: '到点会跳过', note: '换过主控，或改过内容、时间，或者费用说明更新过，需要你看过现在的说明再确认一次。确认之前不会运行，也不会花钱。' },
  plan: { word: '到点会跳过', note: '有方案在等你确认，或有一张“没有自动开始”的卡在等你。到点时它还没处理，那次就不发，也不补发。先处理它，等手上的事做完，之后到点的才会发。' },
};

export function nextText(s: ScheduleView, standing: Standing, now: number, working = false): string {
  if (s.nextRunAt === null) return '停用着，没有下次运行';
  const at = whenText(s.nextRunAt, now), within = `约 ${delayMinutes(s)} 分钟内`;
  const due = s.nextRunAt <= now;
  if (standing !== 'on') return due ? `${at} 这次到点了，照现在的情况会跳过，之后到点再试` : `下次 ${at}，照现在的情况会跳过`;
  const said = due ? `${at} 这次到点了，${within}发出` : `下次 ${at}，到点后${within}发出`;
  return working ? `${said}；到时手上的事还没做完就跳过` : said;
}

/** Why the next run is at another time than the schedule says: that day the clock goes forward over it. Null on every other day. */
export function shiftedText({ spec, nextRunAt }: Pick<ScheduleView, 'spec' | 'nextRunAt'>): string | null {
  if (nextRunAt === null) return null;
  const at = new Date(nextRunAt);
  const clock = (d: Date) => `${two(d.getHours())}:${two(d.getMinutes())}`;
  const written = spec.kind === 'every_hours'
    ? Array.from({ length: 24 / spec.n }, (_, i) => `${two(i * spec.n)}:${two(spec.minute)}`)
    : [spec.time];
  if (written.includes(clock(at))) return null;
  // A time that is not there that day, and that this clock moves to the very moment the service gave.
  const gone = written.find((time) => {
    const [hour, minute] = time.split(':').map(Number);
    return new Date(at.getFullYear(), at.getMonth(), at.getDate(), hour, minute).getTime() === nextRunAt;
  });
  return gone ? `那天夏令时把钟拨快，没有 ${gone}，所以顺延到 ${clock(at)}。` : null;
}

export function missedText(s: Pick<ScheduleView, 'missedPolicy' | 'graceMinutes'>): string {
  return s.missedPolicy === 'skip' ? '错过的不补' : `错过了只补最近一次，最多晚 ${s.graceMinutes} 分钟`;
}

export type Outcome = 'sent' | 'broke' | 'skipped' | 'failed';
export function outcomeOf(run: Pick<ScheduleRunView, 'status' | 'reasonCode'>): Outcome {
  if (run.status === 'posted') return run.reasonCode === null ? 'sent' : 'broke';
  return run.status === 'failed' ? 'failed' : 'skipped';
}
export const OUTCOME_WORDS: Record<Outcome, string> = { sent: '已发送', broke: '已发送，没做成', skipped: '跳过了', failed: '没发出去' };

const AGAIN = '再点一次“立即运行”。';
const LATER = '下次到点会再试，这次不会补发。';

/** What the user can do about a row that did not work, as things stand now. */
export function fixText(run: Pick<ScheduleRunView, 'reasonCode' | 'trigger'>, task: ScheduleView, approval: boolean): string {
  const manual = run.trigger === 'manual';
  // A promise about the next slot holds for a task that is on.
  const later = manual ? AGAIN : task.enabled ? LATER : '这个任务现在停用着，启用后到点才会再运行。';
  switch (run.reasonCode as ScheduleReasonCode | null) {
    case null: return '';
    case 'approval_off': return approval ? `“先给我看方案”现在已经打开了。${later}` : `在输入框的更多选项里打开“先给我看方案”，${manual ? AGAIN : '之后到点才会发送。'}`;
    case 'approval_phrase': return '编辑任务，把这句话换成要做的事。方案请在对话里亲自确认。';
    case 'direct_mention': return '编辑任务，去掉 @ 成员，只说要做什么；派给谁会写在方案里，由你确认。';
    case 'revision_prefix': return '编辑任务，换一个开头。要改方案，请在方案卡上点“提出修改意见”。';
    case 'skill_not_granted': return '先在这个项目里启用这个技能，或编辑任务去掉它。';
    case 'compact_command': return '编辑任务，换成要主控做的事。';
    case 'busy_planning': return manual ? `等主控处理完，${AGAIN}` : later;
    case 'busy_executing': return manual ? `等手上的做完，${AGAIN}` : later;
    case 'busy_active_thread': return manual ? `等成员做完，${AGAIN}` : later;
    case 'busy_pending_plan': return `到对话里确认、修改或取消那份方案；是“没有自动开始”的卡，就点“现在开始”或“不用了”。${later}`;
    case 'cost_unconfirmed': return task.costAckAt === null ? `点“重新确认费用”。${manual ? `确认后${AGAIN}` : '确认之前，到点都会跳过。'}` : `费用已经重新确认过了。${later}`;
    case 'missed': return task.missedPolicy === 'skip'
      ? '错过的不会补发。想补最近一次，可以在“编辑”里改。'
      : `只补最近一次，而且最多晚 ${task.graceMinutes} 分钟；其余的不会补发。`;
    case 'post_failed': return manual ? AGAIN : `${later}急的话点“立即运行”。`;
    case 'stopped_before_start':
    case 'turn_failed': return '还要做的话，在对话里重新发送，或点“立即运行”。';
  }
}

/** When a row was, or from when to when for a row that stands for several. */
export function runWhen(run: ScheduleRunView, now: number): string {
  const first = whenText(run.scheduledFor, now);
  return run.occurrences > 1 && run.lastOccurrenceAt !== null ? `${first} 到 ${whenText(run.lastOccurrenceAt, now)}，共 ${run.occurrences} 次` : first;
}

/**
 * Whether a run made up for a slot that was missed. The service decides by its own tolerance (due.rs), and so does this.
 * It only makes up where the task asks for it; where it does not, what is up to twice as late was held back after the
 * computer woke up, which is not lateness, and what is later still was made up before the task was changed.
 */
const isMadeUp = (run: ScheduleRunView, task: Pick<ScheduleView, 'spreadMs'> & Partial<Pick<ScheduleView, 'missedPolicy'>>): boolean =>
  run.createdAt - run.scheduledFor - task.spreadMs > SCHEDULE_LATE_TOLERANCE_MS * (task.missedPolicy === 'latest_within_grace' ? 1 : 2);

/** By what a run was begun, and when it really was when that is not the time it was meant for. */
export function begunText(run: ScheduleRunView, task: Pick<ScheduleView, 'spreadMs'> & Partial<Pick<ScheduleView, 'missedPolicy'>>, now: number): string {
  if (run.trigger === 'manual') return '你点了立即运行';
  // Slots that were missed, and rows for several of them, were not tried at one time.
  if (run.reasonCode === 'missed' || run.occurrences > 1) return '到点运行';
  const at = whenText(run.createdAt, now), madeUp = isMadeUp(run, task);
  if (run.status !== 'posted') return madeUp ? `错过后补发，${at} 试过` : '到点运行';
  if (madeUp) return `错过后补发，实际 ${at} 发出`;
  return at === whenText(run.scheduledFor, now) ? '到点运行' : `到点运行，实际 ${at} 发出`;
}

/** What the user agrees to: the words beside every place where the cost is confirmed. */
export const COST_YES = '我知道：到点后会调用模型，可能不止一次，可能产生费用';

/**
 * What a run may cost. The service answers with the supervisor (direct.rs), plans with the model the routing picks or with
 * Claude Code in its place, once more when the first plan cannot be read (planner.rs), and may sum up a long conversation
 * (compact.rs). It calls no supervisor by itself that it cannot hold to reading (unattended.rs).
 */
export function costText(agent: (Pick<AgentInfo, 'kind'> & Partial<Pick<AgentInfo, 'id'>>) | undefined, name: string): string {
  const calls = '到点后，回答、写方案或整理对话记忆都会调用模型，可能不止一次。写方案的可能是“模型调度”选中的别的模型，不一定是主控。';
  if (agent?.kind === 'api') return `${calls}主控「${name}」是在线模型，按服务商的价格计费。`;
  if (!agent) return `${calls}主控是「${name}」。可能产生费用。`;
  const waits = SCHEDULE_READ_ONLY_CLIS.includes(agent.id ?? '') ? '' : `应用没法保证「${name}」只读，所以到点不会自动调用它：要它直接回答的话，会留一张卡等你点“现在开始”。`;
  return `${calls}主控「${name}」是本机编程工具，算进它登录的账号的额度或账单。${waits}`;
}

export const RULES: readonly string[] = [
  '到点后，把你写好的这句话发到这段对话，由主控来处理。',
  '要动手做的事照样先出方案，停在那里等你亲自确认。没有“到点自动批准”。',
  '你确认之前，应用只会调用它能强制只读的东西。带队的工具保证不了只读时，不会自动开始，对话里会留一张卡等你点。',
  '职位权限、项目授权和用量限制照常算，定时任务没有例外。',
  '上次的还没做完，或还有方案、没开始的卡在等你时，这次跳过，不排队。',
  '应用没打开或电脑在睡眠时不会运行。醒来后先等 2 分钟，再看有没有要补的。',
  '时间按这台电脑的时钟和时区。夏令时拨快跳过的钟点会顺延，拨慢重复的钟点只算第一次。',
];

export const LIMITS_TEXT = `每段对话最多 ${SCHEDULE_LIMITS.perSession} 个，全部对话合计最多同时启用 ${SCHEDULE_LIMITS.enabledTotal} 个。`;
