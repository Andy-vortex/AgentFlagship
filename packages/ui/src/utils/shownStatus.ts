import type { AgentInfo, ThreadNode, ThreadStatus } from '@agent-office/shared';

/**
 * What a member is doing with a thread, worked out in this one place: the kind of state, what it is called wherever it is
 * told, and the shape that is drawn for it. That the kernel has a member paused, or only a part of it, is a state of its
 * own and not an addition to RUNNING, and so is one that is queued until the user decides; neither is a task that the user ended a kind of failure. Every place that says or
 * draws what a member is doing takes all of it from {@link stateOf} (test/shown-status.test.ts shows each of them, and
 * lists the places that look at the kernel's own status instead, and why).
 */
export type ShownStatus = ThreadStatus | 'ASKING' | 'PAUSED' | 'PARTLY' | 'MAYBE_PARTLY' | 'ENDED';

/** The shapes of a member that does not simply go on: two bars, or a bar and a triangle (components/HaltMark.tsx). */
export type HaltShape = 'pause' | 'partly';

/** What a state is called. One word per place: they differ in how much room there is and in who speaks. */
export interface StateWords {
  /** Lists of threads, the details of a thread, the command palette. */
  readonly list: string;
  /** The conversation. */
  readonly chat: string;
  /** A node of the flowchart: two characters, but for a halt. */
  readonly node: string;
  /** The edge that leads there; null: nothing is written on it. */
  readonly edge: string | null;
  /** The desk of the member. */
  readonly desk: string;
  /** The line of the task on a card of the roster; null: no line. */
  readonly card: string | null;
  /** Over the output of the terminal. */
  readonly output: string;
}

export interface MemberState extends StateWords {
  readonly kind: ShownStatus;
  /** Whether somebody is doing it right now: not queued, not over, not halted. */
  readonly atWork: boolean;
  readonly shape: HaltShape | null;
  /** After the title of the task, when it is halted: 「登录页」停在半路. */
  readonly stuck: string;
  /** What the user has to do for it to go on as a whole. */
  readonly remedy: string | null;
}

/** What a task that the user ended is called, wherever its state is told. */
export const ENDED_WORD = '已中止';
/** The button that lets the rest of a partly paused member go on; also named wherever such a member is shown. */
export const RESUME_AGAIN = '再恢复一次';

const goes = (words: StateWords) => ({ ...words, atWork: true, shape: null, stuck: '', remedy: null });
const still = (words: StateWords) => ({ ...words, atWork: false, shape: null, stuck: '', remedy: null });
const halted = (word: string, shape: HaltShape, output: string, stuck: string, remedy: string | null) =>
  ({ list: word, chat: word, node: word, edge: word, desk: word, card: word, output, atWork: false, shape, stuck, remedy });
const again = `点「${RESUME_AGAIN}」`;

const STATES: Readonly<Record<ShownStatus, Omit<MemberState, 'kind'>>> = {
  PENDING: still({ list: '队列中', chat: '排队中', node: '排队', edge: null, desk: '排队中', card: '排队中', output: '还没开始' }),
  ASKING: still({ list: '等你决定', chat: '等你决定', node: '等你', edge: null, desk: '等你决定', card: '等你决定', output: '还没开始，等你决定' }),
  DISPATCHING: goes({ list: '派发中', chat: '准备中', node: '派发', edge: '派发中', desk: '派发中', card: '刚接手', output: '实时输出传输中' }),
  RUNNING: goes({ list: '执行中', chat: '在做', node: '在做', edge: '执行中', desk: '执行中', card: '正在执行', output: '实时输出传输中' }),
  REVIEWING: goes({ list: '验收中', chat: '等验收', node: '验收', edge: '任务核验中', desk: '复核中', card: '验收中', output: '实时输出传输中' }),
  REWORKING: goes({ list: '返工中', chat: '在重做', node: '返工', edge: null, desk: '返工中', card: '返工中', output: '实时输出传输中' }),
  PAUSED: halted('已暂停', 'pause', '已暂停，没有新输出', '停在半路', null),
  PARTLY: halted('部分停着', 'partly', '有一部分还停着，输出可能不全', '有一部分还停着', again),
  // Not seen which ones: then it is not said for certain either.
  MAYBE_PARTLY: halted('可能部分停着', 'partly', '可能有一部分还停着，输出可能不全', '可能有一部分还停着', again),
  DONE: still({ list: '已落地', chat: '做完了', node: '完成', edge: null, desk: '已回传', card: null, output: '执行完成' }),
  ENDED: still({ list: ENDED_WORD, chat: ENDED_WORD, node: '中止', edge: null, desk: ENDED_WORD, card: null, output: `${ENDED_WORD}，没有新输出` }),
  FAILED: still({ list: '已失败', chat: '没做成', node: '出错', edge: null, desk: '执行异常', card: null, output: '执行异常结束' }),
};

export type Told = Pick<ThreadNode, 'status' | 'paused' | 'partlyPaused' | 'reworkReason'> & Partial<Pick<ThreadNode, 'latestLine'>> & { receipt?: Pick<NonNullable<ThreadNode['receipt']>, 'summary'> };

/** Whether the user ended this task, by the reason that the kernel writes then, or by its receipt (all of them stopped at once). */
export function endedByUser(t: Omit<Told, 'paused' | 'partlyPaused'>): boolean {
  return t.status === 'FAILED' && (t.reworkReason === '用户手动终止' || t.receipt?.summary === '任务已被用户手动终止');
}

/**
 * Queued, and it stays so until the user goes on with it or cancels it: whom they chose cannot work, or only somebody they
 * did not agree to could. The kernel has no field for that (`pump` in orchestrator/dispatch.rs only writes the line of the
 * task), so the beginnings of its two lines are all there is to go by; test/member-state.test.ts holds them against its source.
 */
export const ASKING_LINES = ['等待指定成员 ', '没有开始，等你确认：'] as const;
const asksUser = (t: Told) => t.status === 'PENDING' && ASKING_LINES.some((line) => t.latestLine?.startsWith(line));

export function shownStatus(t: Told): ShownStatus {
  if (endedByUser(t)) return 'ENDED';
  if (asksUser(t)) return 'ASKING';
  // Over is over: the last word about a pause may come late.
  if (!STATES[t.status]?.atWork) return t.status;
  if (t.paused) return 'PAUSED';
  if (t.partlyPaused) return t.partlyPaused.pids.length > 0 ? 'PARTLY' : 'MAYBE_PARTLY';
  return t.status;
}

export const stateNamed = (kind: ShownStatus): MemberState => ({ kind, ...STATES[kind] });
export const stateOf = (t: Told): MemberState => stateNamed(shownStatus(t));

/** The task that the kernel names for a member whose thread is not in view; null when it is at none. */
export function stateOfAgent(agent: Pick<AgentInfo, 'status' | 'currentTaskPaused' | 'currentTaskPartlyPaused'>): MemberState | null {
  if (agent.status !== 'RUNNING' && agent.status !== 'REWORKING') return null;
  return stateOf({ status: agent.status, paused: agent.currentTaskPaused, partlyPaused: agent.currentTaskPartlyPaused });
}

/** Somebody is doing it right now: not queued, not over, not paused, not even in part. */
export const isAtWork = (t: Told): boolean => stateOf(t).atWork;

export const isPaused = (t: Told): boolean => shownStatus(t) === 'PAUSED';

/** Some of its processes stand and the others go on: a pause or a resume that was done in part. */
export const isPartlyPaused = (t: Told): boolean => stateOf(t).shape === 'partly';

/** The state of those that stand in part, taken together; null when there are none. */
export function partlyAmong(threads: readonly Told[]): (MemberState & { count: number }) | null {
  const found = threads.filter(isPartlyPaused).map(shownStatus);
  return found.length ? { ...stateNamed(found.includes('MAYBE_PARTLY') ? 'MAYBE_PARTLY' : 'PARTLY'), count: found.length } : null;
}

/** How a run is halted: in part when a member of it is, else paused when nobody goes on because whoever is at it is paused. */
export function runHalt({ sessionId, runId }: { sessionId: string; runId: string }, threads: readonly ThreadNode[]): MemberState | null {
  // The kernel does not name the run of a thread: then nobody of the whole conversation may go on.
  const own = threads.filter((t) => (t.runId ? t.runId === runId : t.sessionId === sessionId));
  return partlyAmong(own) ?? (own.some(isPaused) && !own.some(isAtWork) ? stateNamed('PAUSED') : null);
}

/** Whether a member is busy. The kernel calls it RUNNING while its process is there, which a paused one's is. */
export function isAgentBusy(agent: Pick<AgentInfo, 'id' | 'status' | 'currentTaskPaused' | 'currentTaskPartlyPaused'>, threads: readonly ThreadNode[]): boolean {
  const own = threads.filter((t) => t.agentId === agent.id);
  if (own.some(isAtWork)) return true;
  const task = stateOfAgent(agent);
  if (task) return task.atWork && !own.some((t) => stateOf(t).shape);
  return agent.status === 'PLANNING' || agent.status === 'AWAITING_PLAN_APPROVAL';
}

/** 「03:07」, 「1:02:07」: how long since `since`. */
export function clockSince(since: number, now: number): string {
  const s = Math.max(0, Math.floor((now - since) / 1000));
  const two = (n: number) => String(n).padStart(2, '0');
  return `${s >= 3600 ? `${Math.floor(s / 3600)}:` : ''}${two(Math.floor(s / 60) % 60)}:${two(s % 60)}`;
}
