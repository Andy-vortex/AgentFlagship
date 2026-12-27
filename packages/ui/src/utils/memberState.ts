import type { AgentInfo, DeliveryReceipt, PlanStatus, ThreadNode, ThreadStatus } from '@agent-office/shared';
import type { DeskAction } from './deskSignals.ts';
import { stateNamed, stateOf, stateOfAgent, type MemberState, type ShownStatus } from './shownStatus.ts';

/**
 * What a member is at right now, worked out in this one place (what a single task is at: {@link stateOf}). The left rail,
 * the line over the composer, the 3D office and the roster put it into their own words; none of them decides it again
 * (test/member-state.test.ts). The user is colour-blind and acts on the sign, so the order is by what they have to know:
 *
 *   等你 > 出错 > a part stands > at work > paused > 等同事 > done, nothing to do
 */
export type MemberTone = 'working' | 'paused' | 'partly' | 'waiting' | 'waitingOthers' | 'failed' | 'done' | 'idle' | 'absent';

/** What a state is called at its sign, by whoever shows it; null: it has no sign. */
export const TONE_NAMES = {
  working: '在做', waiting: '等你', waitingOthers: '等同事', failed: '出错了',
  paused: stateNamed('PAUSED').list, partly: stateNamed('PARTLY').list, done: null, idle: null, absent: null,
} as const satisfies Record<MemberTone, string | null>;

/** Why somebody is shown like that; `tone` follows from it. */
export type Why =
  /** Waits for the user: a task that cannot start without them, a receipt, a plan. */
  | 'ask' | 'receipt' | 'approval'
  | 'failed' | 'partly' | 'paused' | 'working' | 'planning' | 'elsewhere'
  /** Waits for others: for the review, for its turn, for the team. */
  | 'reviewing' | 'queued' | 'team'
  | 'done' | 'ended' | 'idle' | 'absent';

const TONE_OF: Readonly<Record<Why, MemberTone>> = {
  ask: 'waiting', receipt: 'waiting', approval: 'waiting', failed: 'failed', partly: 'partly', paused: 'paused',
  working: 'working', planning: 'working', elsewhere: 'working', reviewing: 'waitingOthers', queued: 'waitingOthers',
  // The leader of a team at work: it does nothing itself and needs nobody but them.
  team: 'waitingOthers',
  done: 'done', ended: 'idle', idle: 'idle', absent: 'absent',
};

export interface MemberNow {
  why: Why;
  tone: MemberTone;
  /** What the sign is called: {@link TONE_NAMES}, and less certain where the kernel could not see it. */
  name: string | null;
  /** The task that this is about. */
  thread?: ThreadNode;
  action?: DeskAction;
  /** `elsewhere`, and a halt there: the task of another conversation, as far as the kernel names it. */
  away?: { title: string; state: MemberState | null };
}

const WHY_OF: Readonly<Record<ShownStatus, Why>> = {
  ASKING: 'ask', FAILED: 'failed', PARTLY: 'partly', MAYBE_PARTLY: 'partly', DISPATCHING: 'working', RUNNING: 'working', REWORKING: 'working',
  PAUSED: 'paused', REVIEWING: 'reviewing', PENDING: 'queued', DONE: 'done', ENDED: 'ended',
};
const ORDER: readonly Why[] = ['ask', 'receipt', 'failed', 'partly', 'working', 'paused', 'reviewing', 'queued', 'done', 'ended'];
const LIVE: ReadonlySet<ThreadStatus> = new Set(['PENDING', 'DISPATCHING', 'RUNNING', 'REVIEWING', 'REWORKING']);

export const isLiveThread = (t: ThreadNode) => LIVE.has(t.status);

export interface Signals {
  actions: readonly DeskAction[];
  byThread: ReadonlyMap<string, { action?: DeskAction }>;
}

const now = (why: Why, more: Partial<MemberNow> = {}): MemberNow => ({ why, tone: TONE_OF[why], name: TONE_NAMES[TONE_OF[why]], ...more });

/** What one task says about whoever has it. */
export function threadNow(thread: ThreadNode, signals?: Signals): MemberNow {
  const { kind, list } = stateOf(thread);
  const action = signals?.byThread.get(thread.id)?.action;
  const why = action?.type === 'receipt' ? 'receipt' : WHY_OF[kind];
  return now(why, { thread, ...(action ? { action } : {}), ...(kind === 'MAYBE_PARTLY' && why === 'partly' ? { name: list } : {}) });
}

/** How many of them somebody is doing right now: not queued, not handed in, not halted. */
export const countAtWork = (threads: readonly ThreadNode[]): number => threads.filter((t) => threadNow(t).tone === 'working').length;

/** The task that has to be told first. */
export function foremost(threads: readonly ThreadNode[], signals?: Signals): MemberNow | undefined {
  return threads.map((t) => threadNow(t, signals)).sort((a, b) => ORDER.indexOf(a.why) - ORDER.indexOf(b.why)
    || b.thread!.updatedAt - a.thread!.updatedAt || a.thread!.id.localeCompare(b.thread!.id))[0];
}

type Known = Pick<AgentInfo, 'id' | 'installed' | 'status'>;
export const isThere = (agent: Pick<AgentInfo, 'installed' | 'status'> | undefined): boolean => !!agent?.installed && agent.status !== 'OFFLINE';

const awaitsApproval = (leader: Pick<AgentInfo, 'status'> | undefined, planStatus?: PlanStatus) =>
  planStatus === 'AWAITING_PLAN_APPROVAL' || leader?.status === 'AWAITING_PLAN_APPROVAL';
const plans = (leader: Pick<AgentInfo, 'status'> | undefined, planStatus?: PlanStatus) => planStatus === 'PLANNING' || leader?.status === 'PLANNING';

export interface MemberQuestion {
  agent: AgentInfo | undefined;
  isLeader: boolean;
  /** Of everybody, already narrowed to the run that is looked at. */
  threads: readonly ThreadNode[];
  /** The member's own of these, when the id is not the agent's. */
  own?: readonly ThreadNode[];
  /** Everybody who is known: a task that waits for the user and is nobody's here is told by the leader. */
  agents?: readonly Known[];
  planStatus?: PlanStatus;
  signals?: Signals;
}

export function memberNow({ agent, isLeader, threads, agents, planStatus, signals, ...q }: MemberQuestion): MemberNow {
  const own = q.own ?? threads.filter((t) => t.agentId === agent?.id);
  const first = foremost(own, signals);
  if (!agent || !isThere(agent)) return now('absent', first && { thread: first.thread });
  if (first?.tone === 'waiting') return first;
  if (isLeader) {
    const action = signals?.actions.find((a) => a.type === 'approval');
    if (action || awaitsApproval(agent, planStatus)) return now('approval', { thread: first?.thread, action });
    // Whom the user chose is not there, or nobody was found: such a task has no member who could stand for it.
    const orphan = agents && foremost(threads.filter((t) => !isThere(agents.find((a) => a.id === t.agentId))), signals);
    if (orphan?.why === 'ask') return orphan;
  }
  if (first && ORDER.indexOf(first.why) <= ORDER.indexOf('paused')) return first;
  if (isLeader && plans(agent, planStatus)) return now('planning', { thread: first?.thread });
  const title = (agent.currentTaskTitle ?? '').replace(/\s+/g, ' ').trim();
  const waits = isLeader && threads.some((t) => t.agentId !== agent.id && isLiveThread(t));
  // The kernel tells of work outside the threads in view. Without its name it says less than that the team is waited for.
  if (!first && ['RUNNING', 'REWORKING', 'PLANNING'].includes(agent.status) && (title || !waits)) {
    const state = stateOfAgent(agent);
    const why = state?.shape ? WHY_OF[state.kind] : 'elsewhere';
    return now(why, { away: { title, state }, ...(state?.kind === 'MAYBE_PARTLY' ? { name: state.list } : {}) });
  }
  if (first && isLiveThread(first.thread!)) return first;
  if (waits) return now('team', { thread: first?.thread });
  return first ?? now('idle');
}

export interface RunNow extends Omit<MemberNow, 'why'> {
  why: Why | 'wrapUp';
}

/** What is told first about the whole run (the line over the composer): the same order. null: nothing goes on and nobody waits. */
export function runNow({ threads, leader, planStatus, receipt }: {
  threads: readonly ThreadNode[];
  leader?: Pick<AgentInfo, 'status'>;
  planStatus?: PlanStatus;
  receipt?: Pick<DeliveryReceipt, 'attention' | 'review' | 'execution'>;
}): RunNow | null {
  const first = foremost(threads);
  if (first?.why === 'ask') return first;
  if (awaitsApproval(leader, planStatus)) return now('approval');
  if (receipt?.attention) return now('receipt');
  if (first && threads.some(isLiveThread)) return first;
  // The run is not closed yet: a step that failed is told until it is. Else somebody will go on, but nobody is at anything: no sign says that better.
  if (planStatus === 'EXECUTING') return first?.why === 'failed' ? first : { ...now('idle'), why: 'wrapUp' };
  if (plans(leader, planStatus)) return now('planning');
  if (receipt?.review === 'waiting' && receipt.execution === 'returned') return now('reviewing');
  return null;
}
