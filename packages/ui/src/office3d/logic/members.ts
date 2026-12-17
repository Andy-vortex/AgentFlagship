// Member state -> what the person in the office is doing. Pure; runs under node --test.
// Built only from data the 2D view already uses (agents, session threads, deskSignals, plan status),
// so a person is never shown doing something that is not happening.
import type { AgentInfo, PlanStatus, ThreadNode } from '@agent-office/shared';
import type { DeskAction } from '../../utils/deskSignals.ts';

/** What a person is doing. `offline` = the kernel connection is down, so the state is an old snapshot. */
export type Activity = 'working' | 'waitingUser' | 'waitingColleague' | 'resting' | 'absent' | 'offline';

export interface DeskSignalsLike {
  actions: DeskAction[];
  byThread: Map<string, { label: string; action?: DeskAction }>;
}

export interface MemberInput {
  agents: AgentInfo[];
  /** Threads of the active session, already narrowed to the run the user is looking at. */
  threads: ThreadNode[];
  supervisorAgentId?: string;
  planStatus: PlanStatus;
  signals: DeskSignalsLike;
  connected: boolean;
}

export interface OfficeMember {
  /** Agent id; also the key of the person in the scene. */
  id: string;
  /** Name used for @mentions (agent.name, as the 2D view and the roster use). */
  mentionName: string;
  /** The real tool, always visible next to the display name. */
  toolName: string;
  kind?: 'cli' | 'api';
  isSupervisor: boolean;
  activity: Activity;
  /** Short line the person "says" under the name tag; null when there is no trustworthy text. */
  line: string | null;
  /** One sentence for the card. */
  doing: string;
  /** Latest output line of the thread, shown small in the card while working. */
  detail: string | null;
  /** Thread whose process 「看过程」 opens. */
  threadId?: string;
  /** Pending item that needs the user (approval, receipt, failed thread). */
  action?: DeskAction;
}

const WORKING: ReadonlySet<ThreadNode['status']> = new Set(['DISPATCHING', 'RUNNING', 'REVIEWING', 'REWORKING']);
const ACTIVE: ReadonlySet<ThreadNode['status']> = new Set(['PENDING', 'DISPATCHING', 'RUNNING', 'REVIEWING', 'REWORKING']);

const STATUS_WORD: Partial<Record<ThreadNode['status'], string>> = {
  DISPATCHING: '刚接手', RUNNING: '正在做', REVIEWING: '正在复核', REWORKING: '正在返工',
};

/** Labels shown on the card chip and in the plain list; one word each. */
export const ACTIVITY_LABEL: Record<Activity, string> = {
  working: '在做', waitingUser: '等你', waitingColleague: '等同事', resting: '歇着', absent: '不在', offline: '离线',
};

const quote = (title: string) => `「${trimmed(title) ?? '这一步'}」`;

function trimmed(text: string | undefined | null): string | null {
  const t = (text ?? '').replace(/\s+/g, ' ').trim();
  return t ? t : null;
}

/** Picks the thread that best describes a member right now: needs the user > working > queued > newest. */
function primaryThread(own: ThreadNode[], signals: DeskSignalsLike): ThreadNode | undefined {
  const rank = (t: ThreadNode) => {
    if (signals.byThread.get(t.id)?.action) return 0;
    if (WORKING.has(t.status)) return 1;
    if (t.status === 'PENDING') return 2;
    return 3;
  };
  return [...own].sort((a, b) => rank(a) - rank(b) || b.updatedAt - a.updatedAt || a.id.localeCompare(b.id))[0];
}

function userActionLine(action: DeskAction): string {
  if (action.type === 'approval') return '方案等你确认';
  if (action.type === 'thread') return `${action.label}，等你看看`;
  return `${action.label}，等你处理`;
}

/**
 * Members of the office, supervisor first, then by agent id (stable desk order).
 * A member is an installed agent, or any agent that has threads in the current view.
 * Agents that are neither are not part of this office at all. An agent with threads whose
 * tool is no longer available is `absent`: listed, but not in the room.
 */
export function deriveMembers(input: MemberInput): OfficeMember[] {
  const { agents, threads, supervisorAgentId, planStatus, signals, connected } = input;
  const byAgent = new Map<string, ThreadNode[]>();
  for (const t of threads) {
    const list = byAgent.get(t.agentId);
    if (list) list.push(t);
    else byAgent.set(t.agentId, [t]);
  }
  const known = new Map(agents.map(a => [a.id, a]));
  const ids = new Set<string>();
  for (const a of agents) if (a.installed) ids.add(a.id);
  for (const id of byAgent.keys()) ids.add(id);

  const supervisorId = supervisorAgentId ?? agents.find(a => a.isSupervisor)?.id;
  const approval = signals.actions.find(a => a.type === 'approval');
  const members: OfficeMember[] = [];

  for (const id of ids) {
    const agent = known.get(id);
    const own = byAgent.get(id) ?? [];
    const isSupervisor = id === supervisorId;
    const base = {
      id,
      mentionName: agent?.name ?? own[0]?.agentName ?? id,
      toolName: agent?.displayName ?? own[0]?.agentName ?? id,
      kind: agent?.kind,
      isSupervisor,
    };
    const thread = primaryThread(own, signals);
    const available = Boolean(agent?.installed) && agent?.status !== 'OFFLINE';

    if (!available) {
      members.push({ ...base, activity: 'absent', line: null, doing: '这位成员现在不可用', detail: null, threadId: thread?.id });
      continue;
    }
    if (!connected) {
      members.push({ ...base, activity: 'offline', line: null, doing: '和内核的连接断了，这里是断开前的样子', detail: null, threadId: thread?.id });
      continue;
    }

    const signal = thread ? signals.byThread.get(thread.id) : undefined;
    if (signal?.action && thread) {
      members.push({ ...base, activity: 'waitingUser', line: userActionLine(signal.action),
        doing: `${quote(thread.title)}${signal.action.label}，需要你处理`, detail: null, threadId: thread.id, action: signal.action });
      continue;
    }
    if (isSupervisor && approval) {
      members.push({ ...base, activity: 'waitingUser', line: userActionLine(approval),
        doing: `方案写好了，等你确认：${quote(approval.detail)}`, detail: null, threadId: thread?.id, action: approval });
      continue;
    }
    if (thread && WORKING.has(thread.status)) {
      members.push({ ...base, activity: 'working', line: trimmed(thread.title),
        doing: `${STATUS_WORD[thread.status] ?? '正在做'}${quote(thread.title)}`, detail: trimmed(thread.latestLine), threadId: thread.id });
      continue;
    }
    if (isSupervisor && planStatus === 'PLANNING') {
      members.push({ ...base, activity: 'working', line: '在想方案', doing: '正在想方案', detail: null, threadId: thread?.id });
      continue;
    }
    if (!thread && agent?.status === 'RUNNING' && trimmed(agent.currentTaskTitle)) {
      // Runtime overlay from the kernel for work outside the threads in view.
      const title = trimmed(agent.currentTaskTitle)!;
      members.push({ ...base, activity: 'working', line: title, doing: `正在做${quote(title)}`, detail: null });
      continue;
    }
    if (thread?.status === 'PENDING') {
      const busy = threads.filter(t => t.agentId !== id && t.runId === thread.runId && t.status !== 'PENDING' && ACTIVE.has(t.status));
      const others = [...new Set(busy.map(t => known.get(t.agentId)?.displayName ?? t.agentName))];
      const line = others.length === 1 ? `等 ${others[0]} 做完` : '排队中';
      members.push({ ...base, activity: 'waitingColleague', line,
        doing: `${quote(thread.title)}排在后面，${others.length === 1 ? `等 ${others[0]} 做完再开始` : '等前面的做完再开始'}`, detail: null, threadId: thread.id });
      continue;
    }
    if (isSupervisor && planStatus === 'EXECUTING' && threads.some(t => t.agentId !== id && ACTIVE.has(t.status))) {
      members.push({ ...base, activity: 'waitingColleague', line: '等大家做完', doing: '方案在执行，等大家做完再验收', detail: null, threadId: thread?.id });
      continue;
    }
    const finished = own.some(t => t.status === 'DONE');
    members.push({ ...base, activity: 'resting', line: finished ? '做完了，歇着' : '歇着',
      doing: finished && thread ? `${quote(thread.title)}做完了，手上没有别的活` : '手上没有活', detail: null, threadId: thread?.id });
  }

  return members.sort((a, b) => Number(b.isSupervisor) - Number(a.isSupervisor) || a.id.localeCompare(b.id));
}

/** Sentence for a screen reader: who is where. */
export function describeRoom(members: OfficeMember[]): string {
  const present = members.filter(m => m.activity !== 'absent');
  if (present.length === 0) return '办公室里现在没有人。';
  const parts = present.map(m => `${m.toolName}${ACTIVITY_LABEL[m.activity]}`);
  return `办公室里有 ${present.length} 位成员：${parts.join('，')}。`;
}
