// Member state -> what the person in the office is doing. Pure; runs under node --test.
// Built only from data the 2D view already uses (agents, session threads, deskSignals, plan status),
// so a person is never shown doing something that is not happening.
import type { AgentInfo, PlanStatus, ThreadNode } from '@agent-office/shared';
import type { DeskAction } from '../../utils/deskSignals.ts';
import { unplaced } from '../../utils/threadBatches.ts';
import { ACCEPTING, TONE_NAMES, isLiveThread, memberNow, type MemberNow } from '../../utils/memberState.ts';
import { stateNamed, stateOf, type HaltShape } from '../../utils/shownStatus.ts';
import type { ZoneId } from './officePlan.ts';

/** At a task that does not simply go on: paused, or only a part of it. */
export type Halt = 'paused' | 'partly';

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
 * | `accepting` | working      | `memberNow` says `accepting`: the supervisor checks what a whole batch handed in    |
 * | `failed`    | waitingUser  | `memberNow` says `failed`: nothing waits for the user, and one of its tasks failed |
 *
 * Not refined (no phase): a REVIEWING/REWORKING thread that also carries a receipt action (the receipt
 * waits for the user and wins, as before); the kernel overlay `agent.status === 'REWORKING'` without a
 * thread in view. The thread carries no rework count
 * (world rulings §26), so the label never says how many times.
 */
export type Phase = 'reviewing' | 'accepting' | 'reworking' | 'failed';

export interface DeskSignalsLike {
  actions: DeskAction[];
  byThread: Map<string, { label: string; action?: DeskAction }>;
  accepting: ReadonlySet<string>;
}

export interface MemberInput {
  agents: AgentInfo[];
  /** Threads of the newest run of the active session, whichever run the user has chosen to look at. */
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
  /** What all of this was made from, the same for every view (utils/memberState.ts); absent for the stand-ins of pictures. */
  now?: MemberNow;
}

const PHASE_OF_THREAD: Partial<Record<ThreadNode['status'], Phase>> = { REVIEWING: 'reviewing', REWORKING: 'reworking' };

const STATUS_WORD: Partial<Record<ThreadNode['status'], string>> = {
  DISPATCHING: '刚接手', RUNNING: '正在做', REWORKING: '正在返工',
};

/** Labels shown on the card chip and in the plain list; one word each. */
export const ACTIVITY_LABEL: Record<Activity, string> = {
  working: TONE_NAMES.working, paused: stateNamed('PAUSED').list, partly: stateNamed('PARTLY').list, waitingUser: TONE_NAMES.waiting, waitingColleague: TONE_NAMES.waitingOthers, resting: '歇着', absent: '不在', offline: '离线',
};

/** Label of a phase; replaces the activity label wherever a member's state is named. */
export const PHASE_LABEL: Record<Phase, string> = {
  reviewing: '验收中', accepting: ACCEPTING, reworking: '返工中', failed: TONE_NAMES.failed,
};

/** One state key per member: the phase when there is one, else the activity. */
export type StatusKey = Activity | Phase;

/** Icon of a state, named after what it shows; the DOM maps it to a drawn icon. Never the only signal. */
export type StatusIcon = 'keyboard' | 'hourglass' | 'ellipsis' | 'coffee' | 'door' | 'unplugged' | 'search' | 'checks' | 'repeat' | 'alert' | HaltShape;

export const STATUS_ICON: Record<StatusKey, StatusIcon> = {
  working: 'keyboard', paused: 'pause', partly: 'partly', waitingUser: 'hourglass', waitingColleague: 'ellipsis', resting: 'coffee', absent: 'door',
  offline: 'unplugged', reviewing: 'search', accepting: 'checks', reworking: 'repeat', failed: 'alert',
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
  if (m.phase === 'reviewing' || m.phase === 'accepting' || m.joinsReview) return 'meeting';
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
  if (m.phase === 'reviewing' || m.phase === 'accepting') return 'blue';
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

function userActionLine(action: DeskAction): string {
  if (action.type === 'approval') return action.held ? '有句话等你开始' : '方案等你确认';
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
  const members: OfficeMember[] = [];

  for (const id of ids) {
    const agent = known.get(id);
    const own = byAgent.get(id) ?? [];
    const isSupervisor = id === supervisorId;
    const done = own.filter(t => t.status === 'DONE' && !t.receipt?.unfinished).map(t => t.id);
    // What the member is at is decided there, for every view; here it only gets its place, its words and its card.
    const now = memberNow({ agent, isLeader: isSupervisor, threads, own, agents, planStatus, signals });
    const { why, thread, action, away } = now;
    const title = away ? away.title : thread?.title;
    const taskTitle = trimmed(title);
    const base = {
      id,
      mentionName: agent?.name ?? own[0]?.agentName ?? id,
      toolName: agent?.displayName ?? own[0]?.agentName ?? id,
      kind: agent?.kind,
      isSupervisor,
      ...(done.length > 0 ? { doneThreads: done } : {}),
      now,
      detail: null,
      threadId: thread?.id,
    };
    const titled = taskTitle ? { taskTitle } : {};
    const say = (more: Pick<OfficeMember, 'activity' | 'line' | 'doing'> & Partial<OfficeMember>) => members.push({ ...base, ...more });

    if (why === 'absent') {
      say({ activity: 'absent', line: null, doing: '这位成员现在不可用' });
    } else if (!connected) {
      say({ activity: 'offline', line: null, doing: '和本地服务的连接断了，这里是断开前的样子' });
    } else if (why === 'ask') {
      say({ activity: 'waitingUser', line: '还没开始，等你决定', doing: `${quote(title!)}没有开始，等你决定：到流程图里点「恢复」或「取消任务」`,
        detail: trimmed(thread!.latestLine), action, ...titled });
    } else if (why === 'receipt' || why === 'failed') {
      say({ activity: 'waitingUser', ...(why === 'failed' ? { phase: 'failed' as const } : {}), line: action ? userActionLine(action) : null,
        doing: `${quote(title!)}${action?.label ?? stateNamed('FAILED').desk}，需要你处理`, action, ...titled });
    } else if (why === 'unfinished') {
      say({ activity: 'waitingUser', line: '可能没做完', doing: `${quote(title!)}可能没做完，账号的用量或付款有问题，等你看看`, ...titled });
    } else if (why === 'held') {
      say({ activity: 'waitingUser', line: '有句话等你开始', doing: action ? `定时的这句话没有自动开始，等你点：${quote(action.detail)}` : '有句定时的话没有自动开始，等你点', action });
    } else if (why === 'heldAway') {
      say({ activity: 'waitingUser', line: '别处有句话等你开始', doing: '别的对话里有句定时的话等你开始' });
    } else if (why === 'approval') {
      say({ activity: 'waitingUser', line: '方案等你确认', doing: action ? `方案写好了，等你确认：${quote(action.detail)}` : '方案写好了，等你确认', action });
    } else if (why === 'partly' || why === 'paused') {
      const state = away?.state ?? stateOf(thread!);
      say({ activity: why, ...(state.kind === 'MAYBE_PARTLY' ? { unseen: true as const } : {}), line: state.remedy ?? taskTitle,
        doing: `${quote(title!)}${state.stuck}，${state.remedy ? `${state.remedy}让它全部继续` : '恢复后接着做'}`, ...titled });
    } else if (why === 'working' || why === 'reviewing') {
      const phase = PHASE_OF_THREAD[thread!.status];
      say({ activity: 'working', ...(phase ? { phase } : {}), line: taskTitle,
        doing: why === 'reviewing' ? `${quote(title!)}做完了，在验收` : `${STATUS_WORD[thread!.status] ?? '正在做'}${quote(title!)}`,
        detail: trimmed(thread!.latestLine), ...titled });
    } else if (why === 'planning') {
      say({ activity: 'working', line: '在想方案', doing: '正在想方案', planning: true });
    } else if (why === 'accepting') {
      say({ activity: 'working', phase: 'accepting', line: '活都交回来了', doing: '活都交回来了，在验收' });
    } else if (why === 'elsewhere') {
      // Runtime overlay from the kernel for work outside the threads in view.
      say({ activity: 'working', line: taskTitle, doing: taskTitle ? `正在做${quote(taskTitle)}` : '在忙别的对话里的事', ...titled });
    } else if (why === 'queued') {
      // Whom it waits for is told by its run: while that is not known, nobody is named.
      const busy = unplaced(thread!) ? [] : threads.filter(t => t.agentId !== id && t.runId === thread!.runId && t.status !== 'PENDING' && isLiveThread(t));
      const others = [...new Set(busy.map(t => known.get(t.agentId)?.displayName ?? t.agentName))];
      const busyIds = [...new Set(busy.map(t => t.agentId))];
      const line = others.length === 1 ? `等 ${others[0]} 做完` : '排队中';
      say({ activity: 'waitingColleague', line,
        doing: `${quote(title!)}排在后面，${others.length === 1 ? `等 ${others[0]} 做完再开始` : '等前面的做完再开始'}`, ...titled,
        ...(others.length === 1 ? { waitingFor: others[0], ...(busyIds.length === 1 ? { waitingForId: busyIds[0] } : {}) } : {}) });
    } else if (why === 'team') {
      say({ activity: 'waitingColleague', line: '等大家做完', doing: '方案在执行，等大家做完再验收' });
    } else {
      // The line never repeats the state word next to it (歇着): only what it adds.
      say({ activity: 'resting', line: why === 'done' ? '做完了' : null, doing: why === 'done' ? `${quote(title!)}做完了，手上没有别的活` : '手上没有活' });
    }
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
