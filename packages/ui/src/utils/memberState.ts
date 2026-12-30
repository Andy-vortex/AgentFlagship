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

/** What the leader is called while it checks what the others handed in: at work, and not on a task. */
export const ACCEPTING = '在验收';

/** Why somebody is shown like that; `tone` follows from it. */
export type Why =
  /** Waits for the user: a task that cannot start without them, a receipt, an unfinished stop, a plan, a due sentence that is not begun by itself. */
  | 'ask' | 'receipt' | 'unfinished' | 'approval' | 'held'
  /** Such a sentence of another conversation that this member leads: nothing here waits for it. */
  | 'heldAway'
  | 'failed' | 'partly' | 'paused' | 'working' | 'planning' | 'accepting' | 'elsewhere'
  /** Waits for others: for the review, for its turn, for the team. */
  | 'reviewing' | 'queued' | 'team'
  | 'done' | 'ended' | 'idle' | 'absent';

const TONE_OF: Readonly<Record<Why, MemberTone>> = {
  ask: 'waiting', receipt: 'waiting', unfinished: 'waiting', approval: 'waiting', held: 'waiting', heldAway: 'waiting', failed: 'failed', partly: 'partly', paused: 'paused',
  working: 'working', planning: 'working', accepting: 'working', elsewhere: 'working', reviewing: 'waitingOthers', queued: 'waitingOthers',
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
const ORDER: readonly Why[] = ['ask', 'receipt', 'unfinished', 'failed', 'partly', 'working', 'paused', 'reviewing', 'queued', 'done', 'ended'];
const LIVE: ReadonlySet<ThreadStatus> = new Set(['PENDING', 'DISPATCHING', 'RUNNING', 'REVIEWING', 'REWORKING']);

export const isLiveThread = (t: ThreadNode) => LIVE.has(t.status);

export interface Signals {
  actions: readonly DeskAction[];
  byThread: ReadonlyMap<string, { action?: DeskAction }>;
  /** The runs whose work is all handed in and is being checked by the leader: {@link beingAccepted}. */
  accepting: ReadonlySet<string>;
}

/**
 * All of the run is handed in and it is not over: the kernel prepares the check, checks, or merges. A run without a plan has
 * no tasks to count as handed in: there only the reason tells it.
 */
export const beingAccepted = (receipt: Pick<DeliveryReceipt, 'review' | 'execution' | 'reason'>): boolean =>
  receipt.review === 'waiting' && (receipt.execution === 'returned' || receipt.reason === 'RETURNED');

const now = (why: Why, more: Partial<MemberNow> = {}): MemberNow => ({ why, tone: TONE_OF[why], name: TONE_NAMES[TONE_OF[why]], ...more });

/**
 * What one task says about whoever has it. `signals` has to be given: a task whose receipt waits for the user is 等你, and
 * whoever forgets that says 做完了 beside it. null, written out: only the task itself is asked for.
 */
export function threadNow(thread: ThreadNode, signals: Signals | null): MemberNow {
  const { kind, list } = stateOf(thread);
  const action = signals?.byThread.get(thread.id)?.action;
  const base = WHY_OF[kind];
  const why: Why = action?.type === 'receipt' ? 'receipt' : base === 'done' && thread.receipt?.unfinished ? 'unfinished' : base;
  return now(why, { thread, ...(action ? { action } : {}), ...(kind === 'MAYBE_PARTLY' && why === 'partly' ? { name: list } : {}) });
}

/** How many of them somebody is doing right now: not queued, not handed in, not halted. */
export const countAtWork = (threads: readonly ThreadNode[], signals: Signals | null): number => threads.filter((t) => threadNow(t, signals).tone === 'working').length;

/** The task that has to be told first. */
export function foremost(threads: readonly ThreadNode[], signals: Signals | null): MemberNow | undefined {
  return threads.map((t) => threadNow(t, signals)).sort((a, b) => ORDER.indexOf(a.why) - ORDER.indexOf(b.why)
    || b.thread!.updatedAt - a.thread!.updatedAt || a.thread!.id.localeCompare(b.thread!.id))[0];
}

type Known = Pick<AgentInfo, 'id' | 'installed' | 'status'>;
export const isThere = (agent: Pick<AgentInfo, 'installed' | 'status'> | undefined): boolean => !!agent?.installed && agent.status !== 'OFFLINE';

// Where the conversation is: its own status says so. The kernel puts the same words on the leader and does not take them back
// when the plan is approved and carried out, so there they are asked for only while the conversation's status is not known.
/** The card that waits for the user here, or that one does; a plan is told before a due sentence, as the kernel does it (`waits_for`). */
function cardWaits(leader: Pick<AgentInfo, 'status'> | undefined, planStatus: PlanStatus | undefined, signals: Pick<Signals, 'actions'> | null): Partial<MemberNow> & { why: Why } | null {
  const cards = (signals?.actions ?? []).filter((a) => a.type === 'approval');
  const action = cards.find((a) => !a.held) ?? cards[0];
  if (action) return { why: action.held ? 'held' : 'approval', action };
  const at = planStatus ?? leader?.status;
  return at === 'AWAITING_PLAN_APPROVAL' ? { why: 'approval' } : at === 'AWAITING_TURN_START' ? { why: 'held' } : null;
}
const plans = (leader: Pick<AgentInfo, 'status'> | undefined, planStatus: PlanStatus | undefined) => (planStatus ?? leader?.status) === 'PLANNING';

export interface MemberQuestion {
  agent: AgentInfo | undefined;
  isLeader: boolean;
  /** Of everybody, in the newest run: what somebody is at now is never told by an older one ({@link memberThen}). */
  threads: readonly ThreadNode[];
  /** The member's own of these, when the id is not the agent's. */
  own?: readonly ThreadNode[];
  /** Everybody who is known: a task that waits for the user and is nobody's here is told by the leader. */
  agents?: readonly Known[];
  /** Of the conversation; undefined, written out: not known. */
  planStatus: PlanStatus | undefined;
  signals: Signals | null;
}

export function memberNow({ agent, isLeader, threads, agents, planStatus, signals, ...q }: MemberQuestion): MemberNow {
  const own = q.own ?? threads.filter((t) => t.agentId === agent?.id);
  const first = foremost(own, signals);
  if (!agent || !isThere(agent)) return now('absent', first && { thread: first.thread });
  if (first?.tone === 'waiting') return first;
  if (isLeader) {
    const card = cardWaits(agent, planStatus, signals);
    if (card) return now(card.why, { thread: first?.thread, action: card.action });
    // Whom the user chose is not there, or nobody was found: such a task has no member who could stand for it.
    const orphan = agents && foremost(threads.filter((t) => !isThere(agents.find((a) => a.id === t.agentId))), signals);
    if (orphan?.why === 'ask') return orphan;
  }
  if (first && ORDER.indexOf(first.why) <= ORDER.indexOf('paused')) return first;
  if (isLeader && plans(agent, planStatus)) return now('planning', { thread: first?.thread });
  if (isLeader && threads.some((t) => t.runId && signals?.accepting.has(t.runId))) return now('accepting', { thread: first?.thread, name: ACCEPTING });
  // This one the kernel does take back, and it puts it only on whoever has nothing else to do.
  if (isLeader && agent.status === 'AWAITING_TURN_START') return now('heldAway');
  const title = (agent.currentTaskTitle ?? '').replace(/\s+/g, ' ').trim();
  const waits = isLeader && threads.some((t) => t.agentId !== agent.id && isLiveThread(t));
  // The kernel tells of work outside the threads in view. Without its name it says less than that the team is waited for.
  // PLANNING does not tell of any: it stays on whoever has planned, long after that.
  if (!first && ['RUNNING', 'REWORKING'].includes(agent.status) && (title || !waits)) {
    const state = stateOfAgent(agent);
    const why = state?.shape ? WHY_OF[state.kind] : 'elsewhere';
    return now(why, { away: { title, state }, ...(state?.kind === 'MAYBE_PARTLY' ? { name: state.list } : {}) });
  }
  if (first && isLiveThread(first.thread!)) return first;
  if (waits) return now('team', { thread: first?.thread });
  return first ?? now('idle');
}

/**
 * What became of a member in a run that is not the newest: only by the tasks of that run and by its receipt, never by where
 * the conversation or the member is now. Whoever shows it says that it was then (components/PastRound.tsx).
 */
export function memberThen(agentId: string | undefined, threads: readonly ThreadNode[], signals: Signals | null): MemberNow {
  return foremost(threads.filter((t) => t.agentId === agentId), signals)
    ?? threads.map((t) => threadNow(t, signals)).find((n) => n.why === 'receipt') ?? now('idle');
}

export interface RunNow extends Omit<MemberNow, 'why'> {
  why: Why | 'wrapUp';
}

/** What is told first about the whole run (the line over the composer): the same order. null: nothing goes on and nobody waits. */
export function runNow({ threads, leader, planStatus, receipt, signals }: {
  threads: readonly ThreadNode[];
  leader?: Pick<AgentInfo, 'status'>;
  planStatus: PlanStatus | undefined;
  receipt: Pick<DeliveryReceipt, 'attention' | 'review' | 'execution' | 'reason'> | undefined;
  signals: Pick<Signals, 'actions'> | null;
}): RunNow | null {
  // The receipt is told of the run and not of one of its tasks, so it is not asked for there.
  const first = foremost(threads, null);
  if (first?.why === 'ask') return first;
  const card = cardWaits(leader, planStatus, signals);
  if (card) return now(card.why);
  if (receipt?.attention) return now('receipt');
  if (first && threads.some(isLiveThread)) return first;
  if (receipt && beingAccepted(receipt)) return now('reviewing');
  // The run is not closed yet: a step that failed is told until it is. Else somebody will go on, but nobody is at anything: no sign says that better.
  if (planStatus === 'EXECUTING') return first?.why === 'failed' ? first : { ...now('idle'), why: 'wrapUp' };
  if (plans(leader, planStatus)) return now('planning');
  return null;
}
