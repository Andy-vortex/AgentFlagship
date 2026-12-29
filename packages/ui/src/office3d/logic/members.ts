// Member state -> what the person in the office is doing. Pure; runs under node --test.
// Built only from data the 2D view already uses (agents, session threads, deskSignals, plan status),
// so a person is never shown doing something that is not happening.
import type { AgentInfo, PlanStatus, ThreadNode } from '@agent-office/shared';
import type { DeskAction } from '../../utils/deskSignals.ts';
import { stateNamed, stateOf, stateOfAgent, type HaltShape, type MemberState } from '../../utils/shownStatus.ts';
import { leaderAwaitsTeam } from '../../utils/teamVoice.ts';
import type { ZoneId } from './officePlan.ts';

/** At a task that does not simply go on: paused, or only a part of it. */
export type Halt = 'paused' | 'partly';

const HALT_OF_SHAPE: Readonly<Record<HaltShape, Halt>> = { pause: 'paused', partly: 'partly' };
export const isHalted = (activity: Activity): activity is Halt => activity === 'paused' || activity === 'partly';

/** What a person is doing. `offline` = the kernel connection is down, so the state is an old snapshot. */
export type Activity = 'working' | Halt | 'waitingUser' | 'waitingColleague' | 'resting' | 'absent' | 'offline';

/**
 * A finer step inside an activity, only where existing data says so. Layout, lists and tests keep
 * using the six activities; a phase refines how the state is named, where the person goes and what
 * colour the desk screen has.
 *
 * | phase       | activity     | from (existing data only)                                                         |
 * |-------------|--------------|-----------------------------------------------------------------------------------|
 * | `reviewing` | working      | the member's primary thread has `status === 'REVIEWING'` and no desk action        |
 * | `reworking` | working      | the member's primary thread has `status === 'REWORKING'` and no desk action        |
 * | `failed`    | waitingUser  | the desk action on the primary thread is `type === 'thread'`, i.e. deskSignals saw  |
 * |             |              | that thread with `status === 'FAILED'` (deskSignals makes a `thread` action only then) |
 *
 * Not refined (no phase): a REVIEWING/REWORKING thread that also carries a receipt action (the receipt
 * waits for the user and wins, as before); the kernel overlay `agent.status === 'REWORKING'` without a
 * thread in view; the supervisor while a batch is being accepted. The thread carries no rework count
 * (world rulings §26), so the label never says how many times.
 */
export type Phase = 'reviewing' | 'reworking' | 'failed';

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
  /** Finer step of `activity`, see {@link Phase}; absent when the data says nothing finer. */
  phase?: Phase;
  /** `partly` only: the kernel could not see which processes stand, so it is not said for certain. */
  unseen?: true;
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
  /** Title of the thread the line is about (trimmed), when there is one; for speech bubbles (logic/bubbles.ts). */
  taskTitle?: string;
  /** Display name of the one colleague this member waits for (the 「等 X 做完」 line). */
  waitingFor?: string;
  /** Agent id of that colleague, when exactly one agent is meant (logic/handoff.ts: who brings the folder). */
  waitingForId?: string;
  /** Ids of the member's finished (DONE) threads in view; absent when there are none (logic/gestureCues.ts). */
  doneThreads?: readonly string[];
  /** The supervisor sits in on a review (design 2.2): somebody is being reviewed and the supervisor has nothing of its own. */
  joinsReview?: true;
  /** The supervisor is writing the plan (planStatus PLANNING). */
  planning?: true;
}

const ACTIVE: ReadonlySet<ThreadNode['status']> = new Set(['PENDING', 'DISPATCHING', 'RUNNING', 'REVIEWING', 'REWORKING']);

const PHASE_OF_THREAD: Partial<Record<ThreadNode['status'], Phase>> = { REVIEWING: 'reviewing', REWORKING: 'reworking' };

const STATUS_WORD: Partial<Record<ThreadNode['status'], string>> = {
  DISPATCHING: '刚接手', RUNNING: '正在做', REWORKING: '正在返工',
};

/** Labels shown on the card chip and in the plain list; one word each. */
export const ACTIVITY_LABEL: Record<Activity, string> = {
  working: '在做', paused: stateNamed('PAUSED').list, partly: stateNamed('PARTLY').list, waitingUser: '等你', waitingColleague: '等同事', resting: '歇着', absent: '不在', offline: '离线',
};

/** Label of a phase; replaces the activity label wherever a member's state is named. */
export const PHASE_LABEL: Record<Phase, string> = {
  reviewing: '验收中', reworking: '返工中', failed: '出错了',
};

/** One state key per member: the phase when there is one, else the activity. */
export type StatusKey = Activity | Phase;

/** Icon of a state, named after what it shows; the DOM maps it to a drawn icon. Never the only signal. */
export type StatusIcon = 'keyboard' | 'hourglass' | 'ellipsis' | 'coffee' | 'door' | 'unplugged' | 'search' | 'repeat' | 'alert' | HaltShape;

export const STATUS_ICON: Record<StatusKey, StatusIcon> = {
  working: 'keyboard', paused: 'pause', partly: 'partly', waitingUser: 'hourglass', waitingColleague: 'ellipsis', resting: 'coffee', absent: 'door',
  offline: 'unplugged', reviewing: 'search', reworking: 'repeat', failed: 'alert',
};

export interface MemberStatus {
  key: StatusKey;
  icon: StatusIcon;
  /** The one word used on the name tag, the card, the keyboard list, the fallback list and the roster. */
  label: string;
  /** The state needs the user (drawn in the waiting colour, together with icon and word). */
  wait: boolean;
}

/** The single source of the words and icon for a member's state; every view calls this. */
export function memberStatus(m: Pick<OfficeMember, 'activity' | 'phase' | 'unseen'>): MemberStatus {
  const key: StatusKey = m.phase ?? m.activity;
  return {
    key,
    icon: STATUS_ICON[key],
    label: m.phase ? PHASE_LABEL[m.phase] : m.unseen ? stateNamed('MAYBE_PARTLY').list : ACTIVITY_LABEL[m.activity],
    wait: m.activity === 'waitingUser',
  };
}

/**
 * Area of the office a member belongs in, named as the layout names its zones (logic/officePlan.ts,
 * the camera's zone keys 1–5). `none` = not in the room. The layout decides the seat and falls back to
 * the desk when the area is locked (meeting without the hall) or full. Members never go to `shop`.
 */
export type OfficeZone = ZoneId | 'none';

export function zoneFor(m: Pick<OfficeMember, 'activity' | 'phase' | 'joinsReview'>): OfficeZone {
  if (m.activity === 'absent') return 'none';
  if (m.activity === 'waitingUser') return 'board'; // includes `failed`
  if (m.phase === 'reviewing' || m.joinsReview) return 'meeting';
  if (m.activity === 'resting') return 'lounge';
  return 'desks'; // working, reworking, waitingColleague, offline (offline people stay where they sat)
}

/**
 * `zoneFor` as the layout's `zoneOf`. The layout leaves absent members out before it asks for a zone
 * (planOffice: "Absent members are not placed"), so `none` never reaches it; should it ever, the
 * member is kept at their desk like every other place the layout cannot give.
 */
export function memberZoneOf(m: Pick<OfficeMember, 'activity' | 'phase' | 'joinsReview'>): ZoneId {
  const zone = zoneFor(m);
  return zone === 'none' ? 'desks' : zone;
}

/**
 * Colour of the member's desk screen. Output only: the instanced renderer (block B3) maps it to light.
 * `brand` = lit in the member's brand colour; `dim` = lit low; `off` = black.
 */
export type ScreenTone = 'off' | 'brand' | 'dim' | 'blue' | 'amber' | 'red';

export function screenToneFor(m: Pick<OfficeMember, 'activity' | 'phase'>): ScreenTone {
  // Disconnected or gone: the screen is dark whatever step the member stopped at (the name tag still
  // says 验收中 / 返工中 / 出错了).
  if (m.activity === 'offline' || m.activity === 'absent') return 'off';
  if (m.phase === 'failed') return 'red';
  if (m.phase === 'reviewing') return 'blue';
  if (m.phase === 'reworking') return 'amber';
  if (m.activity === 'working') return 'brand';
  if (isHalted(m.activity) || m.activity === 'waitingUser' || m.activity === 'waitingColleague') return 'dim';
  return 'off'; // resting, offline, absent
}

const quote = (title: string) => `「${trimmed(title) ?? '这一步'}」`;

function trimmed(text: string | undefined | null): string | null {
  const t = (text ?? '').replace(/\s+/g, ' ').trim();
  return t ? t : null;
}

/** Picks the thread that best describes a member right now: needs the user > stands in part > working > paused > queued > newest. */
function primaryThread(own: ThreadNode[], signals: DeskSignalsLike): ThreadNode | undefined {
  const rank = (t: ThreadNode) => {
    if (signals.byThread.get(t.id)?.action) return 0;
    const { shape, atWork } = stateOf(t);
    if (shape) return shape === 'partly' ? 1 : 3;
    if (atWork) return 2;
    if (t.status === 'PENDING') return 4;
    return 5;
  };
  return [...own].sort((a, b) => rank(a) - rank(b) || b.updatedAt - a.updatedAt || a.id.localeCompare(b.id))[0];
}

function userActionLine(action: DeskAction): string {
  if (action.type === 'approval') return action.held ? '有句话等你开始' : '方案等你确认';
  if (action.type === 'thread') return `${action.label}，等你看看`;
  return `${action.label}，等你处理`;
}

/** How somebody is shown whose task is halted, or null when it is not. */
function haltedAt(state: MemberState | null, title: string): Pick<OfficeMember, 'activity' | 'unseen' | 'line' | 'doing' | 'detail' | 'taskTitle'> | null {
  if (!state?.shape) return null;
  const taskTitle = trimmed(title);
  return { activity: HALT_OF_SHAPE[state.shape], ...(state.kind === 'MAYBE_PARTLY' ? { unseen: true as const } : {}), line: state.remedy ?? taskTitle, doing: `${quote(title)}${state.stuck}，${state.remedy ? `${state.remedy}让它全部继续` : '恢复后接着做'}`,
    detail: null, ...(taskTitle ? { taskTitle } : {}) };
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
    const done = own.filter(t => t.status === 'DONE').map(t => t.id);
    const base = {
      id,
      mentionName: agent?.name ?? own[0]?.agentName ?? id,
      toolName: agent?.displayName ?? own[0]?.agentName ?? id,
      kind: agent?.kind,
      isSupervisor,
      ...(done.length > 0 ? { doneThreads: done } : {}),
    };
    const thread = primaryThread(own, signals);
    const available = Boolean(agent?.installed) && agent?.status !== 'OFFLINE';

    if (!available) {
      members.push({ ...base, activity: 'absent', line: null, doing: '这位成员现在不可用', detail: null, threadId: thread?.id });
      continue;
    }
    if (!connected) {
      members.push({ ...base, activity: 'offline', line: null, doing: '和本地服务的连接断了，这里是断开前的样子', detail: null, threadId: thread?.id });
      continue;
    }

    const signal = thread ? signals.byThread.get(thread.id) : undefined;
    if (signal?.action && thread) {
      const taskTitle = trimmed(thread.title);
      members.push({ ...base, activity: 'waitingUser', ...(signal.action.type === 'thread' ? { phase: 'failed' as const } : {}),
        line: userActionLine(signal.action),
        doing: `${quote(thread.title)}${signal.action.label}，需要你处理`, detail: null, threadId: thread.id, action: signal.action,
        ...(taskTitle ? { taskTitle } : {}) });
      continue;
    }
    if (isSupervisor && approval) {
      members.push({ ...base, activity: 'waitingUser', line: userActionLine(approval),
        doing: approval.held ? `定时的这句话没有自动开始，等你点：${quote(approval.detail)}` : `方案写好了，等你确认：${quote(approval.detail)}`, detail: null, threadId: thread?.id, action: approval });
      continue;
    }
    const halted = thread && haltedAt(stateOf(thread), thread.title);
    if (halted) {
      members.push({ ...base, ...halted, threadId: thread.id });
      continue;
    }
    if (thread && stateOf(thread).atWork) {
      const phase = PHASE_OF_THREAD[thread.status];
      const taskTitle = trimmed(thread.title);
      members.push({ ...base, activity: 'working', ...(phase ? { phase } : {}), line: taskTitle,
        doing: thread.status === 'REVIEWING' ? `${quote(thread.title)}做完了，在验收`
          : `${STATUS_WORD[thread.status] ?? '正在做'}${quote(thread.title)}`,
        detail: trimmed(thread.latestLine), threadId: thread.id,
        ...(taskTitle ? { taskTitle } : {}) });
      continue;
    }
    if (isSupervisor && planStatus === 'PLANNING') {
      members.push({ ...base, activity: 'working', line: '在想方案', doing: '正在想方案', detail: null, threadId: thread?.id, planning: true });
      continue;
    }
    if (!thread && agent?.status === 'RUNNING' && trimmed(agent.currentTaskTitle)) {
      // Runtime overlay from the kernel for work outside the threads in view.
      const title = trimmed(agent.currentTaskTitle)!;
      const away = haltedAt(stateOfAgent(agent), title);
      if (away) {
        members.push({ ...base, ...away });
        continue;
      }
      members.push({ ...base, activity: 'working', line: title, doing: `正在做${quote(title)}`, detail: null, taskTitle: title });
      continue;
    }
    if (thread?.status === 'PENDING') {
      const busy = threads.filter(t => t.agentId !== id && t.runId === thread.runId && t.status !== 'PENDING' && ACTIVE.has(t.status));
      const others = [...new Set(busy.map(t => known.get(t.agentId)?.displayName ?? t.agentName))];
      const busyIds = [...new Set(busy.map(t => t.agentId))];
      const line = others.length === 1 ? `等 ${others[0]} 做完` : '排队中';
      const taskTitle = trimmed(thread.title);
      members.push({ ...base, activity: 'waitingColleague', line,
        doing: `${quote(thread.title)}排在后面，${others.length === 1 ? `等 ${others[0]} 做完再开始` : '等前面的做完再开始'}`, detail: null, threadId: thread.id,
        ...(taskTitle ? { taskTitle } : {}),
        ...(others.length === 1 ? { waitingFor: others[0], ...(busyIds.length === 1 ? { waitingForId: busyIds[0] } : {}) } : {}) });
      continue;
    }
    // Same rule as the roster (utils/teamVoice.ts memberPresence): others still have work, the supervisor none.
    // It used to also need planStatus EXECUTING, so the roster said 「在等大家交差」 while the tag said 歇着.
    if (isSupervisor && leaderAwaitsTeam(id, threads)) {
      members.push({ ...base, activity: 'waitingColleague', line: '等大家做完', doing: '方案在执行，等大家做完再验收', detail: null, threadId: thread?.id });
      continue;
    }
    const finished = own.some(t => t.status === 'DONE');
    if (finished && thread?.receipt?.unfinished) {
      members.push({ ...base, activity: 'resting', line: '可能没做完', doing: `${quote(thread.title)}可能没做完，账号的用量或付款有问题`, detail: null, threadId: thread.id });
      continue;
    }
    // The line never repeats the state word next to it (歇着): only what it adds.
    members.push({ ...base, activity: 'resting', line: finished ? '做完了' : null,
      doing: finished && thread ? `${quote(thread.title)}做完了，手上没有别的活` : '手上没有活', detail: null, threadId: thread?.id });
  }

  // Design 2.2 (P2): while somebody's work is in review, a supervisor with nothing of its own (resting or waiting
  // for the team, not planning) sits in on it at the meeting table. Only where the data says so.
  const sup = members.findIndex(m => m.isSupervisor);
  if (sup >= 0 && (members[sup].activity === 'resting' || members[sup].activity === 'waitingColleague') && !members[sup].planning
    && members.some(m => !m.isSupervisor && m.phase === 'reviewing')) {
    members[sup] = { ...members[sup], joinsReview: true };
  }
  return members.sort((a, b) => Number(b.isSupervisor) - Number(a.isSupervisor) || a.id.localeCompare(b.id));
}

/**
 * The line shown next to the state word, without repeating it: null when the line is only that word, and the
 * word cut off when the line starts or ends with it (「做完了，歇着」 beside 歇着 is 「做完了」).
 */
export function lineBesideStatus(m: Pick<OfficeMember, 'activity' | 'phase' | 'unseen' | 'line'>): string | null {
  const line = trimmed(m.line);
  if (!line) return null;
  const word = memberStatus(m).label;
  if (line === word) return null;
  for (const sep of ['，', ',', ' ', '·']) {
    if (line.endsWith(sep + word)) return trimmed(line.slice(0, -(sep.length + word.length)));
    if (line.startsWith(word + sep)) return trimmed(line.slice(word.length + sep.length));
  }
  return line;
}

/** Sentence for a screen reader: who is where. */
export function describeRoom(members: OfficeMember[]): string {
  const present = members.filter(m => m.activity !== 'absent');
  if (present.length === 0) return '办公室里现在没有人。';
  const parts = present.map(m => `${m.toolName}${memberStatus(m).label}`);
  return `办公室里有 ${present.length} 位成员：${parts.join('，')}。`;
}

/** What the screen reader last said about each member: name and state label, by member id. */
export type StatusSnapshot = ReadonlyMap<string, { name: string; label: string }>;

export function statusSnapshot(members: readonly OfficeMember[]): Map<string, { name: string; label: string }> {
  return new Map(members.filter(m => m.activity !== 'absent').map(m => [m.id, { name: m.toolName, label: memberStatus(m).label }]));
}

/**
 * Sentence for a screen reader about what changed between two snapshots, or '' when nothing did.
 * Members that changed to the same state are named together, so a dropped connection is one phrase
 * and not one per person. A state that changed and came back between the two snapshots says nothing.
 */
export function describeChanges(before: StatusSnapshot, after: StatusSnapshot): string {
  const groups = new Map<string, string[]>();
  const add = (label: string, name: string) => {
    const g = groups.get(label);
    if (g) g.push(name);
    else groups.set(label, [name]);
  };
  for (const [id, now] of after) {
    if (before.get(id)?.label !== now.label) add(now.label, now.name);
  }
  const left: string[] = [];
  for (const [id, was] of before) if (!after.has(id)) left.push(was.name);
  const parts = [...groups].map(([label, names]) => `${names.join('、')}：${label}`);
  if (left.length) parts.push(`${left.join('、')}离开了办公室`);
  return parts.length ? `${parts.join('；')}。` : '';
}
